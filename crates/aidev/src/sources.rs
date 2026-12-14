//! Provider data sources: OpenCode, Codex, and Antigravity (sessions, usage, quotas).

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::agents::{journal_sessions, AgentSession};
use crate::local_usage::{sum_samples, DayBoundary, Sample, Sums};
use crate::{
    basename, jf64, ji64, jpstr, jstr, ju64, mtime, read_head, sqlite_query, tail_chars, truncate,
    Config, DONE_GRACE_SECS,
};

// ---- OpenCode ---------------------------------------------------------------

pub fn opencode_sessions(db: &Path, cfg: &Config, now: i64, out: &mut Vec<AgentSession>) {
    journal_sessions(
        db,
        "SELECT title, directory, time_updated FROM session WHERE time_updated > ?1",
        "opencode",
        cfg,
        now,
        out,
    );
}

pub struct OpenCodeUsage {
    samples: Vec<Sample>,
    seen: HashSet<String>,
    watermark_ms: i64,
    history_secs: i64,
}

impl OpenCodeUsage {
    pub fn new(days: i64) -> Self {
        Self {
            samples: vec![],
            seen: HashSet::new(),
            watermark_ms: 0,
            history_secs: days.max(1) * 86_400,
        }
    }

    pub fn scan(&mut self, db: &Path, now: i64) {
        let from = self
            .watermark_ms
            .max((now - self.history_secs).max(0) * 1000);
        let rows = sqlite_query(
            db,
            "SELECT id, time_created, data FROM message WHERE time_created > ?1 ORDER BY time_created",
            [from],
            |r| Ok((r.get::<_, Option<String>>(0)?.unwrap_or_default(), r.get::<_, Option<i64>>(1)?.unwrap_or_default(), r.get::<_, Option<String>>(2)?.unwrap_or_default())),
        );
        for (id, ts_ms, data) in rows {
            self.watermark_ms = self.watermark_ms.max(ts_ms);
            if self.seen.insert(id) {
                if let Some(s) = parse_opencode_msg(&data, ts_ms) {
                    self.samples.push(s);
                }
            }
        }
        let keep = (now - self.history_secs).max(0);
        self.samples.retain(|s| s.ts >= keep);
        if self.seen.len() > 50_000 {
            self.seen.clear();
        }
    }

    pub fn sums(&self, now: i64, b: DayBoundary) -> Sums {
        sum_samples(self.samples.iter(), now, b)
    }
}

fn parse_opencode_msg(data: &str, ts_ms: i64) -> Option<Sample> {
    let v: Value = serde_json::from_str(data).ok()?;
    if jstr(&v, "role") != Some("assistant") {
        return None;
    }
    let t = v.get("tokens")?;
    let total = ju64(t, "input")?
        + ju64(t, "output")?
        + t.pointer("/cache/read")
            .and_then(Value::as_u64)
            .unwrap_or(0)
        + t.pointer("/cache/write")
            .and_then(Value::as_u64)
            .unwrap_or(0);
    Some(Sample {
        ts: ts_ms / 1000,
        tokens: total,
    })
}

// ---- Codex ------------------------------------------------------------------

const CODEX_TAIL_BYTES: u64 = 64 * 1024;

pub fn codex_sessions(dir: &Path, cfg: &Config, now: i64, out: &mut Vec<AgentSession>) {
    let cutoff = now - cfg.agent_done_secs - DONE_GRACE_SECS;
    let mut files = Vec::new();
    crate::collect_jsonl(dir, 0, 4, &mut files);
    for p in files {
        let Some(last_ts) = mtime(&p).filter(|&ts| ts >= cutoff) else {
            continue;
        };
        let (cwd, prompt) = codex_head_info(&p);
        let frag = p
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.rsplit('-').next())
            .unwrap_or("ses");
        out.push(AgentSession {
            provider: "codex",
            project: cwd.map(|c| basename(&c)).unwrap_or_else(|| "codex".into()),
            title: truncate(&prompt.unwrap_or_else(|| format!("codex {frag}")), 60),
            last_ts,
        });
    }
}

fn codex_head_info(path: &Path) -> (Option<String>, Option<String>) {
    let Some(text) = read_head(path, 256 * 1024) else {
        return (None, None);
    };
    let (mut cwd, mut prompt) = (None, None);
    for (idx, line) in text.lines().enumerate() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if idx == 0 && jstr(&v, "type") == Some("session_meta") {
            cwd = jpstr(&v, "/payload/cwd").map(str::to_string);
        }
        if prompt.is_none()
            && jstr(&v, "type") == Some("event_msg")
            && jpstr(&v, "/payload/type") == Some("user_message")
        {
            prompt = jpstr(&v, "/payload/message")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
        if cwd.is_some() && prompt.is_some() {
            break;
        }
    }
    (cwd, prompt)
}

#[derive(Default, Clone)]
pub struct CodexLimits {
    pub plan_type: Option<String>,
    pub primary: Option<RateLimit>,
    pub secondary: Option<RateLimit>,
}

#[derive(Clone)]
pub struct RateLimit {
    pub used_percent: f64,
    pub window_minutes: u64,
    pub resets_at: Option<i64>,
}

impl RateLimit {
    pub fn window_label(&self) -> String {
        window_label(self.window_minutes)
    }
}

pub fn window_label(m: u64) -> String {
    match m {
        300 => "5h".into(),
        1_440 => "24h".into(),
        10_080 => "week".into(),
        43_200 => "30d".into(),
        m if m >= 1_440 => format!("{}d", m / 1_440),
        m => format!("{m}m"),
    }
}

pub fn parse_codex_windows(
    rl: &Value,
    plan: Option<&str>,
    k1: &str,
    k2: &str,
    secs_field: bool,
) -> CodexLimits {
    let win = |k| {
        let w = rl.get(k)?;
        let mins = if secs_field {
            ju64(w, "limit_window_seconds").map_or(0, |s| s / 60)
        } else {
            ju64(w, "window_minutes").unwrap_or(0)
        };
        Some(RateLimit {
            used_percent: jf64(w, "used_percent")?,
            window_minutes: mins,
            resets_at: ji64(w, "reset_at").or_else(|| ji64(w, "resets_at")),
        })
    };
    CodexLimits {
        plan_type: plan.map(str::to_string),
        primary: win(k1),
        secondary: win(k2),
    }
}

pub fn codex_limits(dir: &Path, now: i64) -> Option<CodexLimits> {
    let cutoff = now - 8 * 86_400;
    let mut files = Vec::new();
    crate::collect_jsonl(dir, 0, 4, &mut files);
    files
        .into_iter()
        .filter(|p| mtime(p).is_some_and(|t| t >= cutoff))
        .filter_map(|p| tail_rate_limits(&p))
        .max_by_key(|(ts, _)| *ts)
        .map(|(_, lim)| lim)
}

fn tail_rate_limits(path: &Path) -> Option<(i64, CodexLimits)> {
    let mut f = std::fs::File::open(path).ok()?;
    let start = f.metadata().ok()?.len().saturating_sub(CODEX_TAIL_BYTES);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut raw = Vec::new();
    f.read_to_end(&mut raw).ok()?;
    let lossy = String::from_utf8_lossy(&raw);
    let tail = match (start > 0, lossy.find('\n')) {
        (true, Some(p)) => &lossy[p + 1..],
        _ => lossy.as_ref(),
    };
    for line in tail.lines().rev() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(p) = v
            .get("payload")
            .filter(|p| jstr(p, "type") == Some("token_count"))
        else {
            continue;
        };
        let (Some(rl), Some(ts_s)) = (p.get("rate_limits"), jstr(&v, "timestamp")) else {
            continue;
        };
        let ts = crate::local_usage::parse_iso_rfc3339(ts_s).unwrap_or(0);
        return Some((
            ts,
            parse_codex_windows(rl, jstr(rl, "plan_type"), "primary", "secondary", false),
        ));
    }
    None
}

// ---- Antigravity ------------------------------------------------------------

pub fn antigravity_sessions(dir: &Path, cfg: &Config, now: i64, out: &mut Vec<AgentSession>) {
    let cutoff = now - cfg.agent_done_secs - DONE_GRACE_SECS;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for p in entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("db"))
    {
        let Some(last_ts) = mtime(&p).filter(|&t| t >= cutoff) else {
            continue;
        };
        let stem = p
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        out.push(AgentSession {
            provider: "antigravity",
            project: "antigravity".into(),
            title: format!("antigravity {}", tail_chars(&stem, 4)),
            last_ts,
        });
    }
}

pub struct AntigravityUsage {
    samples: Vec<Sample>,
    watermark: HashMap<PathBuf, i64>,
    history_secs: i64,
}

impl AntigravityUsage {
    pub fn new(days: i64) -> Self {
        Self {
            samples: vec![],
            watermark: HashMap::new(),
            history_secs: days.max(1) * 86_400,
        }
    }

    pub fn scan(&mut self, dir: &Path, now: i64) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut live = HashSet::new();
        for p in entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("db"))
        {
            let from = *self.watermark.get(&p).unwrap_or(&-1);
            let rows: Vec<(i64, Vec<u8>, Option<Vec<u8>>)> = sqlite_query(
                &p,
                "SELECT g.idx, g.data, s.metadata FROM gen_metadata g LEFT JOIN steps s ON s.idx = g.idx WHERE g.idx > ?1 ORDER BY g.idx",
                [from],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            );
            let mut max_i = from;
            for (idx, blob, meta) in rows {
                max_i = max_i.max(idx);
                if let Some(tokens) = count_blob(&blob).filter(|&t| t > 0) {
                    let ts = meta.as_deref().and_then(step_timestamp).unwrap_or(now);
                    self.samples.push(Sample { ts, tokens });
                }
            }
            self.watermark.insert(p.clone(), max_i);
            live.insert(p);
        }
        self.watermark.retain(|p, _| live.contains(p));
        let keep = (now - self.history_secs).max(0);
        self.samples.retain(|s| s.ts >= keep);
    }

    pub fn sums(&self, now: i64, b: DayBoundary) -> Sums {
        sum_samples(self.samples.iter(), now, b)
    }
}

enum Wire<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
}

fn read_varint(buf: &[u8]) -> Option<(u64, usize)> {
    let mut v = 0u64;
    for (i, &b) in buf.iter().take(10).enumerate() {
        v |= ((b & 0x7F) as u64) << (7 * i);
        if b & 0x80 == 0 {
            return Some((v, i + 1));
        }
    }
    None
}

fn walk_proto<'a>(buf: &'a [u8], mut f: impl FnMut(u32, Wire<'a>)) -> bool {
    let mut i = 0;
    while i < buf.len() {
        let Some((key, c)) = read_varint(&buf[i..]) else {
            return false;
        };
        i += c;
        let field = ((key >> 3) & 0xFFFFF) as u32;
        match (key & 7) as u8 {
            0 => {
                let Some((v, c)) = read_varint(&buf[i..]) else {
                    return false;
                };
                i += c;
                f(field, Wire::Varint(v));
            }
            1 => i += 8,
            5 => i += 4,
            2 => {
                let Some((len, c)) = read_varint(&buf[i..]) else {
                    return false;
                };
                let Some(next) = i
                    .checked_add(c)
                    .and_then(|x| x.checked_add(usize::try_from(len).ok()?))
                else {
                    return false;
                };
                if next > buf.len() {
                    return false;
                }
                f(field, Wire::Bytes(&buf[i + c..next]));
                i = next;
            }
            _ => return false,
        }
    }
    true
}

fn step_timestamp(meta: &[u8]) -> Option<i64> {
    let mut wrapped = None;
    if !walk_proto(meta, |f, w| {
        if f == 1 && wrapped.is_none() {
            if let Wire::Bytes(b) = w {
                wrapped = Some(b);
            }
        }
    }) {
        return None;
    }
    let ts = wrapped?;
    let (key, c) = read_varint(ts)?;
    if (key & 7) != 0 || ((key >> 3) & 0xFFFFF) as u32 != 1 {
        return None;
    }
    i64::try_from(read_varint(&ts[c..])?.0).ok()
}

pub(crate) fn count_blob(blob: &[u8]) -> Option<u64> {
    let (mut sum, mut seen) = (0u64, false);
    walk_proto(blob, |f, w| {
        if matches!(f, 1 | 2 | 5 | 9 | 10) {
            if let Wire::Varint(v) = w {
                sum += v;
                seen = true;
            }
        }
    });
    seen.then_some(sum)
}

#[derive(Default, Clone, Debug)]
pub struct AntigravityQuota {
    pub five_hour_used: Option<f64>,
    pub weekly_used: Option<f64>,
}

pub fn antigravity_quota() -> Option<AntigravityQuota> {
    ide_ports().into_iter().find_map(ask_port)
}

#[cfg(windows)]
fn quiet(mut c: std::process::Command) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    c.creation_flags(0x0800_0000);
    c
}
#[cfg(not(windows))]
fn quiet(c: std::process::Command) -> std::process::Command {
    c
}

fn ide_ports() -> Vec<u16> {
    let pids = antigravity_pids();
    if pids.is_empty() {
        return vec![];
    }
    let Ok(out) = quiet(std::process::Command::new("netstat"))
        .args(["-ano"])
        .output()
    else {
        return vec![];
    };
    let mut ports = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() >= 5
            && f[3].eq_ignore_ascii_case("LISTENING")
            && f[4].parse::<u32>().is_ok_and(|p| pids.contains(&p))
        {
            if let Some(port) = f[1].rsplit(':').next().and_then(|p| p.parse().ok()) {
                if !ports.contains(&port) {
                    ports.push(port);
                }
            }
        }
    }
    ports
}

#[cfg(windows)]
fn antigravity_pids() -> Vec<u32> {
    let Ok(out) = quiet(std::process::Command::new("tasklist"))
        .args(["/FO", "CSV", "/NH"])
        .output()
    else {
        return vec![];
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let mut f = l.split("\",\"");
            let exe = f.next()?.trim_start_matches('"').to_ascii_lowercase();
            exe.starts_with("antigravity")
                .then(|| f.next()?.trim_end_matches('"').parse().ok())
                .flatten()
        })
        .collect()
}
#[cfg(not(windows))]
fn antigravity_pids() -> Vec<u32> {
    vec![]
}

fn ask_port(port: u16) -> Option<AntigravityQuota> {
    let url = format!("http://127.0.0.1:{port}/exa.language_server_pb.LanguageServerService/RetrieveUserQuotaSummary");
    let resp = crate::limits::http_agent()
        .post(url)
        .header("content-type", "application/json")
        .send("{}")
        .ok()?;
    let body = resp
        .into_body()
        .into_with_config()
        .limit(crate::limits::MAX_JSON_BODY_BYTES)
        .lossy_utf8(true)
        .read_to_string()
        .ok()?;
    parse_quota(&serde_json::from_str(&body).ok()?)
}

fn parse_quota(v: &Value) -> Option<AntigravityQuota> {
    let mut q = AntigravityQuota::default();
    for b in v.get("groups")?.as_array()?.iter().flat_map(|g| {
        g.get("buckets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
    }) {
        let Some(frac) = b
            .pointer("/remaining/remainingFraction")
            .and_then(Value::as_f64)
        else {
            continue;
        };
        let used = (1.0 - frac).clamp(0.0, 1.0) * 100.0;
        let lo = bucket_strings(b).to_ascii_lowercase();
        if lo.contains("week") {
            q.weekly_used = Some(used);
        } else if lo.contains("five") || lo.contains("session") {
            q.five_hour_used = Some(used);
        }
    }
    (q.five_hour_used.is_some() || q.weekly_used.is_some()).then_some(q)
}

fn bucket_strings(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(bucket_strings).collect(),
        Value::Object(m) => m.values().map(bucket_strings).collect(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn varint(mut v: u64) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let b = (v & 0x7F) as u8;
            v >>= 7;
            if v == 0 {
                out.push(b);
                break;
            }
            out.push(b | 0x80);
        }
        out
    }
    fn pb(num: u32, val: u64) -> Vec<u8> {
        [varint((num << 3) as u64), varint(val)].concat()
    }
    fn tc(ts: &str, used: f64, win: u64) -> String {
        format!(
            r#"{{"timestamp":"{ts}","payload":{{"type":"token_count","rate_limits":{{"primary":{{"used_percent":{used},"window_minutes":{win},"resets_at":1790000000}},"plan_type":"free"}}}}}}"#
        )
    }

    #[test]
    fn opencode_codex_and_antigravity_sources() {
        let (dir, now) = (tempfile::tempdir().unwrap(), crate::unix_now());
        let db = dir.path().join("oc.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch("CREATE TABLE session (id TEXT, title TEXT, directory TEXT, time_updated INTEGER); CREATE TABLE message (id TEXT PRIMARY KEY, time_created INTEGER, data TEXT);").unwrap();
        conn.execute(
            "INSERT INTO session VALUES ('s1','Refactor','F:\\p\\demo',?1),('s2','Old','F:\\o',?2)",
            [(now - 60) * 1000, (now - 90_000) * 1000],
        )
        .unwrap();
        let mut out = Vec::new();
        opencode_sessions(&db, &Config::default(), now, &mut out);
        assert_eq!(
            (out.len(), out[0].provider, out[0].project.as_str()),
            (1, "opencode", "demo")
        );

        let msg = |i: u64, c: u64| {
            format!(
                r#"{{"role":"assistant","tokens":{{"input":{i},"output":5,"cache":{{"read":{c}}}}}}}"#
            )
        };
        conn.execute(
            "INSERT INTO message VALUES ('m0',?1,?2),('m1',?3,?4)",
            rusqlite::params![
                (now - 30) * 1000,
                msg(100, 500),
                (now - 3700) * 1000,
                msg(200, 900)
            ],
        )
        .unwrap();
        let mut oc = OpenCodeUsage::new(8);
        oc.scan(&db, now);
        assert_eq!(
            (
                oc.sums(now, DayBoundary::Utc).hour,
                oc.sums(now, DayBoundary::Utc).five_hour
            ),
            (605, 1710)
        );
        conn.execute(
            "INSERT INTO message VALUES ('m2',?1,?2)",
            rusqlite::params![(now - 10) * 1000, msg(70, 0)],
        )
        .unwrap();
        oc.scan(&db, now);
        assert_eq!(oc.sums(now, DayBoundary::Utc).hour, 680);

        // Codex sessions + limits + torn UTF-8 + stale
        let cdir = tempfile::tempdir().unwrap();
        let day = cdir.path().join("2026/09/24");
        std::fs::create_dir_all(&day).unwrap();
        let cf = day.join("rollout-abc.jsonl");
        std::fs::write(&cf, concat!(
            r#"{"type":"session_meta","payload":{"cwd":"F:\\p\\demo"}}"#, "\n",
            r#"{"type":"event_msg","payload":{"type":"user_message","message":" Add preset "}}"#, "\n",
        )).unwrap();
        let mut co = Vec::new();
        codex_sessions(cdir.path(), &Config::default(), now, &mut co);
        assert_eq!(
            (co.len(), co[0].project.as_str(), co[0].title.as_str()),
            (1, "demo", "Add preset")
        );

        let ldir = tempfile::tempdir().unwrap();
        let lf = ldir.path().join("r.jsonl");
        std::fs::write(
            &lf,
            format!(
                "{}\n{}\n{{\"type\":\"abort\"}}\n",
                tc("2026-09-24T11:00:00Z", 10.0, 43200),
                tc("2026-09-24T12:00:00Z", 59.0, 43200)
            ),
        )
        .unwrap();
        let lim = codex_limits(ldir.path(), now).unwrap();
        let pri = lim.primary.unwrap();
        assert_eq!(
            (
                lim.plan_type.as_deref(),
                pri.used_percent,
                pri.window_label().as_str()
            ),
            (Some("free"), 59.0, "30d")
        );

        let mut l2 = tc("2026-09-24T12:00:00Z", 59.0, 300);
        if l2.len() % 2 == 1 {
            l2 = tc("2026-09-24T12:00:00Z", 59.0, 3000);
        }
        let mut body =
            format!("{{\"note\":\"{}\"}}\n", "ż".repeat((65_534 - l2.len()) / 2)).into_bytes();
        body.extend_from_slice(l2.as_bytes());
        assert_eq!(body[body.len() - 65_536] & 0xC0, 0x80);
        std::fs::write(&lf, &body).unwrap();
        assert_eq!(
            codex_limits(ldir.path(), now)
                .unwrap()
                .primary
                .unwrap()
                .used_percent,
            59.0
        );
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(20 * 86_400);
        std::fs::File::options()
            .append(true)
            .open(&lf)
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert!(codex_limits(ldir.path(), now).is_none());

        // Antigravity protobuf + watermark + quota
        let blob = [
            pb(1, 100),
            pb(2, 200),
            pb(5, 4000),
            pb(9, 300),
            pb(10, 50),
            pb(11, 999),
        ]
        .concat();
        assert_eq!((count_blob(&blob), count_blob(&[])), (Some(4650), None));
        let hostile = [varint((1 << 3) | 2), varint(u64::MAX), vec![0xFF; 8]].concat();
        assert_eq!(
            (count_blob(&hostile), step_timestamp(&hostile)),
            (None, None)
        );
        let inner = [pb(1, 1_790_402_011), pb(2, 999)].concat();
        let meta = [varint((1 << 3) | 2), varint(inner.len() as u64), inner].concat();
        assert_eq!(
            (step_timestamp(&meta), step_timestamp(&pb(2, 7))),
            (Some(1_790_402_011), None)
        );

        let adir = tempfile::tempdir().unwrap();
        let (a, b) = (adir.path().join("a.db"), adir.path().join("b.db"));
        std::fs::write(&a, b"").unwrap();
        std::fs::write(&b, b"").unwrap();
        let mut ag = AntigravityUsage::new(7);
        ag.scan(adir.path(), 1_800_000_000);
        assert_eq!(ag.watermark.len(), 2);
        std::fs::remove_file(&b).unwrap();
        ag.scan(adir.path(), 1_800_000_000);
        assert_eq!(
            (ag.watermark.len(), ag.watermark.contains_key(&a)),
            (1, true)
        );

        let q = parse_quota(&serde_json::json!({"groups":[{"buckets":[
            {"id":"five_hour","remaining":{"remainingFraction":0.7}},
            {"limitType":"WEEKLY","remaining":{"remainingFraction":0.25}}
        ]}]}))
        .unwrap();
        assert!(
            (q.five_hour_used.unwrap() - 30.0).abs() < 1e-9
                && (q.weekly_used.unwrap() - 75.0).abs() < 1e-9
        );
    }
}
