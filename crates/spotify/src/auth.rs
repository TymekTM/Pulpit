//! PKCE (RFC 7636) OAuth login, token refresh, and loopback callback listener.

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use rand::Rng;
use sha2::Digest as _;

use crate::http::{HttpRequest, Method, Transport};
use crate::{jstr, Result, SpotifyConfig, SpotifyError};

pub const REDIRECT_URI: &str = "http://127.0.0.1:8502/spotify/callback";
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const SCOPES: &str = "user-read-playback-state user-read-currently-playing user-modify-playback-state user-library-read user-library-modify playlist-read-private playlist-read-collaborative";
const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~";
const TOKEN_URL: &str = "https://accounts.spotify.com/api/token";
const ME_URL: &str = "https://api.spotify.com/v1/me";

#[derive(Clone)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_in: u64,
}

fn rand_str(len: usize) -> String {
    let mut rng = rand::thread_rng();
    (0..len)
        .map(|_| ALPHABET[rng.gen_range(0..ALPHABET.len())] as char)
        .collect()
}

pub fn s256_challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(sha2::Sha256::digest(verifier.as_bytes()))
}

pub fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{k}={}", urlencode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

pub fn authorize_url(client_id: &str, challenge: &str, state: &str) -> String {
    let q = form(&[
        ("client_id", client_id),
        ("response_type", "code"),
        ("redirect_uri", REDIRECT_URI),
        ("code_challenge_method", "S256"),
        ("code_challenge", challenge),
        ("scope", SCOPES),
        ("state", state),
    ]);
    format!("https://accounts.spotify.com/authorize?{q}")
}

fn token_request(transport: &dyn Transport, body: &str) -> Result<Tokens> {
    let req = HttpRequest {
        method: Method::Post,
        url: TOKEN_URL.into(),
        headers: vec![(
            "content-type".into(),
            "application/x-www-form-urlencoded".into(),
        )],
        body: Some(body.as_bytes().to_vec()),
    };
    let resp = transport
        .send(&req)
        .map_err(|_| SpotifyError::Network("token request"))?;
    let v = resp
        .json()
        .ok_or_else(|| SpotifyError::Login("token endpoint returned no JSON".into()))?;
    if resp.status == 400 {
        let e = jstr(&v, "error").unwrap_or("unknown");
        return Err(if e == "invalid_grant" {
            SpotifyError::NeedsLogin
        } else {
            SpotifyError::Login(format!("grant rejected: {e}"))
        });
    }
    if !(200..300).contains(&resp.status) {
        return Err(SpotifyError::Login(format!(
            "token endpoint HTTP {}",
            resp.status
        )));
    }
    Ok(Tokens {
        access_token: jstr(&v, "access_token")
            .ok_or_else(|| SpotifyError::Login("no access_token".into()))?
            .into(),
        expires_in: v.get("expires_in").and_then(|x| x.as_u64()).unwrap_or(3600),
        refresh_token: jstr(&v, "refresh_token").map(str::to_string),
    })
}

pub fn exchange_code(t: &dyn Transport, cid: &str, code: &str, ver: &str) -> Result<Tokens> {
    let b = form(&[
        ("client_id", cid),
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", REDIRECT_URI),
        ("code_verifier", ver),
    ]);
    token_request(t, &b)
}

pub fn refresh_tokens(t: &dyn Transport, cid: &str, rt: &str) -> Result<Tokens> {
    token_request(
        t,
        &form(&[
            ("client_id", cid),
            ("grant_type", "refresh_token"),
            ("refresh_token", rt),
        ]),
    )
}

pub fn fetch_me(t: &dyn Transport, token: &str) -> Result<(Option<String>, Option<String>)> {
    let req = HttpRequest {
        method: Method::Get,
        url: ME_URL.into(),
        headers: vec![("authorization".into(), format!("Bearer {token}"))],
        body: None,
    };
    let resp = t.send(&req).map_err(|_| SpotifyError::Network("/v1/me"))?;
    if resp.status == 401 {
        return Err(SpotifyError::NeedsLogin);
    }
    if !(200..300).contains(&resp.status) {
        return Err(SpotifyError::Api(format!("/v1/me HTTP {}", resp.status)));
    }
    let v = resp.json().unwrap_or_default();
    Ok((
        jstr(&v, "display_name").map(Into::into),
        jstr(&v, "product").map(Into::into),
    ))
}

fn decode_pct(val: &str) -> String {
    let (b, mut out, mut i) = (val.as_bytes(), Vec::with_capacity(val.len()), 0);
    while i < b.len() {
        let hex = (b[i] == b'%' && i + 2 < b.len())
            .then(|| {
                std::str::from_utf8(&b[i + 1..i + 3])
                    .ok()
                    .and_then(|s| u8::from_str_radix(s, 16).ok())
            })
            .flatten();
        if let Some(h) = hex {
            out.push(h);
            i += 3;
        } else {
            out.push(if b[i] == b'+' { b' ' } else { b[i] });
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query(q: &str) -> Vec<(String, String)> {
    q.split('&')
        .filter(|s| !s.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (decode_pct(k), decode_pct(v)),
            None => (decode_pct(p), String::new()),
        })
        .collect()
}

fn read_request(s: &mut TcpStream) -> Option<String> {
    let (mut buf, mut chunk) = (Vec::new(), [0u8; 1024]);
    loop {
        match s.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() > 8192 {
                    break;
                }
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => break,
            Err(_) => return None,
        }
    }
    (!buf.is_empty()).then(|| String::from_utf8_lossy(&buf).into_owned())
}

fn write_page(s: &mut TcpStream, msg: &str) {
    let body = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Pulpit \u{2014} Spotify</title></head>\
         <body style=\"background:#191414;color:#fff;font-family:system-ui,sans-serif;display:grid;place-items:center;height:100vh;margin:0\">\
         <div style=\"text-align:center\"><p style=\"font-size:42px;color:#1DB954\">\u{25CF}</p><p style=\"font-size:18px\">{msg}</p></div></body></html>"
    );
    let head = format!("HTTP/1.1 200 OK\r\ncontent-type: text/html; charset=utf-8\r\nconnection: close\r\ncontent-length: {}\r\n\r\n", body.len());
    let _ = s
        .write_all(head.as_bytes())
        .and_then(|_| s.write_all(body.as_bytes()))
        .and_then(|_| s.flush());
}

fn wait_callback(listener: TcpListener, expected: &str, timeout: Duration) -> Result<String> {
    let deadline = Instant::now() + timeout;
    listener
        .set_nonblocking(true)
        .map_err(|e| SpotifyError::Login(format!("listener: {e}")))?;
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(SpotifyError::Login("login timed out".into()));
        }
        let (mut s, _) = match listener.accept() {
            Ok(p) => p,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(100).min(deadline - now));
                continue;
            }
            Err(e) => return Err(SpotifyError::Login(format!("accept: {e}"))),
        };
        let _ = s.set_nonblocking(false);
        let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
        let Some(req) = read_request(&mut s) else {
            continue;
        };
        let mut parts = req.lines().next().unwrap_or("").split_whitespace();
        let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        let (path, q) = target.split_once('?').unwrap_or((target, ""));
        let params = if method == "GET" && path == "/spotify/callback" {
            parse_query(q)
        } else {
            vec![]
        };
        let get = |k: &str| {
            params
                .iter()
                .find(|(a, _)| a == k)
                .map(|(_, v)| v.as_str())
                .filter(|v| !v.is_empty())
        };
        if get("error").is_some() {
            write_page(&mut s, "Login was declined.");
            return Err(SpotifyError::Login("authorization was declined".into()));
        }
        if let Some(code) = get("code").filter(|_| get("state") == Some(expected)) {
            write_page(&mut s, "Login complete \u{2014} you can close this tab.");
            return Ok(code.into());
        }
        write_page(
            &mut s,
            "Unexpected callback \u{2014} waiting for the login redirect.",
        );
    }
}

pub fn login(client_id: &str, open_browser: impl FnOnce(&str)) -> Result<SpotifyConfig> {
    let (ver, state) = (rand_str(64), rand_str(24));
    let listener = TcpListener::bind(("127.0.0.1", 8502))
        .map_err(|e| SpotifyError::Login(format!("cannot listen on 127.0.0.1:8502 ({e})")))?;
    open_browser(&authorize_url(client_id, &s256_challenge(&ver), &state));
    let code = wait_callback(listener, &state, CALLBACK_TIMEOUT)?;
    let t = crate::http::UreqTransport::new();
    let tok = exchange_code(&t, client_id, &code, &ver)?;
    let (user, product) = fetch_me(&t, &tok.access_token)?;
    Ok(SpotifyConfig {
        client_id: client_id.into(),
        access_token: tok.access_token,
        refresh_token: tok.refresh_token,
        expires_at: Some(now_unix() + tok.expires_in as i64),
        user,
        product,
    })
}

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::FakeTransport;
    use serde_json::json;

    fn send_get(addr: std::net::SocketAddr, q: &str) -> String {
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(format!("GET /spotify/callback?{q} HTTP/1.1\r\n\r\n").as_bytes())
            .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn pkce_tokens_query_and_callbacks() {
        assert_eq!(
            s256_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert!(rand_str(64).bytes().all(|b| ALPHABET.contains(&b)));
        let url = authorize_url("client id+", "ch", "st");
        assert!(url.contains("client_id=client%20id%2B") && url.contains(&urlencode(REDIRECT_URI)));

        let f = FakeTransport::new();
        f.push_json(200, json!({"access_token":"NEW","expires_in":3600}))
            .push_json(400, json!({"error":"invalid_grant"}))
            .push_json(
                200,
                json!({"access_token":"NEW","expires_in":3600,"refresh_token":"ROT"}),
            )
            .push_json(200, json!({"display_name":"Tymek","product":"premium"}));
        let t1 = exchange_code(&f, "cid", "the-code", "the-ver").unwrap();
        assert_eq!(
            (t1.access_token.as_str(), t1.refresh_token, t1.expires_in),
            ("NEW", None, 3600)
        );
        let body = String::from_utf8(f.requests()[0].body.clone().unwrap()).unwrap();
        assert!(
            body.contains("grant_type=authorization_code")
                && body.contains("code_verifier=the-ver")
        );
        assert!(matches!(
            refresh_tokens(&f, "cid", "stale"),
            Err(SpotifyError::NeedsLogin)
        ));
        assert_eq!(
            refresh_tokens(&f, "cid", "old")
                .unwrap()
                .refresh_token
                .as_deref(),
            Some("ROT")
        );
        assert_eq!(
            fetch_me(&f, "tok").unwrap(),
            (Some("Tymek".into()), Some("premium".into()))
        );
        assert_eq!(
            parse_query("a=1&b=x%20y&c="),
            [
                ("a".into(), "1".into()),
                ("b".into(), "x y".into()),
                ("c".into(), "".into())
            ]
        );

        let cb = |qs: &[(&str, &str)]| {
            let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let addr = l.local_addr().unwrap();
            let w = std::thread::spawn(move || wait_callback(l, "exp", Duration::from_secs(10)));
            for &(q, expect) in qs {
                assert!(send_get(addr, q).contains(expect));
            }
            w.join().unwrap()
        };
        assert_eq!(
            cb(&[
                ("code=X&state=bad", "Unexpected"),
                ("code=AQCreal&state=exp", "close this tab")
            ])
            .unwrap(),
            "AQCreal"
        );
        assert!(matches!(
            cb(&[("error=denied&state=exp", "declined")]),
            Err(SpotifyError::Login(_))
        ));
    }
}
