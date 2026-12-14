//! Plan-limit providers (HTTP APIs, OAuth usage lanes, local token ceilings, and row shaping).

use serde_json::{json, Value};

use crate::local_usage::{fmt_tokens, DayBoundary, Sums};
use crate::sources::{
    antigravity_quota, codex_limits, parse_codex_windows, window_label, CodexLimits,
};
use crate::{jf64, ji64, jstr, ju64, truncate, Config, CustomProvider, Paths};

const GLM_LANE: &str = "GLM";
pub(crate) const MAX_JSON_BODY_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone)]
pub struct ProviderRow {
    pub id: String,
    pub name: String,
    pub state: String,
    pub text: String,
    pub percent: Option<f64>,
    pub reset_at: Option<i64>,
}

impl ProviderRow {
    fn plain(id: String, name: impl Into<String>, state: &str, text: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
            state: state.into(),
            text: text.into(),
            percent: None,
            reset_at: None,
        }
    }
}

pub(crate) fn row_id(provider: &str, window: Option<&str>) -> String {
    match window {
        Some(w) => format!("{}:{w}", provider.to_lowercase()),
        None => provider.to_lowercase(),
    }
}

pub(crate) fn filter_by_selection(rows: Vec<ProviderRow>, show: &[String]) -> Vec<ProviderRow> {
    if show.is_empty() {
        return rows;
    }
    rows.into_iter()
        .filter(|r| r.id.is_empty() || show.iter().any(|id| id == &r.id))
        .collect()
}

pub fn row_json(r: &ProviderRow) -> Value {
    json!({"label": r.name, "value": r.text, "state": r.state, "percent": r.percent, "reset_at": r.reset_at})
}

#[derive(Default)]
pub struct HttpState {
    pub rows: Vec<ProviderRow>,
    pub claude_oauth: Option<Vec<ProviderRow>>,
    pub codex_wham: Option<CodexLimits>,
}

impl HttpState {
    pub fn refresh(&mut self, cfg: &Config, paths: &Paths) {
        self.rows = poll_all(cfg);
        if let Some(q) = antigravity_quota() {
            for (w, p) in [("5h", q.five_hour_used), ("week", q.weekly_used)] {
                if let Some(pct) = p {
                    self.rows.push(window_row("Antigravity", w, pct, None));
                }
            }
        }
        self.claude_oauth = claude_oauth_usage(paths);
        self.codex_wham = codex_wham_limits(cfg, paths);
    }
}

fn resolve_key(cfg_key: Option<&str>, env: &str) -> Option<String> {
    cfg_key
        .filter(|k| !k.is_empty())
        .map(str::to_string)
        .or_else(|| std::env::var(env).ok().filter(|k| !k.is_empty()))
}

fn poll_all(cfg: &Config) -> Vec<ProviderRow> {
    let mut rows = Vec::new();
    if let Some(k) = resolve_key(
        cfg.providers
            .openrouter
            .as_ref()
            .and_then(|a| a.api_key.as_deref()),
        "OPENROUTER_API_KEY",
    ) {
        rows.push(openrouter_row(&k));
    }
    if let Some(k) = resolve_key(
        cfg.providers
            .anthropic
            .as_ref()
            .and_then(|a| a.api_key.as_deref()),
        "ANTHROPIC_API_KEY",
    ) {
        rows.push(anthropic_row(&k, cfg.day_boundary()));
    }
    if let Some(zai) = &cfg.providers.zai {
        if let Some(k) = resolve_key(zai.api_key.as_deref(), "Z_AI_API_KEY") {
            rows.extend(zai_rows(&k, zai.host.as_deref()));
        }
    }
    rows.extend(cfg.custom.iter().map(custom_row));
    rows
}

pub fn plan_rows(
    cfg: &Config,
    http: &HttpState,
    sums: &[(&'static str, Sums)],
    paths: &Paths,
    now: i64,
) -> Vec<ProviderRow> {
    let mut rows = http.rows.clone();
    let zai_live = rows.iter().any(|r| r.name.starts_with(GLM_LANE));
    if let Some(lim) = http
        .codex_wham
        .clone()
        .or_else(|| codex_limits(&paths.codex_sessions, now))
    {
        rows.extend(codex_rows("Codex", &lim));
    }
    let ps = |n| {
        sums.iter()
            .find(|(k, _)| *k == n)
            .map(|(_, s)| *s)
            .unwrap_or_default()
    };
    if !zai_live {
        let (z, o) = (ps("Zcode"), ps("OpenCode"));
        rows.extend(local_rows(
            GLM_LANE,
            z.five_hour + o.five_hour,
            z.week + o.week,
            cfg.glm_five_hour_tokens,
            cfg.glm_week_tokens,
        ));
    }
    match &http.claude_oauth {
        Some(cr) => rows.extend(cr.iter().cloned()),
        None => {
            let c = ps("Claude");
            rows.extend(local_rows(
                "Claude",
                c.five_hour,
                c.week,
                cfg.claude_five_hour_tokens,
                cfg.claude_week_tokens,
            ));
        }
    }
    crate::record_detected(&rows);
    filter_by_selection(rows, &cfg.status.show)
}

// ---- HTTP -------------------------------------------------------------------

pub(crate) fn http_agent() -> ureq::Agent {
    pulpit_db::http_agent(std::time::Duration::from_secs(10), false)
}

fn get_json(url: &str, headers: &[(&str, String)]) -> Result<Value, String> {
    let mut req = http_agent().get(url);
    for (k, v) in headers {
        req = req.header(*k, v.as_str());
    }
    let resp = req.call().map_err(|e| format!("network: {e}"))?;
    let status = resp.status().as_u16();
    let body = resp
        .into_body()
        .into_with_config()
        .limit(MAX_JSON_BODY_BYTES)
        .lossy_utf8(true)
        .read_to_string()
        .map_err(|e| format!("body: {e}"))?;
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status} {}", http_error_note(&body)));
    }
    serde_json::from_str(&body).map_err(|e| format!("json: {e}"))
}

fn http_error_note(body: &str) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(body) {
        if let Some(m) = ["/error/message", "/message"]
            .into_iter()
            .filter_map(|p| v.pointer(p)?.as_str())
            .map(str::trim)
            .find(|s| !s.is_empty())
        {
            return truncate(m, 48);
        }
    }
    truncate(&body.split_whitespace().collect::<Vec<_>>().join(" "), 48)
}

// ---- built-in providers -----------------------------------------------------

fn openrouter_row(key: &str) -> ProviderRow {
    match get_json(
        "https://openrouter.ai/api/v1/key",
        &[("Authorization", format!("Bearer {key}"))],
    ) {
        Ok(v) => match v.pointer("/data/usage").and_then(Value::as_f64) {
            Some(used) => numeric_row(
                "OpenRouter",
                used,
                v.pointer("/data/limit").and_then(Value::as_f64),
                Some("$"),
            ),
            None => error_row("OpenRouter", "no usage in response"),
        },
        Err(e) => error_row("OpenRouter", &e),
    }
}

fn anthropic_row(key: &str, b: DayBoundary) -> ProviderRow {
    let now = crate::unix_now();
    let url = anthropic_usage_url(b.day_start(now), now);
    match get_json(
        &url,
        &[
            ("x-api-key", key.into()),
            ("anthropic-version", "2023-06-01".into()),
        ],
    ) {
        Ok(v) => match anthropic_totals(&v) {
            Some(t) if t > 0 => ProviderRow::plain(
                row_id("Anthropic API", None),
                "Anthropic API",
                "ok",
                format!("{} today", fmt_tokens(t)),
            ),
            _ => error_row("Anthropic API", "no usage in response"),
        },
        Err(e) => error_row("Anthropic API", &e),
    }
}

fn anthropic_usage_url(day_start: i64, now: i64) -> String {
    let fmt = |e| {
        chrono::DateTime::from_timestamp(e, 0)
            .unwrap_or(chrono::DateTime::UNIX_EPOCH)
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    };
    format!("https://api.anthropic.com/v1/organizations/usage_report/messages?starting_at={}&ending_at={}&bucket_width=1d", fmt(day_start), fmt(now))
}

fn anthropic_totals(v: &Value) -> Option<u64> {
    if let Some(data) = v.get("data").and_then(Value::as_array) {
        let (mut tot, mut seen) = (0u64, false);
        for r in data.iter().flat_map(|b| {
            b.get("results")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
        }) {
            let f = |k| ju64(r, k).unwrap_or(0);
            let cc = r.get("cache_creation").map_or(0, |c| {
                ju64(c, "ephemeral_5m_input_tokens")
                    .unwrap_or(0)
                    .saturating_add(ju64(c, "ephemeral_1h_input_tokens").unwrap_or(0))
            });
            tot = tot
                .saturating_add(f("uncached_input_tokens"))
                .saturating_add(f("output_tokens"))
                .saturating_add(f("cache_read_input_tokens"))
                .saturating_add(cc);
            seen = true;
        }
        if seen {
            return Some(tot);
        }
    }
    let t = v.get("totals")?;
    let sum = |o: &Value| {
        [
            "input_tokens",
            "output_tokens",
            "cache_creation_input_tokens",
        ]
        .into_iter()
        .map(|k| ju64(o, k).unwrap_or(0))
        .sum::<u64>()
    };
    if t.is_object() {
        Some(sum(t))
    } else {
        Some(t.as_array()?.iter().map(sum).sum())
    }
}

fn custom_row(c: &CustomProvider) -> ProviderRow {
    let hdrs: Vec<(&str, String)> = c
        .headers
        .iter()
        .map(|(k, v)| (k.as_str(), v.clone()))
        .collect();
    match get_json(&c.url, &hdrs) {
        Ok(v) => match json_path(&v, &c.used_path).and_then(Value::as_f64) {
            Some(used) => numeric_row(
                &c.name,
                used,
                c.limit_path
                    .as_deref()
                    .and_then(|p| json_path(&v, p))
                    .and_then(Value::as_f64),
                c.unit.as_deref(),
            ),
            None => error_row(&c.name, "used path not found"),
        },
        Err(e) => error_row(&c.name, &e),
    }
}

// ---- window bars & quota lanes ----------------------------------------------

fn window_row(provider: &str, window: &str, pct: f64, reset_at: Option<i64>) -> ProviderRow {
    let p = pct.clamp(0.0, 100.0);
    ProviderRow {
        id: row_id(provider, Some(window)),
        name: format!("{provider} {window}"),
        state: threshold_state(Some(p)).into(),
        text: limit_text(p, reset_at, crate::unix_now()),
        percent: Some((p * 10.0).round() / 10.0),
        reset_at,
    }
}

fn limit_text(pct: f64, reset_at: Option<i64>, now: i64) -> String {
    let left = 100.0 - pct.clamp(0.0, 100.0);
    let s = if left.fract() == 0.0 {
        format!("{left:.0}%")
    } else {
        format!("{left:.1}%")
    };
    match reset_at.and_then(|r| countdown(r - now)) {
        Some(c) => format!("{s} left, reset {c}"),
        None => format!("{s} left"),
    }
}

fn countdown(secs: i64) -> Option<String> {
    if secs <= 0 {
        return None;
    }
    if secs < 60 {
        return Some("<1m".into());
    }
    let (m, h, d) = (secs / 60, secs / 3600, secs / 86_400);
    let pair = |a, u1, b, u2| {
        if b == 0 {
            format!("{a}{u1}")
        } else {
            format!("{a}{u1} {b}{u2}")
        }
    };
    Some(if m < 60 {
        format!("{m}m")
    } else if h < 24 {
        pair(h, "h", m % 60, "m")
    } else if d < 7 {
        pair(d, "d", h % 24, "h")
    } else {
        pair(d / 7, "w", d % 7, "d")
    })
}

fn codex_rows(name: &str, lim: &CodexLimits) -> Vec<ProviderRow> {
    let rows: Vec<_> = [&lim.primary, &lim.secondary]
        .into_iter()
        .flatten()
        .map(|w| window_row(name, &w.window_label(), w.used_percent, w.resets_at))
        .collect();
    if rows.is_empty() {
        vec![ProviderRow::plain(
            row_id(name, None),
            name,
            "ok",
            format!("{} plan", lim.plan_type.as_deref().unwrap_or("limited")),
        )]
    } else {
        rows
    }
}

fn zai_rows(key: &str, host: Option<&str>) -> Vec<ProviderRow> {
    let base = match zai_base_url(host) {
        Ok(b) => b,
        Err(e) => return vec![error_row(GLM_LANE, &e)],
    };
    let hdrs = [
        ("Authorization", format!("Bearer {key}")),
        ("accept", "application/json".into()),
    ];
    match get_json(&format!("{base}/api/monitor/usage/quota/limit"), &hdrs) {
        Ok(v) => zai_rows_from(v),
        Err(e) => vec![error_row(GLM_LANE, &e)],
    }
}

fn zai_base_url(host: Option<&str>) -> Result<String, String> {
    let Some(h) = host.map(str::trim).filter(|h| !h.is_empty()) else {
        return Ok("https://api.z.ai".into());
    };
    let base = if h.starts_with("http://") || h.starts_with("https://") {
        h.trim_end_matches('/').into()
    } else {
        format!("https://{h}")
    };
    if let Some(rest) = base.strip_prefix("http://") {
        let auth = rest.split('/').next().unwrap_or("");
        let hp = auth
            .strip_prefix('[')
            .and_then(|s| s.split(']').next())
            .unwrap_or_else(|| auth.split(':').next().unwrap_or(""));
        if !(hp.eq_ignore_ascii_case("localhost") || hp == "::1" || hp.starts_with("127.")) {
            return Err("plain http:// host refused".into());
        }
    }
    Ok(base)
}

fn zai_rows_from(v: Value) -> Vec<ProviderRow> {
    if v.get("success").and_then(Value::as_bool) != Some(true) {
        return vec![error_row(
            GLM_LANE,
            jstr(&v, "msg").unwrap_or("quota request rejected"),
        )];
    }
    let Some(limits) = v.pointer("/data/limits").and_then(Value::as_array) else {
        return vec![error_row(GLM_LANE, "no limits in response")];
    };
    let mut wins: Vec<(u64, ProviderRow)> = limits.iter().filter_map(zai_window).collect();
    wins.sort_by_key(|(m, _)| *m);
    if wins.is_empty() {
        let plan = ["level", "planName", "plan_type", "packageName"]
            .into_iter()
            .find_map(|k| jstr(v.pointer("/data")?, k));
        return vec![ProviderRow::plain(
            row_id(GLM_LANE, None),
            GLM_LANE,
            "ok",
            plan.map_or_else(|| "no quota windows".into(), |p| format!("{p} plan")),
        )];
    }
    wins.into_iter().map(|(_, r)| r).collect()
}

fn zai_window(raw: &Value) -> Option<(u64, ProviderRow)> {
    if !matches!(jstr(raw, "type")?, "TOKENS_LIMIT" | "CREDIT_LIMIT") {
        return None;
    }
    let mult = match ju64(raw, "unit")? {
        1 => 1440,
        3 => 60,
        5 => 1,
        6 => 10_080,
        _ => return None,
    };
    let mins = ju64(raw, "number")?.checked_mul(mult)?;
    let mut pct = jf64(raw, "percentage")?;
    let reset =
        ji64(raw, "nextResetTime").map(|ms| if ms > 100_000_000_000 { ms / 1000 } else { ms });
    if let Some(usage) = jf64(raw, "usage").filter(|&u| u > 0.0) {
        let used = match (jf64(raw, "remaining"), jf64(raw, "currentValue")) {
            (Some(r), Some(c)) => Some((usage - r).max(c)),
            (Some(r), None) => Some(usage - r),
            (None, Some(c)) => Some(c),
            _ => None,
        };
        if let Some(u) = used {
            pct = 100.0 * u.clamp(0.0, usage) / usage;
        }
    }
    Some((mins, window_row(GLM_LANE, &window_label(mins), pct, reset)))
}

fn local_rows(
    name: &str,
    five: u64,
    week: u64,
    fcap: Option<u64>,
    wcap: Option<u64>,
) -> Vec<ProviderRow> {
    let mut rows = Vec::new();
    for (w, used, cap) in [("5h", five, fcap), ("week", week, wcap)] {
        match cap.filter(|&c| c > 0) {
            Some(c) => rows.push(window_row(name, w, 100.0 * used as f64 / c as f64, None)),
            None if used > 0 => rows.push(ProviderRow::plain(
                row_id(name, Some(w)),
                format!("{name} {w}"),
                "ok",
                fmt_tokens(used),
            )),
            None => {}
        }
    }
    if rows.is_empty() {
        rows.push(ProviderRow::plain(
            row_id(name, None),
            name,
            "ok",
            "no usage",
        ));
    }
    rows
}

fn percent_rows(
    name: &str,
    five: Option<f64>,
    week: Option<f64>,
    fr: Option<i64>,
    wr: Option<i64>,
) -> Vec<ProviderRow> {
    let norm = |v: Option<f64>| v.map(|p| if p <= 1.0 { p * 100.0 } else { p });
    let rows: Vec<_> = [("5h", norm(five), fr), ("week", norm(week), wr)]
        .into_iter()
        .filter_map(|(w, p, r)| p.map(|pct| window_row(name, w, pct, r)))
        .collect();
    if rows.is_empty() {
        vec![ProviderRow::plain(
            row_id(name, None),
            name,
            "ok",
            "no data",
        )]
    } else {
        rows
    }
}

// ---- Claude & Codex OAuth ---------------------------------------------------

fn claude_oauth_creds(v: &Value, now_ms: i64) -> Option<(String, bool)> {
    let o = v.get("claudeAiOauth").unwrap_or(v);
    if let Some(sc) = o.get("scopes").and_then(Value::as_array) {
        if !sc
            .iter()
            .filter_map(Value::as_str)
            .any(|s| s == "user:profile")
        {
            return None;
        }
    }
    let tok = jstr(o, "accessToken")
        .or_else(|| jstr(o, "access_token"))
        .filter(|s| !s.is_empty())?;
    Some((
        tok.into(),
        ji64(o, "expiresAt").is_some_and(|ms| ms <= now_ms),
    ))
}

fn claude_oauth_usage(paths: &Paths) -> Option<Vec<ProviderRow>> {
    let text =
        std::fs::read_to_string(paths.claude_projects.parent()?.join(".credentials.json")).ok()?;
    let (tok, expired) =
        claude_oauth_creds(&serde_json::from_str(&text).ok()?, crate::unix_now() * 1000)?;
    if expired {
        return None;
    }
    let v = get_json(
        "https://api.anthropic.com/api/oauth/usage",
        &[
            ("Authorization", format!("Bearer {tok}")),
            ("anthropic-beta", "oauth-2025-04-20".into()),
        ],
    )
    .ok()?;
    Some(claude_usage_rows(&v))
}

fn claude_usage_rows(v: &Value) -> Vec<ProviderRow> {
    let util = |k| v.get(k).and_then(|l| jf64(l, "utilization"));
    let rst = |k| {
        v.get(k)
            .and_then(|l| jstr(l, "resets_at"))
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|t| t.timestamp())
    };
    percent_rows(
        "Claude",
        util("five_hour"),
        util("seven_day"),
        rst("five_hour"),
        rst("seven_day"),
    )
}

fn codex_wham_limits(cfg: &Config, paths: &Paths) -> Option<CodexLimits> {
    let home = cfg
        .providers
        .codex
        .as_ref()?
        .home
        .as_deref()
        .filter(|h| !h.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            paths
                .codex_sessions
                .parent()
                .map(std::path::Path::to_path_buf)
        })?;
    let (tok, acc) = codex_auth(&home)?;
    let mut hdrs = vec![
        ("Authorization", format!("Bearer {tok}")),
        ("accept", "application/json".into()),
        ("User-Agent", "pulpit-aidev".into()),
    ];
    if let Some(a) = acc {
        hdrs.push(("ChatGPT-Account-Id", a));
    }
    codex_wham_limits_from(&get_json("https://chatgpt.com/backend-api/wham/usage", &hdrs).ok()?)
}

fn codex_auth(home: &std::path::Path) -> Option<(String, Option<String>)> {
    let v: Value =
        serde_json::from_str(&std::fs::read_to_string(home.join("auth.json")).ok()?).ok()?;
    let t = v.get("tokens")?;
    Some((
        jstr(t, "access_token")?.into(),
        jstr(t, "account_id").map(str::to_string),
    ))
}

fn codex_wham_limits_from(v: &Value) -> Option<CodexLimits> {
    Some(parse_codex_windows(
        v.get("rate_limit")?,
        jstr(v, "plan_type"),
        "primary_window",
        "secondary_window",
        true,
    ))
}

// ---- shaping ----------------------------------------------------------------

fn numeric_row(name: &str, used: f64, limit: Option<f64>, unit: Option<&str>) -> ProviderRow {
    let suf = unit.unwrap_or("");
    let fmt = |v: f64| {
        if unit == Some("$") {
            format!("{suf}{v:.2}")
        } else {
            format!("{v:.1} {suf}").trim().into()
        }
    };
    let pct = limit.filter(|&l| l > 0.0).map(|l| 100.0 * used / l);
    let text = match limit {
        Some(l) => format!("used {} / {}", fmt(used), fmt(l)),
        None => format!("used {}", fmt(used)),
    };
    ProviderRow {
        id: row_id(name, None),
        name: name.into(),
        state: threshold_state(pct).into(),
        text,
        percent: pct.map(|p| (p * 10.0).round() / 10.0),
        reset_at: None,
    }
}

fn error_row(name: &str, err: &str) -> ProviderRow {
    ProviderRow::plain(row_id(name, None), name, "error", err)
}

fn threshold_state(pct: Option<f64>) -> &'static str {
    match pct {
        Some(p) if p >= 85.0 => "high",
        Some(p) if p >= 60.0 => "warn",
        _ => "ok",
    }
}

fn json_path<'a>(mut cur: &'a Value, path: &str) -> Option<&'a Value> {
    for seg in path.split('.') {
        cur = match seg.parse::<usize>() {
            Ok(i) => cur.get(i)?,
            Err(_) => cur.get(seg)?,
        };
    }
    Some(cur)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::RateLimit;

    #[test]
    fn shaping_countdowns_paths_and_parsers() {
        for (u, l, unit, st, txt) in [
            (4.0, Some(10.0), Some("$"), "ok", "used $4.00 / $10.00"),
            (7.0, Some(10.0), Some("$"), "warn", "used $7.00 / $10.00"),
            (9.0, Some(10.0), Some("$"), "high", "used $9.00 / $10.00"),
            (4.0, None, Some("$"), "ok", "used $4.00"),
            (3.0, Some(10.0), Some("cr"), "ok", "used 3.0 cr / 10.0 cr"),
        ] {
            let r = numeric_row("X", u, l, unit);
            assert_eq!((r.state.as_str(), r.text.as_str()), (st, txt));
        }
        let v = json!({"data":{"rows":[{"used":1},{"used":2}]}});
        assert_eq!(
            json_path(&v, "data.rows.1.used").and_then(Value::as_i64),
            Some(2)
        );
        assert!(json_path(&v, "data.nope").is_none());
        assert_eq!(http_error_note("Bad  gw\n try"), "Bad gw try");
        assert_eq!(http_error_note(r#"{"message":"quota"}"#), "quota");

        let now = 1_800_000_000;
        let cds = [
            (34.0, None, "66% left"),
            (93.4, None, "6.6% left"),
            (100.0, None, "0% left"),
            (34.0, Some(now + 3600), "66% left, reset 1h"),
            (34.0, Some(now + 4980), "66% left, reset 1h 23m"),
            (34.0, Some(now + 2700), "66% left, reset 45m"),
            (34.0, Some(now + 30), "66% left, reset <1m"),
            (34.0, Some(now + 3 * 86_400), "66% left, reset 3d"),
            (
                34.0,
                Some(now + 3 * 86_400 + 14400),
                "66% left, reset 3d 4h",
            ),
            (34.0, Some(now + 14 * 86_400), "66% left, reset 2w"),
            (34.0, Some(now - 10), "66% left"),
        ];
        for (p, r, w) in cds {
            assert_eq!(limit_text(p, r, now), w);
        }

        let rows = vec![
            window_row("GLM", "5h", 34.0, None),
            window_row("Claude", "week", 9.0, None),
        ];
        assert_eq!(filter_by_selection(rows.clone(), &[]).len(), 2);
        assert_eq!(
            filter_by_selection(rows, &["claude:week".into()])[0].name,
            "Claude week"
        );

        assert_eq!(
            local_rows("GLM", 100_000, 1_000_000, None, None)[0].text,
            "100.0K"
        );
        assert_eq!(
            local_rows("GLM", 100_000, 950_000, Some(1_000_000), Some(1_000_000))[1].state,
            "high"
        );
        assert_eq!(local_rows("GLM", 0, 0, None, None)[0].text, "no usage");
        assert_eq!(
            local_rows("GLM", 0, 0, Some(1_000_000), None)[0].text,
            "100% left"
        );

        let cr = codex_rows(
            "Codex",
            &CodexLimits {
                plan_type: Some("pro".into()),
                primary: Some(RateLimit {
                    used_percent: 65.0,
                    window_minutes: 300,
                    resets_at: Some(crate::unix_now() + 7200),
                }),
                secondary: Some(RateLimit {
                    used_percent: 12.0,
                    window_minutes: 10_080,
                    resets_at: None,
                }),
            },
        );
        assert_eq!(
            (
                cr[0].name.as_str(),
                cr[0].state.as_str(),
                cr[1].text.as_str()
            ),
            ("Codex 5h", "warn", "88% left")
        );
        assert_eq!(
            codex_rows(
                "Codex",
                &CodexLimits {
                    plan_type: Some("free".into()),
                    ..Default::default()
                }
            )[0]
            .text,
            "free plan"
        );

        let wl = codex_wham_limits_from(&json!({"plan_type":"pro","rate_limit":{
            "primary_window":{"used_percent":34,"reset_at":1790000000,"limit_window_seconds":18000},
            "secondary_window":{"used_percent":12,"reset_at":1790900000,"limit_window_seconds":604800}
        }})).unwrap();
        assert_eq!(
            (
                wl.primary.unwrap().window_label().as_str(),
                wl.secondary.unwrap().window_label().as_str()
            ),
            ("5h", "week")
        );
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("auth.json"),
            r#"{"tokens":{"access_token":"a","account_id":"1"}}"#,
        )
        .unwrap();
        assert_eq!(codex_auth(dir.path()), Some(("a".into(), Some("1".into()))));

        let cv = json!({"claudeAiOauth":{"accessToken":"t","expiresAt":1900000000000i64,"scopes":["user:profile"]}});
        assert_eq!(
            claude_oauth_creds(&cv, 1_800_000_000_000),
            Some(("t".into(), false))
        );
        assert_eq!(
            claude_oauth_creds(&cv, 1_900_000_000_000),
            Some(("t".into(), true))
        );
        assert!(claude_oauth_creds(
            &json!({"claudeAiOauth":{"accessToken":"t","scopes":["other"]}}),
            0
        )
        .is_none());
        let cu = claude_usage_rows(
            &json!({"five_hour":{"utilization":33.0,"resets_at":"2030-04-11T07:00:00+00:00"},"seven_day":{"utilization":0.13}}),
        );
        assert_eq!(
            (cu[0].percent, cu[0].reset_at, cu[1].percent),
            (Some(33.0), Some(1_902_121_200), Some(13.0))
        );

        let url = anthropic_usage_url(0, 3600);
        assert!(
            url.contains("starting_at=1970-01-01T00:00:00Z") && url.ends_with("bucket_width=1d")
        );
        assert_eq!(
            anthropic_totals(
                &json!({"data":[{"results":[{"uncached_input_tokens":1500,"output_tokens":500,"cache_read_input_tokens":200,"cache_creation":{"ephemeral_5m_input_tokens":10,"ephemeral_1h_input_tokens":5}}]}]})
            ),
            Some(2215)
        );
        assert_eq!(
            anthropic_totals(
                &json!({"totals":{"input_tokens":10,"output_tokens":20,"cache_creation_input_tokens":5}})
            ),
            Some(35)
        );

        assert_eq!(zai_base_url(None).unwrap(), "https://api.z.ai");
        assert_eq!(zai_base_url(Some("http://[::1]")).unwrap(), "http://[::1]");
        assert!(zai_base_url(Some("http://api.z.ai")).is_err());
        let zr = zai_rows_from(json!({"success":true,"data":{"level":"pro","limits":[
            {"type":"TOKENS_LIMIT","unit":3,"number":5,"percentage":34,"usage":120000,"currentValue":40800,"nextResetTime":1806073946574i64},
            {"type":"TOKENS_LIMIT","unit":6,"number":1,"percentage":0,"usage":600000,"remaining":540000,"currentValue":0}
        ]}}));
        assert_eq!(
            (zr[0].name.as_str(), zr[0].reset_at, zr[1].percent),
            ("GLM 5h", Some(1_806_073_946), Some(10.0))
        );
        assert_eq!(
            zai_rows_from(json!({"success":false,"msg":"bad"}))[0].state,
            "error"
        );
        assert_eq!(
            zai_rows_from(json!({"success":true,"data":{"level":"lite","limits":[]}}))[0].text,
            "lite plan"
        );

        let paths = Paths {
            config: "u".into(),
            zcode_cli: "Z:/n".into(),
            claude_projects: "Z:/n".into(),
            codex_sessions: "Z:/n".into(),
            opencode_db: "Z:/n".into(),
            antigravity_conversations: "Z:/n".into(),
        };
        let sums = [
            (
                "Claude",
                Sums {
                    five_hour: 100_000,
                    week: 1_000_000,
                    ..Default::default()
                },
            ),
            (
                "OpenCode",
                Sums {
                    five_hour: 50_000,
                    ..Default::default()
                },
            ),
        ];
        let http = HttpState {
            rows: vec![numeric_row("OpenRouter", 4.0, Some(10.0), Some("$"))],
            ..Default::default()
        };
        let names: Vec<_> = plan_rows(&Config::default(), &http, &sums, &paths, now)
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(names, ["OpenRouter", "GLM 5h", "Claude 5h", "Claude week"]);
        let http2 = HttpState {
            rows: vec![window_row(GLM_LANE, "5h", 34.0, None)],
            ..Default::default()
        };
        let names2: Vec<_> = plan_rows(&Config::default(), &http2, &sums, &paths, now)
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(names2, ["GLM 5h", "Claude 5h", "Claude week"]);
    }

    #[test]
    fn oversized_response_bodies_error_instead_of_buffering() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let srv = std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut s, _) = l.accept().unwrap();
            let (mut h, mut b) = (Vec::new(), [0u8; 1024]);
            while !h.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = s.read(&mut b).unwrap();
                if n == 0 {
                    break;
                }
                h.extend_from_slice(&b[..n]);
            }
            let body = vec![b'a'; (MAX_JSON_BODY_BYTES as usize) + 65_536];
            let _ = s.write_all(
                format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).as_bytes(),
            );
            let _ = s.write_all(&body);
        });
        assert!(get_json(&format!("http://{addr}/limits"), &[])
            .unwrap_err()
            .starts_with("body:"));
        srv.join().unwrap();
    }
}
