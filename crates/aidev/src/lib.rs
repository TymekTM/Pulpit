//! Native "AI dev work" source: plan limits, agent progress, and token usage tiles.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use tokio::sync::mpsc as tokio_mpsc;

mod agents;
mod limits;
mod local_usage;
mod sources;

pub(crate) const DONE_GRACE_SECS: i64 = 60;

pub fn input_declarations() -> Vec<(&'static str, &'static str, &'static str, &'static str)> {
    vec![
        ("ai-plan-limits", "tachometer-alt", "#171A21", "status"),
        ("ai-agent-status", "robot", "#171A21", "status"),
        ("ai-tokens-today", "coins", "#171A21", "graph"),
        ("ai-tokens-hour", "clock", "#171A21", "graph"),
    ]
}

pub fn is_aidev_action(kind: &str) -> bool {
    input_declarations().iter().any(|(v, ..)| *v == kind)
}

pub fn execute(kind: &str) {
    tracing::debug!(kind, "ai dev-work action accepted (no-op)");
}

#[derive(Clone)]
pub struct Paths {
    pub config: PathBuf,
    pub zcode_cli: PathBuf,
    pub claude_projects: PathBuf,
    pub codex_sessions: PathBuf,
    pub opencode_db: PathBuf,
    pub antigravity_conversations: PathBuf,
}

#[derive(serde::Deserialize, Clone)]
#[serde(default)]
pub struct Config {
    pub poll_secs: u64,
    pub http_poll_secs: u64,
    pub agent_fresh_secs: i64,
    pub agent_attention_secs: i64,
    pub agent_done_secs: i64,
    pub history_days: i64,
    pub claude_five_hour_tokens: Option<u64>,
    pub claude_week_tokens: Option<u64>,
    pub glm_five_hour_tokens: Option<u64>,
    pub glm_week_tokens: Option<u64>,
    pub local_midnight: bool,
    pub status: StatusConfig,
    pub providers: Providers,
    pub custom: Vec<CustomProvider>,
}

#[derive(serde::Deserialize, Clone, Default)]
pub struct Providers {
    pub openrouter: Option<Apikey>,
    pub anthropic: Option<Apikey>,
    pub zai: Option<ZaiProvider>,
    pub codex: Option<CodexProvider>,
}

#[derive(serde::Deserialize, Clone)]
pub struct Apikey {
    pub api_key: Option<String>,
}

#[derive(serde::Deserialize, Clone, Default)]
pub struct CodexProvider {
    pub home: Option<String>,
}

#[derive(serde::Deserialize, Clone, Default)]
pub struct ZaiProvider {
    pub api_key: Option<String>,
    pub host: Option<String>,
}

#[derive(serde::Deserialize, Clone, PartialEq)]
pub struct StatusConfig {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub show: Vec<String>,
    #[serde(default = "default_true")]
    pub summary: bool,
    #[serde(default)]
    pub row_style: RowStyle,
}

#[derive(serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum RowStyle {
    #[default]
    Name,
    Logo,
}

impl RowStyle {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Logo => "logo",
        }
    }
}

impl Default for StatusConfig {
    fn default() -> Self {
        Self {
            show: Vec::new(),
            summary: true,
            row_style: RowStyle::Name,
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Clone, serde::Serialize)]
pub struct DetectedRow {
    pub id: String,
    pub label: String,
}

static DETECTED: OnceLock<Mutex<Vec<DetectedRow>>> = OnceLock::new();

pub(crate) fn record_detected(rows: &[limits::ProviderRow]) {
    let mut known = DETECTED
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .unwrap();
    for r in rows {
        if !r.id.is_empty() && !known.iter().any(|d| d.id == r.id) {
            known.push(DetectedRow {
                id: r.id.clone(),
                label: r.name.clone(),
            });
        }
    }
}

pub fn detected_rows() -> Vec<DetectedRow> {
    DETECTED
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .unwrap()
        .clone()
}

#[derive(serde::Deserialize, Clone)]
pub struct CustomProvider {
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub headers: std::collections::BTreeMap<String, String>,
    pub used_path: String,
    pub limit_path: Option<String>,
    pub unit: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            poll_secs: 15,
            http_poll_secs: 300,
            agent_fresh_secs: 180,
            agent_attention_secs: 900,
            agent_done_secs: 4 * 3600,
            history_days: 8,
            claude_five_hour_tokens: None,
            claude_week_tokens: None,
            glm_five_hour_tokens: None,
            glm_week_tokens: None,
            local_midnight: false,
            status: StatusConfig::default(),
            providers: Providers::default(),
            custom: Vec::new(),
        }
    }
}

impl Config {
    pub(crate) fn day_boundary(&self) -> local_usage::DayBoundary {
        if self.local_midnight {
            local_usage::DayBoundary::Local
        } else {
            local_usage::DayBoundary::Utc
        }
    }

    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|t| {
                serde_json::from_str(&t)
                    .map_err(|e| tracing::warn!(error = %e, "aidev config invalid"))
                    .ok()
            })
            .unwrap_or_default()
    }
}

// ---- shared helpers ---------------------------------------------------------

pub(crate) fn jstr<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k)?.as_str()
}
pub(crate) fn jpstr<'a>(v: &'a Value, p: &str) -> Option<&'a str> {
    v.pointer(p)?.as_str()
}
pub(crate) fn jf64(v: &Value, k: &str) -> Option<f64> {
    v.get(k)?.as_f64()
}
pub(crate) fn ju64(v: &Value, k: &str) -> Option<u64> {
    v.get(k)?.as_u64()
}
pub(crate) fn ji64(v: &Value, k: &str) -> Option<i64> {
    v.get(k)?.as_i64()
}

pub(crate) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

pub(crate) fn mtime(path: &Path) -> Option<i64> {
    std::fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs() as i64)
}

pub(crate) fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.into()
    } else {
        format!(
            "{}…",
            text.chars().take(max.saturating_sub(1)).collect::<String>()
        )
    }
}

pub(crate) fn basename(path: &str) -> String {
    path.rsplit(['\\', '/'])
        .find(|s| !s.is_empty())
        .unwrap_or(path)
        .into()
}

pub(crate) fn tail_chars(s: &str, n: usize) -> String {
    let c: Vec<char> = s.chars().collect();
    c[c.len().saturating_sub(n)..].iter().collect()
}

pub(crate) fn read_head(path: &Path, limit: usize) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = vec![0u8; limit];
    let n = f.read(&mut buf).unwrap_or(0);
    Some(String::from_utf8_lossy(&buf[..n]).into_owned())
}

pub(crate) fn collect_jsonl(dir: &Path, depth: u8, max: u8, out: &mut Vec<PathBuf>) {
    if depth > max {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for p in entries.flatten().map(|e| e.path()) {
        if p.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            out.push(p);
        } else if p.is_dir() {
            collect_jsonl(&p, depth + 1, max, out);
        }
    }
}

pub(crate) fn sqlite_query<T, P, F>(db: &Path, sql: &str, params: P, map: F) -> Vec<T>
where
    P: rusqlite::Params,
    F: FnMut(&rusqlite::Row) -> rusqlite::Result<T>,
{
    let flags =
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let Ok(conn) = rusqlite::Connection::open_with_flags(db, flags) else {
        return vec![];
    };
    let Ok(mut stmt) = conn.prepare(sql) else {
        return vec![];
    };
    let out = match stmt.query_map(params, map) {
        Ok(r) => r.flatten().collect(),
        Err(_) => vec![],
    };
    out
}

// ---- push loop --------------------------------------------------------------

pub fn spawn_push(paths: Paths) -> tokio_mpsc::UnboundedReceiver<Value> {
    let (tx, rx) = tokio_mpsc::unbounded_channel();
    std::thread::Builder::new()
        .name("aidev-push".into())
        .spawn(move || push_loop(&tx, paths))
        .expect("spawn aidev thread");
    rx
}

fn push_loop(tx: &tokio_mpsc::UnboundedSender<Value>, paths: Paths) {
    let days = Config::load(&paths.config).history_days;
    let (mut zc, mut cl, mut cx) = (
        local_usage::Scanner::new(days),
        local_usage::Scanner::new(days),
        local_usage::Scanner::new(days),
    );
    let (mut oc, mut ag) = (
        sources::OpenCodeUsage::new(days),
        sources::AntigravityUsage::new(days),
    );
    let (mut http, mut last_http) = (limits::HttpState::default(), None::<Instant>);
    loop {
        let cfg = Config::load(&paths.config);
        let now = unix_now();
        zc.scan(local_usage::Format::Zcode, &paths.zcode_cli.join("rollout"));
        cl.scan(local_usage::Format::Claude, &paths.claude_projects);
        cx.scan(local_usage::Format::Codex, &paths.codex_sessions);
        oc.scan(&paths.opencode_db, now);
        ag.scan(&paths.antigravity_conversations, now);
        if last_http.is_none_or(|t| t.elapsed() >= Duration::from_secs(cfg.http_poll_secs.max(30)))
        {
            http.refresh(&cfg, &paths);
            last_http = Some(Instant::now());
        }
        let b = cfg.day_boundary();
        let sums = [
            ("Zcode", zc.sums(now, b)),
            ("Claude", cl.sums(now, b)),
            ("Codex", cx.sums(now, b)),
            ("OpenCode", oc.sums(now, b)),
            ("Antigravity", ag.sums(now, b)),
        ];
        if tx.send(assemble(&cfg, &http, &sums, &paths, now)).is_err() {
            return;
        }
        std::thread::sleep(Duration::from_secs(cfg.poll_secs.max(5)));
    }
}

fn assemble(
    cfg: &Config,
    http: &limits::HttpState,
    sums: &[(&'static str, local_usage::Sums)],
    paths: &Paths,
    now: i64,
) -> Value {
    let tot = |f: fn(&local_usage::Sums) -> u64| sums.iter().map(|(_, s)| f(s)).sum::<u64>();
    let rows = limits::plan_rows(cfg, http, sums, paths, now);
    let summary = if cfg.status.summary {
        rows.iter()
            .filter_map(|r| r.percent.map(|p| (p, r)))
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(p, r)| format!("{} {:.0}%", r.name, p))
            .unwrap_or_default()
    } else {
        String::new()
    };
    let hrows: Vec<_> = sums.iter().filter(|(_, s)| s.hour > 0)
        .map(|(n, s)| json!({"label": n, "provider": n.to_lowercase(), "value": local_usage::fmt_tokens(s.hour)})).collect();
    let (today, hour) = (tot(|s| s.today), tot(|s| s.hour));
    json!({
        "ai-plan-limits": {
            "title": "AI plan limits", "rows": rows.iter().map(limits::row_json).collect::<Vec<_>>(),
            "summary": summary, "hide_summary": !cfg.status.summary, "row_style": cfg.status.row_style.as_str(),
        },
        "ai-agent-status": agents::snapshot(cfg, paths, now),
        "ai-tokens-today": {"title": "AI tokens today", "value": today, "value_label": local_usage::fmt_tokens(today), "suffix": ""},
        "ai-tokens-hour": {"title": "AI tokens / hour", "value": hour, "value_label": local_usage::fmt_tokens(hour), "suffix": "", "rows": hrows},
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declarations_config_utils_and_assemble() {
        let vals: Vec<_> = input_declarations().iter().map(|(v, ..)| *v).collect();
        assert_eq!(
            vals,
            [
                "ai-plan-limits",
                "ai-agent-status",
                "ai-tokens-today",
                "ai-tokens-hour"
            ]
        );
        assert!(is_aidev_action("ai-tokens-hour") && !is_aidev_action("si-cpu"));
        assert_eq!(
            (
                truncate("abc", 3),
                truncate("abcdef", 4),
                truncate("abc", 0)
            ),
            ("abc".into(), "abc…".into(), "…".into())
        );
        assert_eq!(
            (truncate("żółw", 4), truncate("żółwik", 4), DONE_GRACE_SECS),
            ("żółw".into(), "żół…".into(), 60)
        );

        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("s.json");
        assert_eq!(mtime(&f), None);
        std::fs::write(&f, b"{}").unwrap();
        assert!((unix_now() - mtime(&f).unwrap()).abs() < 120);

        let def = Config::load(Path::new("Z:/not/here.json"));
        assert_eq!(
            (
                def.poll_secs,
                def.history_days,
                def.status.summary,
                def.status.row_style
            ),
            (15, 8, true, RowStyle::Name)
        );
        let sc: Config = serde_json::from_str(
            r#"{"status":{"show":["glm:5h"],"summary":false,"row_style":"logo"}}"#,
        )
        .unwrap();
        assert_eq!(
            (sc.status.show, sc.status.summary, sc.status.row_style),
            (vec!["glm:5h".into()], false, RowStyle::Logo)
        );
        let pc: Config = serde_json::from_str(r#"{"poll_secs":30,"providers":{"openrouter":{"api_key":"k1"},"codex":{}},"custom":[{"name":"G","url":"https://g","used_path":"d.u","unit":"cr"}]}"#).unwrap();
        assert!(
            pc.poll_secs == 30
                && pc.providers.codex.is_some()
                && pc.custom[0].unit.as_deref() == Some("cr")
        );
        assert_eq!(
            pc.providers.openrouter.and_then(|a| a.api_key).as_deref(),
            Some("k1")
        );

        let http = limits::HttpState {
            rows: vec![limits::ProviderRow {
                id: limits::row_id("OpenRouter", None),
                name: "OpenRouter".into(),
                state: "ok".into(),
                text: "used $4.00 / $10.00".into(),
                percent: Some(40.0),
                reset_at: None,
            }],
            ..Default::default()
        };
        let paths = Paths {
            config: "u".into(),
            zcode_cli: "Z:/n".into(),
            claude_projects: "Z:/n".into(),
            codex_sessions: "Z:/n".into(),
            opencode_db: "Z:/n".into(),
            antigravity_conversations: "Z:/n".into(),
        };
        let p = assemble(&Config::default(), &http, &[], &paths, 1_800_000_000);
        assert_eq!(p["ai-plan-limits"]["rows"][0]["label"], "OpenRouter");
        assert!(p["ai-plan-limits"]["summary"]
            .as_str()
            .unwrap()
            .contains("40%"));
        assert!(p["ai-agent-status"]["rows"].is_array() && p["ai-tokens-hour"]["rows"].is_array());
    }

    #[test]
    #[ignore]
    fn live_snapshot_prints_real_payload() {
        #[cfg(windows)]
        let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
        #[cfg(not(windows))]
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let Some(h) = home else { return };
        let paths = Paths {
            config: h.join("deckboard/aidev.json"),
            zcode_cli: h.join(".zcode/cli"),
            claude_projects: h.join(".claude/projects"),
            codex_sessions: h.join(".codex/sessions"),
            opencode_db: h.join(".local/share/opencode/opencode.db"),
            antigravity_conversations: h.join(".gemini/antigravity/conversations"),
        };
        let mut rx = spawn_push(paths);
        let p = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(30), rx.recv())
                    .await
                    .unwrap()
                    .unwrap()
            });
        assert!(p.get("ai-agent-status").is_some());
    }
}
