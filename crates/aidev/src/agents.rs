//! Agent progress aggregation across ZCode, Claude Code, Codex, OpenCode, and Antigravity.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::sources::{antigravity_sessions, codex_sessions, opencode_sessions};
use crate::{
    basename, jstr, mtime, read_head, sqlite_query, tail_chars, truncate, Config, Paths,
    DONE_GRACE_SECS,
};

const PER_PROJECT_CAP: usize = 2;
const MAX_ROWS: usize = 12;
const PROVIDERS: [&str; 5] = ["zcode", "claude", "codex", "opencode", "antigravity"];

pub(crate) struct AgentSession {
    pub provider: &'static str,
    pub project: String,
    pub title: String,
    pub last_ts: i64,
}

pub(crate) fn journal_sessions(
    db: &Path,
    sql: &str,
    provider: &'static str,
    cfg: &Config,
    now: i64,
    out: &mut Vec<AgentSession>,
) {
    let cutoff_ms = (now - cfg.agent_done_secs - DONE_GRACE_SECS).max(0) * 1000;
    let rows = sqlite_query(db, sql, [cutoff_ms], |r| {
        Ok((
            r.get::<_, Option<String>>(0)?.unwrap_or_default(),
            r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            r.get::<_, Option<i64>>(2)?.unwrap_or_default(),
        ))
    });
    for (title, dir, ts_ms) in rows {
        out.push(AgentSession {
            provider,
            project: if dir.is_empty() {
                provider.into()
            } else {
                basename(&dir)
            },
            title: if title.trim().is_empty() {
                "session".into()
            } else {
                truncate(title.trim(), 34)
            },
            last_ts: ts_ms / 1000,
        });
    }
}

pub fn snapshot(cfg: &Config, paths: &Paths, now: i64) -> Value {
    let mut sessions = Vec::new();
    journal_sessions(
        &paths.zcode_cli.join("db/db.sqlite"),
        "SELECT title, directory, time_updated FROM session WHERE parent_id IS NULL AND time_archived IS NULL AND time_updated > ?1",
        "zcode", cfg, now, &mut sessions,
    );
    if sessions.is_empty() {
        rollout_fallback(&paths.zcode_cli.join("rollout"), &mut sessions);
    }
    claude_sessions(&paths.claude_projects, &mut sessions);
    codex_sessions(&paths.codex_sessions, cfg, now, &mut sessions);
    opencode_sessions(&paths.opencode_db, cfg, now, &mut sessions);
    antigravity_sessions(&paths.antigravity_conversations, cfg, now, &mut sessions);

    let vis: Vec<(&AgentSession, &'static str)> = sessions
        .iter()
        .filter_map(|s| {
            classify((now - s.last_ts).max(0), cfg)
                .filter(|&st| st != "done")
                .map(|st| (s, st))
        })
        .collect();
    let cnt = |w| vis.iter().filter(|(_, s)| *s == w).count() as u32;
    let parts: Vec<String> = [(cnt("working"), "working"), (cnt("attention"), "attention")]
        .into_iter()
        .filter(|(c, _)| *c > 0)
        .map(|(c, l)| format!("{c} {l}"))
        .collect();
    let summary = if parts.is_empty() {
        "idle".into()
    } else {
        parts.join(" · ")
    };

    let mut rows = grouped_rows(&vis, now);
    if rows.is_empty() {
        rows.push(json!({"label": "no agent activity", "value": "", "state": "off"}));
    }
    let compact: Vec<Value> = PROVIDERS.into_iter().filter_map(|p| {
        let w = vis.iter().filter(|(s, st)| s.provider == p && *st == "working").count() as u32;
        let a = vis.iter().filter(|(s, st)| s.provider == p && *st == "attention").count() as u32;
        (w + a > 0).then(|| json!({"provider": p, "count": w + a, "state": if a > 0 { "attention" } else { "working" }}))
    }).collect();
    json!({"title": "Agent progress", "rows": rows, "compact": compact, "summary": summary})
}

fn grouped_rows(vis: &[(&AgentSession, &'static str)], now: i64) -> Vec<Value> {
    let mut buckets: BTreeMap<&str, Vec<(&AgentSession, &'static str)>> = BTreeMap::new();
    for &(s, st) in vis {
        buckets.entry(s.project.as_str()).or_default().push((s, st));
    }
    let rank = |st: &str| match st {
        "working" => 0u8,
        "attention" => 1,
        _ => 2,
    };
    let mut projects: Vec<_> = buckets.into_iter().collect();
    projects.sort_by_key(|(_, l)| {
        (
            l.iter().map(|(_, st)| rank(st)).min().unwrap_or(2),
            std::cmp::Reverse(l.iter().map(|(s, _)| s.last_ts).max().unwrap_or(0)),
        )
    });
    let mut rows = Vec::new();
    for (project, mut list) in projects {
        if rows.len() + 2 > MAX_ROWS {
            break;
        }
        rows.push(json!({"label": project, "state": "header"}));
        list.sort_by_key(|(s, st)| (rank(st), std::cmp::Reverse(s.last_ts)));
        for (s, st) in list.into_iter().take(PER_PROJECT_CAP) {
            let lbl = match st {
                "working" => "working",
                "attention" => "check?",
                _ => "done",
            };
            rows.push(json!({"label": s.title, "value": format!("{lbl} · {}", fmt_age((now - s.last_ts).max(0))), "state": st, "provider": s.provider}));
        }
    }
    rows
}

pub(crate) fn classify(age: i64, cfg: &Config) -> Option<&'static str> {
    if age <= cfg.agent_fresh_secs {
        Some("working")
    } else if age <= cfg.agent_attention_secs {
        Some("attention")
    } else if age <= cfg.agent_done_secs {
        Some("done")
    } else {
        None
    }
}

fn fmt_age(s: i64) -> String {
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m", s / 60)
    } else {
        format!("{}h", s / 3600)
    }
}

fn rollout_fallback(dir: &Path, out: &mut Vec<AgentSession>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for p in entries.flatten().map(|e| e.path()) {
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        let Some(id) = name
            .strip_prefix("model-io-sess_")
            .and_then(|s| s.strip_suffix(".jsonl"))
        else {
            continue;
        };
        let Some(last_ts) = mtime(&p) else { continue };
        out.push(AgentSession {
            provider: "zcode",
            project: "zcode".into(),
            title: format!("Zcode {}", id.chars().take(4).collect::<String>()),
            last_ts,
        });
    }
}

fn claude_sessions(root: &Path, out: &mut Vec<AgentSession>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for dir in entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
        let Some((last_ts, tr)) = freshest_jsonl(&dir) else {
            continue;
        };
        let (cwd, prompt) = claude_head(&tr);
        let raw = dir.file_name().unwrap_or_default().to_string_lossy();
        let cleaned = raw
            .trim_start_matches(|c: char| c.is_ascii_alphabetic())
            .trim_start_matches('-');
        let stem = tr
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        out.push(AgentSession {
            provider: "claude",
            project: cwd.unwrap_or_else(|| truncate(cleaned, 24)),
            title: prompt.unwrap_or_else(|| format!("claude {}", tail_chars(&stem, 4))),
            last_ts,
        });
    }
}

fn freshest_jsonl(dir: &Path) -> Option<(i64, PathBuf)> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("jsonl"))
        .filter_map(|p| mtime(&p).map(|t| (t, p)))
        .max_by_key(|(t, _)| *t)
}

fn claude_head(path: &Path) -> (Option<String>, Option<String>) {
    let Some(text) = read_head(path, 256 * 1024) else {
        return (None, None);
    };
    let (mut cwd, mut prompt) = (None, None);
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if cwd.is_none() {
            cwd = jstr(&v, "cwd").map(basename).filter(|s| !s.is_empty());
        }
        if prompt.is_none() && jstr(&v, "type") == Some("user") {
            let txt = match v.pointer("/message/content") {
                Some(Value::String(s)) => Some(s.as_str()),
                Some(Value::Array(a)) => a.iter().find_map(|i| {
                    (jstr(i, "type") == Some("text"))
                        .then(|| jstr(i, "text"))
                        .flatten()
                }),
                _ => None,
            };
            prompt = txt
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty() && !s.starts_with('<'));
        }
        if cwd.is_some() && prompt.is_some() {
            break;
        }
    }
    (cwd, prompt)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed(db: &Path, rows: &[(&str, &str, &str, i64)]) {
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        let conn = rusqlite::Connection::open(db).unwrap();
        conn.execute_batch("CREATE TABLE session (id TEXT, parent_id TEXT, title TEXT, directory TEXT, time_updated INTEGER, time_archived INTEGER);").unwrap();
        for (i, (m, t, d, ts)) in rows.iter().enumerate() {
            conn.execute(
                "INSERT INTO session VALUES (?1,?2,?3,?4,?5,NULL)",
                rusqlite::params![
                    format!("s{i}"),
                    (*m == "sub").then_some("s0"),
                    t,
                    d,
                    ts * 1000
                ],
            )
            .unwrap();
        }
    }

    fn paths(d: &Path) -> Paths {
        Paths {
            config: "u".into(),
            zcode_cli: d.into(),
            claude_projects: d.join("c"),
            codex_sessions: d.join("x"),
            opencode_db: d.join("o.db"),
            antigravity_conversations: d.join("a"),
        }
    }

    #[test]
    fn classify_grouping_idle_and_claude_head() {
        let cfg = Config::default();
        for (age, w) in [
            (0, Some("working")),
            (180, Some("working")),
            (181, Some("attention")),
            (900, Some("attention")),
            (901, Some("done")),
            (14_400, Some("done")),
            (14_401, None),
        ] {
            assert_eq!(classify(age, &cfg), w);
        }
        assert_eq!(
            (fmt_age(45), fmt_age(300), fmt_age(7_200)),
            ("45s".into(), "5m".into(), "2h".into())
        );
        assert_eq!(
            (basename(r"F:\p\a b"), basename(r"F:\p\a b\")),
            ("a b".into(), "a b".into())
        );

        let dir = tempfile::tempdir().unwrap();
        let idle = snapshot(&cfg, &paths(dir.path()), 1_800_000_000);
        assert!(
            idle["summary"] == "idle"
                && idle["rows"][0]["state"] == "off"
                && idle["compact"].as_array().unwrap().is_empty()
        );

        let now = crate::unix_now();
        seed(
            &dir.path().join("db/db.sqlite"),
            &[
                ("s1", "Fix grid", "F:\\p\\demo", now - 120),
                ("sub", "Rev", "F:\\x", now - 30),
                ("s3", "Rebrand", "F:\\p\\demo", now - 500),
                ("s2", "Old", "F:\\p\\o", now - 3_600),
            ],
        );
        let v = snapshot(&cfg, &paths(dir.path()), now);
        assert_eq!(
            (
                &v["rows"][0]["label"],
                &v["rows"][1]["label"],
                &v["rows"][2]["label"],
                &v["summary"]
            ),
            (
                &json!("demo"),
                &json!("Fix grid"),
                &json!("Rebrand"),
                &json!("1 working · 1 attention")
            )
        );
        assert_eq!(
            (
                &v["compact"][0]["provider"],
                &v["compact"][0]["count"],
                &v["compact"][0]["state"]
            ),
            (&json!("zcode"), &json!(2), &json!("attention"))
        );

        let dir2 = tempfile::tempdir().unwrap();
        seed(
            &dir2.path().join("db/db.sqlite"),
            &[("s1", "Old", "F:\\p\\a", now - 3_600)],
        );
        assert_eq!(snapshot(&cfg, &paths(dir2.path()), now)["summary"], "idle");

        let f1 = dir.path().join("t1.jsonl");
        std::fs::write(&f1, r#"{"type":"user","message":{"content":[{"type":"text","text":"Fix login"}]},"cwd":"F:\\p\\demo app"}"#).unwrap();
        assert_eq!(
            claude_head(&f1),
            (Some("demo app".into()), Some("Fix login".into()))
        );
        let f2 = dir.path().join("t2.jsonl");
        std::fs::write(&f2, "{\"type\":\"user\",\"message\":{\"content\":\"<cmd/>\"},\"cwd\":\"\"}\n{\"type\":\"user\",\"message\":{\"content\":\"real\"},\"cwd\":\"F:\\\\p\\\\demo\"}\n").unwrap();
        assert_eq!(claude_head(&f2), (Some("demo".into()), Some("real".into())));
    }
}
