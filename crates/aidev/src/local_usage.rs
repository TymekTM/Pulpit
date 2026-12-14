//! Incremental JSONL transcript scanner for token usage sums and time window math.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};

use chrono::{Offset, TimeZone};
use serde_json::Value;

use crate::{jstr, mtime};

#[derive(Clone, Copy)]
pub enum Format {
    Zcode,
    Claude,
    Codex,
}

pub(crate) struct Sample {
    pub ts: i64,
    pub tokens: u64,
}

#[derive(Default)]
struct FileState {
    offset: u64,
    samples: Vec<Sample>,
    seen_keys: HashSet<String>,
}

#[derive(Default, Clone, Copy)]
pub struct Sums {
    pub hour: u64,
    pub today: u64,
    pub five_hour: u64,
    pub week: u64,
}

pub(crate) fn sum_samples<'a>(
    samples: impl Iterator<Item = &'a Sample>,
    now: i64,
    boundary: DayBoundary,
) -> Sums {
    let (today, week) = (boundary.day_start(now), boundary.week_start(now));
    let mut s = Sums::default();
    for x in samples.filter(|x| x.ts <= now) {
        if x.ts >= now - 3600 {
            s.hour += x.tokens;
        }
        if x.ts >= now - 5 * 3600 {
            s.five_hour += x.tokens;
        }
        if x.ts >= today {
            s.today += x.tokens;
        }
        if x.ts >= week {
            s.week += x.tokens;
        }
    }
    s
}

pub struct Scanner {
    history_secs: i64,
    files: HashMap<PathBuf, FileState>,
}

impl Scanner {
    pub fn new(history_days: i64) -> Self {
        Self {
            history_secs: history_days.max(1) * 86_400,
            files: HashMap::new(),
        }
    }

    pub fn scan(&mut self, format: Format, root: &Path) {
        let cutoff = crate::unix_now() - self.history_secs;
        let mut files = Vec::new();
        crate::collect_jsonl(root, 0, 3, &mut files);
        let live: Vec<PathBuf> = files
            .into_iter()
            .filter(|p| mtime(p).is_some_and(|t| t >= cutoff))
            .collect();
        self.files.retain(|p, _| live.contains(p));
        for p in live {
            self.ingest(format, &p);
        }
    }

    fn ingest(&mut self, format: Format, path: &Path) {
        let Ok(meta) = std::fs::metadata(path) else {
            return;
        };
        let state = self.files.entry(path.to_path_buf()).or_default();
        if meta.len() < state.offset {
            *state = FileState::default();
        }
        if meta.len() == state.offset {
            return;
        }
        let Ok(mut f) = std::fs::File::open(path) else {
            return;
        };
        let mut raw = Vec::new();
        if f.seek(std::io::SeekFrom::Start(state.offset)).is_err()
            || f.read_to_end(&mut raw).is_err()
        {
            return;
        }
        let n = raw.iter().rposition(|&b| b == b'\n').map_or(0, |p| p + 1);
        for line in String::from_utf8_lossy(&raw[..n])
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
        {
            if let Some((sample, dk)) = parse_line(format, line) {
                if dk.is_none_or(|k| state.seen_keys.insert(k)) {
                    state.samples.push(sample);
                }
            }
        }
        state.offset += n as u64;
    }

    pub fn sums(&self, now: i64, boundary: DayBoundary) -> Sums {
        sum_samples(
            self.files.values().flat_map(|f| f.samples.iter()),
            now,
            boundary,
        )
    }
}

fn parse_line(format: Format, line: &str) -> Option<(Sample, Option<String>)> {
    let v: Value = serde_json::from_str(line).ok()?;
    let (ts_s, obj, keys, dk) = match format {
        Format::Zcode => (
            jstr(&v, "completedAt")?,
            v.pointer("/response/providerMetadata/anthropic/usage")
                .or_else(|| v.pointer("/response/usage"))?,
            [
                ("input_tokens", "inputTokens"),
                ("output_tokens", "outputTokens"),
                ("cache_creation_input_tokens", "cacheWriteTokens"),
                ("cache_read_input_tokens", "cacheReadTokens"),
            ],
            None,
        ),
        Format::Claude => {
            let m = v.get("message")?;
            let dk = jstr(m, "id").map(|id| match jstr(&v, "requestId") {
                Some(r) => format!("{id}\u{1f}{r}"),
                None => id.into(),
            });
            (
                jstr(&v, "timestamp")?,
                m.get("usage")?,
                [
                    ("input_tokens", ""),
                    ("output_tokens", ""),
                    ("cache_creation_input_tokens", ""),
                    ("cache_read_input_tokens", ""),
                ],
                dk,
            )
        }
        Format::Codex => {
            let p = v.get("payload")?;
            if jstr(p, "type") != Some("token_count") {
                return None;
            }
            let info = p.get("info")?;
            (
                jstr(&v, "timestamp")?,
                info.get("last_token_usage")
                    .or_else(|| info.get("total_token_usage"))?,
                [
                    ("input_tokens", ""),
                    ("output_tokens", ""),
                    ("cache_write_input_tokens", ""),
                    ("cached_input_tokens", ""),
                ],
                None,
            )
        }
    };
    let ts = parse_iso_rfc3339(ts_s)?;
    let vals: [Option<u64>; 4] = keys.map(|(a, b)| {
        obj.get(a)
            .or_else(|| (!b.is_empty()).then(|| obj.get(b)).flatten())
            .and_then(Value::as_u64)
    });
    if vals.iter().all(Option::is_none) {
        return None;
    }
    Some((
        Sample {
            ts,
            tokens: vals.into_iter().flatten().sum(),
        },
        dk,
    ))
}

pub(crate) fn parse_iso_rfc3339(text: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|dt| dt.timestamp())
        .or_else(|| {
            chrono::NaiveDateTime::parse_from_str(text.trim(), "%Y-%m-%dT%H:%M:%S%.f")
                .ok()
                .map(|d| d.and_utc().timestamp())
        })
}

pub(crate) fn day_start_in(off: i64, now: i64) -> i64 {
    (now + off).div_euclid(86_400) * 86_400 - off
}

pub(crate) fn week_start_in(off: i64, now: i64) -> i64 {
    let day = day_start_in(off, now);
    day - (((day + off).div_euclid(86_400) + 3).rem_euclid(7)) * 86_400
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DayBoundary {
    Utc,
    Local,
}

impl DayBoundary {
    pub(crate) fn day_start(self, now: i64) -> i64 {
        match self {
            Self::Utc => day_start_in(0, now),
            Self::Local => day_start_in(local_offset(now), now),
        }
    }
    pub(crate) fn week_start(self, now: i64) -> i64 {
        match self {
            Self::Utc => week_start_in(0, now),
            Self::Local => week_start_in(local_offset(now), now),
        }
    }
}

fn local_offset(now: i64) -> i64 {
    chrono::Local
        .timestamp_opt(now, 0)
        .single()
        .map_or(0, |dt| dt.offset().fix().local_minus_utc() as i64)
}

pub(crate) fn fmt_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iso(t: i64) -> String {
        chrono::DateTime::from_timestamp(t, 0)
            .unwrap()
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    }

    #[test]
    fn time_boundaries_and_formatting() {
        assert_eq!(parse_iso_rfc3339("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_iso_rfc3339("2026-09-22T12:17:09.815Z"),
            Some(1_790_079_429)
        );
        assert_eq!(
            parse_iso_rfc3339("2026-09-22T12:17:09+02:00"),
            Some(1_790_072_229)
        );
        assert!(
            parse_iso_rfc3339("bad").is_none()
                && parse_iso_rfc3339("2026-13-40T99:99:99Z").is_none()
        );

        let (tue, now) = (1_790_035_200, 1_790_112_600);
        assert_eq!(
            (
                day_start_in(0, tue),
                week_start_in(0, tue),
                week_start_in(0, 0)
            ),
            (tue, tue - 86_400, -3 * 86_400)
        );
        assert_eq!(
            (
                day_start_in(7_200, now),
                day_start_in(-6 * 3_600, now),
                day_start_in(3_600, -1)
            ),
            (tue - 7_200, tue + 6 * 3_600, -3_600)
        );
        assert_eq!(
            (week_start_in(7_200, now), week_start_in(-5 * 3_600, now)),
            (1_789_941_600, 1_789_948_800 + 5 * 3_600)
        );
        let off = local_offset(now);
        assert_eq!(
            (
                DayBoundary::Local.day_start(now),
                DayBoundary::Local.week_start(now)
            ),
            (day_start_in(off, now), week_start_in(off, now))
        );
        assert_eq!(
            serde_json::from_str::<crate::Config>(r#"{"local_midnight":true}"#)
                .unwrap()
                .day_boundary(),
            DayBoundary::Local
        );
        assert_eq!(
            (fmt_tokens(942), fmt_tokens(12_345), fmt_tokens(1_234_567)),
            ("942".into(), "12.3K".into(), "1.2M".into())
        );
    }

    #[test]
    fn line_parsing_dedup_incremental_stale_and_bad_utf8() {
        let z1 = parse_line(Format::Zcode, r#"{"completedAt":"2026-09-22T12:17:09.815Z","response":{"providerMetadata":{"anthropic":{"usage":{"input_tokens":6952,"output_tokens":112,"cache_read_input_tokens":41280}}}}}"#).unwrap();
        let z2 = parse_line(Format::Zcode, r#"{"completedAt":"2026-09-22T12:00:00Z","response":{"usage":{"inputTokens":100,"outputTokens":50,"cacheWriteTokens":10,"cacheReadTokens":999}}}"#).unwrap();
        let cl = parse_line(Format::Claude, r#"{"type":"assistant","timestamp":"2026-09-22T12:00:00Z","message":{"id":"m1","usage":{"input_tokens":100,"output_tokens":50,"cache_creation_input_tokens":10,"cache_read_input_tokens":999}}}"#).unwrap();
        let cx = parse_line(Format::Codex, r#"{"timestamp":"2026-08-03T14:03:03Z","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":12644,"cached_input_tokens":8960,"output_tokens":303}}}}"#).unwrap();
        assert_eq!(
            (
                z1.0.tokens,
                z2.0.tokens,
                cl.0.tokens,
                cl.1.as_deref(),
                cx.0.tokens
            ),
            (48344, 1159, 1159, Some("m1"), 21907)
        );
        assert!(parse_line(
            Format::Claude,
            r#"{"type":"queue-operation","timestamp":"2026-09-22T12:00:00Z"}"#
        )
        .is_none());
        assert!(parse_line(
            Format::Codex,
            r#"{"timestamp":"2026-08-03T14:03:03Z","payload":{"type":"done"}}"#
        )
        .is_none());

        let (dir, t0) = (tempfile::tempdir().unwrap(), 1_700_000_000);
        let cf = dir.path().join("p/s.jsonl");
        std::fs::create_dir_all(cf.parent().unwrap()).unwrap();
        let cl_line = |tok| {
            format!("{{\"type\":\"assistant\",\"timestamp\":\"{}\",\"message\":{{\"id\":\"m1\",\"usage\":{{\"input_tokens\":{tok}}}}}}}\n", iso(t0))
        };
        std::fs::write(
            &cf,
            format!("{}{}{}", cl_line(100), cl_line(200), cl_line(300)),
        )
        .unwrap();
        let mut sc = Scanner::new(8);
        sc.scan(Format::Claude, dir.path());
        assert_eq!(sc.sums(t0 + 10, DayBoundary::Utc).today, 100);

        let (dir2, now) = (tempfile::tempdir().unwrap(), 1_790_079_429);
        let zf = dir2.path().join("s.jsonl");
        let zl = |age, tok| {
            format!(
                "{{\"completedAt\":\"{}\",\"response\":{{\"usage\":{{\"inputTokens\":{tok}}}}}}}\n",
                iso(now - age)
            )
        };
        let mut body = format!("{}{}{}", zl(30, 1000), zl(500, 1001), zl(3700, 1002));
        std::fs::write(&zf, &body).unwrap();
        let mut sc2 = Scanner::new(8);
        sc2.scan(Format::Zcode, dir2.path());
        let s = sc2.sums(now, DayBoundary::Utc);
        assert_eq!((s.hour, s.five_hour), (2001, 3003));
        body.push_str(&zl(5, 500));
        std::fs::write(&zf, format!("{body}{{\"completedAt\":\"20")).unwrap();
        sc2.scan(Format::Zcode, dir2.path());
        assert_eq!(
            (sc2.sums(now, DayBoundary::Utc).hour, sc2.files[&zf].offset),
            (2501, body.len() as u64)
        );

        let mut raw = b"{\"completedAt\":\"2026-09-22T12:00".to_vec();
        raw.extend_from_slice(&[0xFF, 0xFE]);
        raw.extend_from_slice(b"00Z\"}\n{\"completedAt\":\"2026-09-22T12:00:00Z\",\"response\":{\"usage\":{\"inputTokens\":777}}}\n");
        std::fs::write(&zf, &raw).unwrap();
        sc2.scan(Format::Zcode, dir2.path());
        assert_eq!(
            (sc2.sums(now, DayBoundary::Utc).today, sc2.files[&zf].offset),
            (777, raw.len() as u64)
        );
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(9 * 86_400);
        std::fs::File::options()
            .append(true)
            .open(&zf)
            .unwrap()
            .set_modified(old)
            .unwrap();
        sc2.scan(Format::Zcode, dir2.path());
        assert!(!sc2.files.contains_key(&zf));
    }
}
