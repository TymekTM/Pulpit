//! HTTP request action execution, parsing, redaction, and placeholder substitution.

use std::io::Read as _;
use std::time::{Duration, Instant};

use pulpit_actions::EventSink;
use serde_json::Value;

use crate::SqlBackend;

const MAX_RESPONSE_BODY: u64 = 512 * 1024;

#[derive(Debug, Clone, serde::Deserialize)]
pub struct HttpRequestConfig {
    #[serde(default = "default_method")]
    pub method: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub headers: String,
    #[serde(default)]
    pub body: String,
    #[serde(default = "default_body_type", alias = "bodyType", alias = "body_type")]
    pub body_type: String,
    #[serde(
        default = "default_timeout",
        alias = "timeout_seconds",
        alias = "timeoutSeconds"
    )]
    pub timeout: Option<u64>,
    #[serde(
        default,
        alias = "ignoreCertErrors",
        alias = "ignore_cert_errors",
        alias = "insecure"
    )]
    pub ignore_cert_errors: Option<CertErrorOption>,
    #[serde(
        default,
        alias = "responseVar",
        alias = "response_var",
        alias = "var",
        alias = "variable"
    )]
    pub response_var: Option<String>,
    #[serde(default, alias = "jsonPath", alias = "json_path", alias = "path")]
    pub json_path: Option<String>,
}

fn default_method() -> String {
    "GET".into()
}
fn default_body_type() -> String {
    "none".into()
}
fn default_timeout() -> Option<u64> {
    Some(10)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CertErrorOption(pub bool);

impl<'de> serde::Deserialize<'de> for CertErrorOption {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = CertErrorOption;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a boolean, string, or integer")
            }
            fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E> {
                Ok(CertErrorOption(v))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
                Ok(CertErrorOption(v != 0))
            }
            fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
                Ok(CertErrorOption(v != 0))
            }
            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
                Ok(CertErrorOption(matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "true" | "yes" | "1" | "tak" | "on"
                )))
            }
        }
        d.deserialize_any(V)
    }
}

pub fn parse_headers(raw: &str) -> Vec<(String, String)> {
    raw.lines()
        .filter_map(|line| {
            let (name, val) = line.trim().split_once(':')?;
            let name = name.trim();
            (!name.is_empty()).then(|| (name.to_string(), val.trim().to_string()))
        })
        .collect()
}

pub fn is_sensitive_header(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    matches!(l.as_str(), "authorization" | "cookie")
        || l.contains("token")
        || l.contains("key")
        || l.contains("secret")
}

pub fn redact_headers(headers: &[(String, String)]) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(k, v)| {
            (
                k.clone(),
                if is_sensitive_header(k) {
                    "[REDACTED]".into()
                } else {
                    v.clone()
                },
            )
        })
        .collect()
}

pub(crate) fn log_safe_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return "[url]".into();
    };
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .rsplit('@')
        .next()
        .unwrap_or("");
    if scheme.is_empty()
        || host.is_empty()
        || !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    {
        return "[url]".into();
    }
    format!("{scheme}://{host}/…")
}

pub fn url_encode(input: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

pub fn substitute_placeholders(
    template: &str,
    is_url: bool,
    lookup: impl Fn(&str) -> Option<String>,
) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{var:") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 6..];
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[start..]);
            return out;
        };
        if let Some(val) = lookup(after[..end].trim()) {
            out.push_str(&if is_url { url_encode(&val) } else { val });
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

pub fn extract_json_value(json: &Value, path: &str) -> Option<String> {
    let path = path.trim();
    if path.is_empty() {
        return None;
    }
    let target = if path.starts_with('/') {
        json.pointer(path)
    } else {
        path.split('.')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .try_fold(json, |cur, part| {
                cur.as_object().and_then(|o| o.get(part)).or_else(|| {
                    cur.as_array()
                        .and_then(|a| a.get(part.parse::<usize>().ok()?))
                })
            })
    };
    target.map(|val| match val {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    })
}

pub(crate) fn execute_http_action(
    backend: &SqlBackend,
    cmd: &pulpit_actions::Command,
    sink: &mut dyn EventSink,
) {
    let cfg: HttpRequestConfig = match cmd.command.as_deref() {
        Some(c) => match serde_json::from_str(c) {
            Ok(cfg) => cfg,
            Err(e) => {
                tracing::warn!(kind = "http-request", error = %e, "Invalid http-request JSON");
                return backend.set_last_http_error(format!("Invalid HTTP configuration: {e}"));
            }
        },
        None => {
            tracing::warn!(kind = "http-request", "Tile has no command configuration");
            return backend.set_last_http_error("No HTTP request configuration provided".into());
        }
    };
    if cfg.url.trim().is_empty() {
        tracing::warn!(kind = "http-request", "Tile has empty URL configured");
        return backend.set_last_http_error("No URL configured for HTTP request".into());
    }

    let sink_vals = &*sink;
    let lookup = move |k: &str| {
        sink_vals
            .get_app_value(k)
            .or_else(|| backend.get_custom_value(k))
    };
    let url = substitute_placeholders(&cfg.url, true, lookup);
    let body = substitute_placeholders(&cfg.body, false, lookup);
    let mut headers = parse_headers(&cfg.headers);
    for (_, v) in &mut headers {
        *v = substitute_placeholders(v, false, lookup);
    }
    let default_ct = match cfg.body_type.trim().to_ascii_lowercase().as_str() {
        "json" => Some("application/json"),
        "form" => Some("application/x-www-form-urlencoded"),
        "text" => Some("text/plain"),
        _ => None,
    };
    if let Some(ct) = default_ct {
        if !headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        {
            headers.push(("Content-Type".into(), ct.into()));
        }
    }

    let timeout = Duration::from_secs(cfg.timeout.unwrap_or(10).max(1));
    let agent = backend.http_request_agent(cfg.ignore_cert_errors.is_some_and(|o| o.0));
    tracing::debug!(headers = ?redact_headers(&headers), "HTTP request headers");
    let method = cfg.method.trim().to_ascii_uppercase();
    let t0 = Instant::now();
    let res = send_request(agent, &method, &url, &headers, &body, timeout);
    let ms = t0.elapsed().as_millis();

    match res {
        Ok(mut resp) => {
            let status = resp.status().as_u16();
            tracing::info!(%method, url = %log_safe_url(&url), status, duration_ms = ms, "HTTP request completed");
            let mut body_str = String::new();
            let _ = resp
                .body_mut()
                .as_reader()
                .take(MAX_RESPONSE_BODY)
                .read_to_string(&mut body_str);
            if let Some(var_key) = cfg
                .response_var
                .as_deref()
                .map(str::trim)
                .filter(|k| !k.is_empty())
            {
                let val = cfg
                    .json_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .and_then(|p| {
                        serde_json::from_str::<Value>(&body_str)
                            .ok()
                            .and_then(|j| extract_json_value(&j, p))
                    })
                    .unwrap_or_else(|| status.to_string());
                sink.app_value(var_key, &val);
                backend.set_custom_value(var_key, &val);
            }
        }
        Err(e) => {
            let safe = log_safe_url(&url);
            tracing::warn!(%method, url = %safe, duration_ms = ms, error = %e.to_string().replace(&url, &safe), "HTTP request failed");
            backend.set_last_http_error(format!("HTTP request failed: {e}"));
        }
    }
}

fn with_config_and_headers<B>(
    mut req: ureq::RequestBuilder<B>,
    headers: &[(String, String)],
    timeout: Duration,
) -> ureq::RequestBuilder<B> {
    req = req.config().timeout_global(Some(timeout)).build();
    for (k, v) in headers {
        req = req.header(k, v);
    }
    req
}

fn send_body(
    req: ureq::RequestBuilder<ureq::typestate::WithBody>,
    body: &str,
) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
    if body.is_empty() {
        req.send_empty()
    } else {
        req.send(body.as_bytes())
    }
}

fn send_request(
    agent: &ureq::Agent,
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: &str,
    timeout: Duration,
) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
    match method {
        "POST" => send_body(
            with_config_and_headers(agent.post(url), headers, timeout),
            body,
        ),
        "PUT" => send_body(
            with_config_and_headers(agent.put(url), headers, timeout),
            body,
        ),
        "PATCH" => send_body(
            with_config_and_headers(agent.patch(url), headers, timeout),
            body,
        ),
        "DELETE" => with_config_and_headers(agent.delete(url), headers, timeout).call(),
        _ => with_config_and_headers(agent.get(url), headers, timeout).call(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulpit_legacy::Backend;
    use serde_json::json;
    use std::collections::HashMap;
    use std::io::Write as _;

    struct LocalServer(
        std::net::SocketAddr,
        Option<std::thread::JoinHandle<String>>,
    );
    impl LocalServer {
        fn serve_once(status: &str, body: &str) -> Self {
            let answer = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = l.local_addr().unwrap();
            let h = std::thread::spawn(move || {
                let (mut s, _) = l.accept().unwrap();
                s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let (mut raw, mut buf) = (Vec::new(), [0u8; 4096]);
                let head = loop {
                    let n = s.read(&mut buf).unwrap();
                    if n == 0 {
                        break raw.len();
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(p) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        break p + 4;
                    }
                };
                let len: usize = String::from_utf8_lossy(&raw[..head])
                    .to_ascii_lowercase()
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:")?.trim().parse().ok())
                    .unwrap_or(0);
                while raw.len() < head + len {
                    let n = s.read(&mut buf).unwrap();
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                }
                let _ = s.write_all(answer.as_bytes());
                String::from_utf8_lossy(&raw).into_owned()
            });
            Self(addr, Some(h))
        }
        fn request(&mut self) -> String {
            self.1.take().unwrap().join().unwrap()
        }
    }
    impl Drop for LocalServer {
        fn drop(&mut self) {
            if let Some(h) = self.1.take() {
                let _ = h.join();
            }
        }
    }

    #[derive(Default)]
    struct VarSink(Vec<(String, String)>);
    impl EventSink for VarSink {
        fn change_board(&mut self, _: i64) {}
        fn app_value(&mut self, k: &str, v: &str) {
            self.0.push((k.into(), v.into()));
        }
    }

    fn run_http(command: Value, seed: Option<(&str, &str)>) -> (SqlBackend, VarSink) {
        let b = SqlBackend::new(
            pulpit_db::Db::open_or_create(std::path::Path::new(":memory:")).unwrap(),
        );
        if let Some((k, v)) = seed {
            b.set_custom_value(k, v);
        }
        let mut sink = VarSink::default();
        let row = pulpit_db::ButtonRow {
            kind: "http-request".into(),
            command: Some(command.to_string()),
            mode: "button".into(),
            ..Default::default()
        };
        b.exec(row, false, &mut sink);
        (b, sink)
    }

    #[test]
    fn parsing_redaction_substitution_and_json_extract() {
        let parsed = parse_headers(
            "Content-Type: application/json\nAuthorization: Bearer a:b\n\n  X-Custom: val  \n",
        );
        assert_eq!(
            parsed,
            vec![
                ("Content-Type".into(), "application/json".into()),
                ("Authorization".into(), "Bearer a:b".into()),
                ("X-Custom".into(), "val".into())
            ]
        );
        let hdrs: Vec<(String, String)> = [
            ("Content-Type", "application/json"),
            ("Authorization", "s"),
            ("Cookie", "c"),
            ("X-Api-Key", "k"),
            ("X-Auth-Token", "t"),
            ("Client-Secret", "x"),
            ("Accept", "*/*"),
        ]
        .into_iter()
        .map(|(k, v)| (k.into(), v.into()))
        .collect();
        let red = redact_headers(&hdrs);
        let vals: Vec<&str> = red.iter().map(|(_, v)| v.as_str()).collect();
        assert_eq!(
            vals,
            vec![
                "application/json",
                "[REDACTED]",
                "[REDACTED]",
                "[REDACTED]",
                "[REDACTED]",
                "[REDACTED]",
                "*/*"
            ]
        );

        for (inp, want) in [
            (
                "https://hooks.example.com/services/T0/B0/s3cr3t?x=1#f",
                "https://hooks.example.com/…",
            ),
            (
                "http://user:pw@host.local:8080/a/b",
                "http://host.local:8080/…",
            ),
            ("http://127.0.0.1:9", "http://127.0.0.1:9/…"),
            ("not a url", "[url]"),
            ("://nohost", "[url]"),
        ] {
            let out = log_safe_url(inp);
            assert!(
                out == want
                    && !out.contains("s3cr3t")
                    && !out.contains("pw")
                    && !out.contains("x=1")
            );
        }

        let vars: HashMap<&str, String> = [
            ("device", "living room light".into()),
            ("query", "a&b=c".into()),
            ("state", "on".into()),
        ]
        .into();
        let u = substitute_placeholders(
            "https://ha/s/{{var:device}}?q={{var:query}}&m={{var:unset}}",
            true,
            |k| vars.get(k).cloned(),
        );
        assert_eq!(u, "https://ha/s/living%20room%20light?q=a%26b%3Dc&m=");
        let b = substitute_placeholders(
            r#"{"e":"{{var:device}}","s":"{{var:state}}"}"#,
            false,
            |k| vars.get(k).cloned(),
        );
        assert_eq!(b, r#"{"e":"living room light","s":"on"}"#);

        let j = json!({ "state": "active", "items": [{ "id": 101 }, { "name": "fan" }], "data": { "temp": 21.5, "sensors": [{ "val": "22C" }] } });
        for (p, want) in [
            ("/state", Some("active")),
            ("/items/0/id", Some("101")),
            ("/items/1/name", Some("fan")),
            ("/missing", None),
            ("data.temp", Some("21.5")),
            ("data.sensors.0.val", Some("22C")),
            ("data.missing", None),
        ] {
            assert_eq!(extract_json_value(&j, p).as_deref(), want);
        }

        #[derive(serde::Deserialize)]
        struct C {
            insecure: Option<CertErrorOption>,
        }
        for (raw, want) in [
            (r#"{"insecure":true}"#, Some(true)),
            (r#"{"insecure":"tak"}"#, Some(true)),
            (r#"{"insecure":"false"}"#, Some(false)),
            (r#"{"insecure":0}"#, Some(false)),
            ("{}", None),
        ] {
            assert_eq!(
                serde_json::from_str::<C>(raw)
                    .unwrap()
                    .insecure
                    .map(|o| o.0),
                want
            );
        }
    }

    #[test]
    fn http_exec_end_to_end_and_errors() {
        let mut s1 = LocalServer::serve_once("200 OK", r#"{"state":"on","raw":1}"#);
        let c1 = json!({ "method": "POST", "url": format!("http://{}/api/state", s1.0), "headers": "Authorization: Bearer sekret", "bodyType": "json", "body": "{\"e\":\"lamp\"}", "responseVar": "lamp", "jsonPath": "/state" });
        let (b, sink) = run_http(c1, None);
        assert!(
            sink.0 == vec![("lamp".into(), "on".into())]
                && b.get_custom_value("lamp").as_deref() == Some("on")
                && b.take_last_http_error().is_none()
        );
        let req = s1.request();
        let lo = req.to_ascii_lowercase();
        assert!(req.starts_with("POST /api/state HTTP/1.1") && req.contains("{\"e\":\"lamp\"}"));
        assert!(
            lo.contains("content-type: application/json")
                && lo.contains("authorization: bearer sekret")
        );

        let s2 = LocalServer::serve_once("201 Created", "ok");
        assert_eq!(
            run_http(
                json!({ "url": format!("http://{}/t", s2.0), "responseVar": "t" }),
                None
            )
            .1
             .0,
            vec![("t".into(), "201".into())]
        );
        let s3 = LocalServer::serve_once("200 OK", "<xml>");
        assert_eq!(run_http(json!({ "url": format!("http://{}/", s3.0), "responseVar": "o", "jsonPath": "/nope" }), None).1.0, vec![("o".into(), "200".into())]);
        let s4 = LocalServer::serve_once("500 Err", "");
        let (b4, k4) = run_http(
            json!({ "url": format!("http://{}/", s4.0), "responseVar": "c" }),
            None,
        );
        assert!(k4.0 == vec![("c".into(), "500".into())] && b4.take_last_http_error().is_none());

        let mut s5 = LocalServer::serve_once("204 No Content", "");
        let c5 = json!({ "url": format!("http://{}/relay/{{{{var:relay}}}}", s5.0), "headers": "X-Token: {{var:relay}}", "responseVar": "e" });
        let (_, k5) = run_http(c5, Some(("relay", "kitchen 1")));
        assert_eq!(k5.0, vec![("e".into(), "204".into())]);
        let r5 = s5.request();
        assert!(
            r5.starts_with("GET /relay/kitchen%201 HTTP/1.1")
                && r5.to_ascii_lowercase().contains("x-token: kitchen 1")
        );

        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dead = free.local_addr().unwrap();
        drop(free);
        let (be, ke) = run_http(json!({ "url": format!("http://{dead}/") }), None);
        assert!(
            ke.0.is_empty()
                && be
                    .take_last_http_error()
                    .unwrap()
                    .contains("HTTP request failed")
                && be.take_last_http_error().is_none()
        );
        assert!(run_http(json!({ "method": "GET" }), None)
            .0
            .take_last_http_error()
            .unwrap()
            .contains("URL"));

        let stalled = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let s_addr = stalled.local_addr().unwrap();
        let sh = std::thread::spawn(move || {
            let _ = stalled.accept();
            std::thread::sleep(Duration::from_secs(5));
        });
        let t0 = Instant::now();
        let (bt, kt) = run_http(
            json!({ "url": format!("http://{s_addr}/"), "timeout": 1 }),
            None,
        );
        assert!(
            kt.0.is_empty()
                && bt.take_last_http_error().is_some()
                && t0.elapsed() < Duration::from_secs(4)
        );
        let _ = sh.join();

        let mut sm = LocalServer::serve_once("200 OK", "");
        let bm = SqlBackend::new(
            pulpit_db::Db::open_or_create(std::path::Path::new(":memory:")).unwrap(),
        );
        let step = json!({ "type": "http-request", "command": json!({ "url": format!("http://{}/step", sm.0) }).to_string() });
        let row = pulpit_db::ButtonRow {
            kind: "multiaction".into(),
            command: Some(json!([step]).to_string()),
            mode: "button".into(),
            ..Default::default()
        };
        bm.exec(row, false, &mut VarSink::default());
        assert!(sm.request().starts_with("GET /step HTTP/1.1"));
    }

    #[test]
    fn pooled_agent_reuse_and_per_request_timeout() {
        let b = SqlBackend::new(
            pulpit_db::Db::open_or_create(std::path::Path::new(":memory:")).unwrap(),
        );
        let a1 = b.http_request_agent(false) as *const ureq::Agent;
        let a2 = b.http_request_agent(false) as *const ureq::Agent;
        let i1 = b.http_request_agent(true) as *const ureq::Agent;
        let i2 = b.http_request_agent(true) as *const ureq::Agent;
        assert_eq!(a1, a2);
        assert_eq!(i1, i2);
        assert_ne!(a1, i1);

        // Verify two sequential requests reuse the pooled TCP connection (keep-alive).
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let srv = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            for i in 1..=2 {
                let (mut raw, mut buf) = (Vec::new(), [0u8; 2048]);
                loop {
                    let n = s.read(&mut buf).unwrap();
                    if n == 0 {
                        return i - 1;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if raw.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let body = format!(r#"{{"n":{i}}}"#);
                let conn = if i == 2 { "close" } else { "keep-alive" };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: {conn}\r\n\r\n{body}",
                    body.len()
                );
                s.write_all(resp.as_bytes()).unwrap();
            }
            2
        });
        let mut sink = VarSink::default();
        for _ in 0..2 {
            let row = pulpit_db::ButtonRow {
                kind: "http-request".into(),
                command: Some(
                    json!({ "url": format!("http://{addr}/ka"), "responseVar": "n", "jsonPath": "/n" })
                        .to_string(),
                ),
                mode: "button".into(),
                ..Default::default()
            };
            b.exec(row, false, &mut sink);
        }
        assert_eq!(srv.join().unwrap(), 2);
        assert_eq!(
            sink.0,
            vec![("n".into(), "1".into()), ("n".into(), "2".into())]
        );

        // Verify per-request timeout overrides the pooled agent's default 10s timeout.
        let stalled = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let s_addr = stalled.local_addr().unwrap();
        let sh = std::thread::spawn(move || {
            let _ = stalled.accept();
            std::thread::sleep(Duration::from_secs(4));
        });
        let t0 = Instant::now();
        let row = pulpit_db::ButtonRow {
            kind: "http-request".into(),
            command: Some(
                json!({ "url": format!("http://{s_addr}/slow"), "timeout": 1 }).to_string(),
            ),
            mode: "button".into(),
            ..Default::default()
        };
        b.exec(row, false, &mut VarSink::default());
        assert!(b.take_last_http_error().is_some());
        assert!(t0.elapsed() < Duration::from_secs(3));
        let _ = sh.join();
    }
}
