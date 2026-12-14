//! Native Discord local-RPC integration over `\\?\pipe\discord-ipc-N`.

use std::io::{self, ErrorKind};
use std::path::Path;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

#[derive(Debug, thiserror::Error)]
pub enum DiscordError {
    #[error("Discord is not running (no discord-ipc pipe found)")]
    NotRunning,
    #[error("Discord rejected the saved access token - re-authorization needed")]
    AuthRejected,
    #[error("authorization popup was declined or timed out")]
    AuthCancelled,
    #[error("network unreachable for {0}")]
    Network(&'static str),
    #[error("Discord RPC call failed: {0}")]
    Call(&'static str),
    #[error("Discord rejected the call: {0}")]
    Rpc(&'static str),
    #[error("bad payload for {0}: {1}")]
    BadPayload(&'static str, String),
}

pub type Result<T> = std::result::Result<T, DiscordError>;

#[derive(Clone, Default)]
pub struct DiscordConfig {
    pub client_id: String,
    pub client_secret: String,
    pub access_token: String,
    pub refresh_token: Option<String>,
}

impl std::fmt::Debug for DiscordConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let rt = self.refresh_token.as_ref().map(|_| "<redacted>");
        write!(
            f,
            "DiscordConfig {{ client_id: {:?}, client_secret: \"<redacted>\", access_token: \"<redacted>\", refresh_token: {rt:?} }}",
            self.client_id
        )
    }
}

pub const SCOPES: &[&str] = &[
    "identify",
    "rpc",
    "rpc.notifications.read",
    "rpc.voice.read",
    "rpc.voice.write",
    "rpc.activities.write",
];

const REDIRECT_URI: &str = "https://discord.com";
const HTTP_CALL_TIMEOUT: Duration = Duration::from_secs(30);
const HTTP_PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_FRAME_LEN: usize = 1 << 20;

fn jstr<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k)?.as_str()
}
fn jpstr<'a>(v: &'a Value, p: &str) -> Option<&'a str> {
    v.pointer(p)?.as_str()
}
fn non_empty(s: Option<&str>) -> Option<String> {
    s.filter(|x| !x.is_empty()).map(str::to_string)
}

impl DiscordConfig {
    pub fn from_settings(settings: &Value) -> Option<DiscordConfig> {
        let pkg = settings.get("discord-deckboard")?;
        let f = |k| non_empty(pkg.get(k)?.get("value")?.as_str());
        Some(DiscordConfig {
            client_id: f("discordClientId")?,
            client_secret: f("discordClientSecret").unwrap_or_default(),
            access_token: f("discordAccessToken").unwrap_or_default(),
            refresh_token: f("discordRefreshToken"),
        })
    }
}

pub struct AuthTokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
}

impl std::fmt::Debug for AuthTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let rt = self.refresh_token.as_ref().map(|_| "<redacted>");
        write!(
            f,
            "AuthTokens {{ access_token: \"<redacted>\", refresh_token: {rt:?} }}"
        )
    }
}

fn http_agent(timeout: Duration) -> ureq::Agent {
    pulpit_db::http_agent(timeout, false)
}

fn find_endpoint() -> Result<String> {
    let agent = http_agent(HTTP_PROBE_TIMEOUT);
    for port in 6463..6473 {
        let url = format!("http://127.0.0.1:{port}");
        if agent
            .get(&url)
            .call()
            .is_ok_and(|r| r.status().as_u16() == 404)
        {
            return Ok(url);
        }
    }
    Err(DiscordError::NotRunning)
}

fn form(pairs: &[(&str, &str)]) -> String {
    let enc = |v: &str| {
        let mut s = String::new();
        for b in v.bytes() {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                s.push(b as char);
            } else {
                s.push_str(&format!("%{b:02X}"));
            }
        }
        s
    };
    pairs
        .iter()
        .map(|(k, v)| format!("{k}={}", enc(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn post_form(url: &str, body: &str) -> Result<Value> {
    let resp = http_agent(HTTP_CALL_TIMEOUT)
        .post(url)
        .content_type("application/x-www-form-urlencoded")
        .header("Authorization", "Bearer null")
        .send(body.as_bytes())
        .map_err(|_| DiscordError::Network("oauth request"))?;
    let text = resp
        .into_body()
        .read_to_string()
        .map_err(|_| DiscordError::Network("oauth body"))?;
    let v: Value = serde_json::from_str(&text).map_err(|_| DiscordError::Call("oauth json"))?;
    if v.get("access_token").is_none() {
        return Err(DiscordError::Call("oauth error response"));
    }
    Ok(v)
}

fn parse_tokens(v: &Value, fallback: Option<&String>, err: DiscordError) -> Result<AuthTokens> {
    Ok(AuthTokens {
        access_token: jstr(v, "access_token").ok_or(err)?.into(),
        refresh_token: jstr(v, "refresh_token")
            .map(str::to_string)
            .or_else(|| fallback.cloned()),
    })
}

pub fn authorize(config: &DiscordConfig, deadline: Instant) -> Result<AuthTokens> {
    if config.client_id.is_empty() || config.client_secret.is_empty() {
        return Err(DiscordError::BadPayload(
            "config",
            "client id / secret missing".into(),
        ));
    }
    let rpc_token = find_endpoint().ok().and_then(|ep| {
        let body = form(&[
            ("client_id", &config.client_id),
            ("client_secret", &config.client_secret),
        ]);
        post_form(&format!("{ep}/oauth2/token/rpc"), &body)
            .ok()
            .and_then(|v| jstr(&v, "rpc_token").map(str::to_string))
    });
    let code = win::request_auth_code(config, deadline, rpc_token.as_deref())?;
    let body = form(&[
        ("client_id", &config.client_id),
        ("client_secret", &config.client_secret),
        ("code", &code),
        ("grant_type", "authorization_code"),
        ("redirect_uri", REDIRECT_URI),
    ]);
    let tok = post_form("https://discord.com/api/oauth2/token", &body)?;
    parse_tokens(&tok, None, DiscordError::Call("missing access_token"))
}

pub fn refresh(config: &DiscordConfig) -> Result<AuthTokens> {
    let rt = config
        .refresh_token
        .as_deref()
        .ok_or(DiscordError::AuthRejected)?;
    let body = form(&[
        ("client_id", &config.client_id),
        ("client_secret", &config.client_secret),
        ("grant_type", "refresh_token"),
        ("refresh_token", rt),
        ("redirect_uri", REDIRECT_URI),
    ]);
    let tok = post_form("https://discord.com/api/oauth2/token", &body)?;
    parse_tokens(
        &tok,
        config.refresh_token.as_ref(),
        DiscordError::AuthRejected,
    )
}

fn edit_settings(
    path: &Path,
    create: bool,
    f: impl FnOnce(&mut serde_json::Map<String, Value>) -> io::Result<()>,
) -> io::Result<()> {
    let raw = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            if !create {
                return Ok(());
            }
            "{}".into()
        }
        Err(e) => return Err(e),
    };
    let mut settings: Value = serde_json::from_str(&raw)
        .map_err(|e| io::Error::new(ErrorKind::InvalidData, format!("invalid JSON: {e}")))?;
    let Some(obj) = settings.as_object_mut() else {
        if !create {
            return Ok(());
        }
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "settings.json is not an object",
        ));
    };
    f(obj)?;
    let out = serde_json::to_string_pretty(&settings).map_err(io::Error::other)?;
    pulpit_db::write_atomic(path, out.as_bytes())
}

fn set_pkg_field(pkg: &mut serde_json::Map<String, Value>, k: &str, v: &str, desc: &str, ty: &str) {
    let e = pkg
        .entry(k.to_string())
        .or_insert_with(|| json!({"descriptions": desc, "name": k, "type": ty, "value": ""}));
    if let Some(m) = e.as_object_mut() {
        m.insert("value".into(), json!(v));
    }
}

fn discord_pkg(
    obj: &mut serde_json::Map<String, Value>,
) -> io::Result<&mut serde_json::Map<String, Value>> {
    obj.entry("discord-deckboard")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "discord-deckboard not an object"))
}

pub fn save_tokens(path: &Path, tokens: &AuthTokens) -> io::Result<()> {
    edit_settings(path, true, |obj| {
        let pkg = discord_pkg(obj)?;
        let d = "Discord OAuth token (managed by pulpit-server)";
        set_pkg_field(pkg, "discordAccessToken", &tokens.access_token, d, "text");
        if let Some(r) = &tokens.refresh_token {
            set_pkg_field(pkg, "discordRefreshToken", r, d, "text");
        }
        Ok(())
    })
}

pub fn save_config(path: &Path, client_id: &str, client_secret: Option<&str>) -> io::Result<()> {
    edit_settings(path, true, |obj| {
        let pkg = discord_pkg(obj)?;
        set_pkg_field(
            pkg,
            "discordClientId",
            client_id.trim(),
            "Discord Application Client ID",
            "text",
        );
        if let Some(s) = client_secret {
            set_pkg_field(
                pkg,
                "discordClientSecret",
                s.trim(),
                "Discord Application Client Secret",
                "password",
            );
        }
        Ok(())
    })
}

pub fn clear_tokens(path: &Path) -> io::Result<()> {
    edit_settings(path, false, |obj| {
        if let Some(pkg) = obj
            .get_mut("discord-deckboard")
            .and_then(Value::as_object_mut)
        {
            for k in ["discordAccessToken", "discordRefreshToken"] {
                if let Some(f) = pkg.get_mut(k).and_then(Value::as_object_mut) {
                    f.insert("value".into(), json!(""));
                }
            }
        }
        Ok(())
    })
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DiscordStatus {
    NotConfigured,
    NotRunning,
    NeedsAuth,
    Connected { username: String },
    Error { message: String },
}

pub fn probe_status(config: &DiscordConfig) -> DiscordStatus {
    if config.client_id.trim().is_empty() {
        return DiscordStatus::NotConfigured;
    }
    if config.access_token.trim().is_empty() {
        return DiscordStatus::NeedsAuth;
    }
    win::probe_connection(config)
}

pub fn is_discord_action(kind: &str) -> bool {
    matches!(
        kind,
        "toggle-microphone"
            | "toggle-headphone"
            | "microphone"
            | "headphone"
            | "disconnect-voice"
            | "connect-voice"
            | "change-input"
            | "user-volume"
            | "user-mute"
    )
}

pub fn input_declarations() -> Vec<(
    &'static str,
    &'static str,
    &'static str,
    Option<&'static str>,
)> {
    [
        ("toggle-microphone", "microphone", Some("custom-value")),
        ("toggle-headphone", "headphones", Some("custom-value")),
        ("microphone", "microphone", None),
        ("headphone", "headphones", None),
        ("disconnect-voice", "phone-slash", None),
        ("connect-voice", "phone", None),
        ("change-input", "wave-square", None),
        ("user-volume", "volume-up", Some("slider")),
        ("user-mute", "microphone-slash", Some("custom-value")),
    ]
    .into_iter()
    .map(|(v, i, m)| (v, i, "#5865F2", m))
    .collect()
}

// --------------------------------------------------- voice members + curve

#[derive(Debug, Clone, PartialEq)]
pub struct MemberVoice {
    pub user_id: String,
    pub name: String,
    pub is_bot: bool,
    pub amplitude: f64,
    pub muted: bool,
    pub present: bool,
    pub sent: Option<f64>,
}

impl MemberVoice {
    #[cfg_attr(not(windows), allow(dead_code))]
    fn parse(d: &Value) -> Option<MemberVoice> {
        let u = d.get("user")?;
        let user_id = jstr(u, "id")?.to_string();
        let name = [jstr(d, "nick"), jstr(d, "global_name"), jstr(u, "username")]
            .into_iter()
            .flatten()
            .find(|s| !s.is_empty())
            .unwrap_or(&user_id)
            .to_string();
        Some(MemberVoice {
            user_id,
            name,
            is_bot: u.get("bot").and_then(Value::as_bool).unwrap_or(false),
            amplitude: d.get("volume").and_then(Value::as_f64).unwrap_or(100.0),
            muted: d.get("mute").and_then(Value::as_bool).unwrap_or(false),
            present: true,
            sent: None,
        })
    }

    pub fn perceptual_percent(&self) -> u32 {
        amplitude_to_perceptual(self.amplitude)
            .round()
            .clamp(0.0, 200.0) as u32
    }

    pub fn slider_fraction(&self) -> f64 {
        amplitude_to_perceptual(self.amplitude) / 200.0
    }
}

pub fn perceptual_to_amplitude(percent: f64) -> f64 {
    let p = percent.clamp(0.0, 200.0);
    if p <= 0.0 {
        return 0.0;
    }
    let db = if p > 100.0 {
        (p - 100.0) / 100.0 * 6.0
    } else {
        (p / 100.0 - 1.0) * 50.0
    };
    (100.0 * 10f64.powf(db / 20.0)).round().clamp(1.0, 200.0)
}

pub fn amplitude_to_perceptual(amplitude: f64) -> f64 {
    if amplitude <= 0.0 {
        return 0.0;
    }
    let db = 20.0 * (amplitude / 100.0).log10();
    (100.0 * (1.0 + db / if db > 0.0 { 6.0 } else { 50.0 })).clamp(0.0, 200.0)
}

pub fn slider_to_amplitude(value: f64) -> u32 {
    perceptual_to_amplitude(value.clamp(0.0, 1.0) * 200.0) as u32
}

pub fn member_state_keys(m: &MemberVoice) -> Vec<(String, Value)> {
    let label = if m.present {
        format!("{} · {}%", m.name, m.perceptual_percent())
    } else {
        format!("{} · offline", m.name)
    };
    let vol = if m.present {
        m.sent.unwrap_or_else(|| m.slider_fraction())
    } else {
        0.0
    };
    vec![
        (format!("user-volume_{}", m.user_id), json!(vol)),
        (format!("user-volume-label_{}", m.user_id), json!(label)),
        (
            format!("user-mute_{}", m.user_id),
            json!(label_flag(m.muted)),
        ),
    ]
}

// ------------------------------------------------------------------ frames

#[cfg_attr(not(windows), allow(dead_code))]
const OP_FRAME: u32 = 1;
const OP_PING: u32 = 3;

pub fn encode_frame(op: u32, payload: &str) -> Vec<u8> {
    let mut buf = Vec::with_capacity(8 + payload.len());
    buf.extend_from_slice(&(op as i32).to_le_bytes());
    buf.extend_from_slice(&(payload.len() as i32).to_le_bytes());
    buf.extend_from_slice(payload.as_bytes());
    buf
}

fn frame_len(buf: &[u8]) -> usize {
    buf.get(4..8)
        .and_then(|s| s.try_into().ok())
        .map_or(0, |b| i32::from_le_bytes(b).max(0) as usize)
}

pub fn decode_frame(buf: &[u8]) -> Option<(u32, &[u8])> {
    if buf.len() < 8 {
        return None;
    }
    let op = u32::from_le_bytes(buf[0..4].try_into().ok()?);
    let len = frame_len(buf);
    (len <= MAX_FRAME_LEN && buf.len() >= 8 + len).then(|| (op, &buf[8..8 + len]))
}

#[cfg_attr(not(windows), allow(dead_code))]
fn extract_frames(buf: &mut Vec<u8>) -> Vec<(u32, Value)> {
    let mut out = Vec::new();
    while buf.len() >= 8 {
        if frame_len(buf) > MAX_FRAME_LEN {
            buf.clear();
            break;
        }
        let Some((op, p)) = decode_frame(buf) else {
            break;
        };
        let p = p.to_vec();
        buf.drain(..8 + p.len());
        if let Ok(v) = serde_json::from_slice(&p) {
            out.push((op, v));
        }
    }
    out
}

#[derive(Debug, PartialEq)]
#[cfg_attr(not(windows), allow(dead_code))]
enum Incoming {
    Reply,
    VoiceSettings(Value),
    VoiceState(&'static str, Value),
    ChannelSelect(Value),
    Ping(Value),
    Other,
}

#[cfg_attr(not(windows), allow(dead_code))]
fn classify(op: u32, f: &Value, nonce: Option<&str>) -> Incoming {
    if op == OP_PING {
        return Incoming::Ping(f.clone());
    }
    if nonce.is_some() && jstr(f, "nonce") == nonce {
        return Incoming::Reply;
    }
    if jstr(f, "cmd") == Some("DISPATCH") {
        let d = || f["data"].clone();
        return match jstr(f, "evt") {
            Some("VOICE_SETTINGS_UPDATE") => Incoming::VoiceSettings(d()),
            Some("VOICE_STATE_CREATE") => Incoming::VoiceState("VOICE_STATE_CREATE", d()),
            Some("VOICE_STATE_UPDATE") => Incoming::VoiceState("VOICE_STATE_UPDATE", d()),
            Some("VOICE_STATE_DELETE") => Incoming::VoiceState("VOICE_STATE_DELETE", d()),
            Some("VOICE_CHANNEL_SELECT") => Incoming::ChannelSelect(d()),
            _ => Incoming::Other,
        };
    }
    Incoming::Other
}

#[cfg_attr(not(windows), allow(dead_code))]
fn require_ok(f: &Value) -> Result<()> {
    if jstr(f, "evt") == Some("ERROR") {
        Err(DiscordError::Rpc("rpc error"))
    } else {
        Ok(())
    }
}

// ------------------------------------------------------------- action plan

fn label_flag(active: bool) -> &'static str {
    if active {
        "OFF"
    } else {
        "ON"
    }
}

#[derive(Debug, PartialEq)]
pub enum Plan {
    SetMic(bool),
    SetDeaf(bool),
    FlipMic,
    FlipDeaf,
    ConnectChannel(String),
    Disconnect,
    SetInputMode(String),
    SetUserVolume { user_id: String, value: f64 },
    FlipUserMute { user_id: String },
}

fn user_id_arg(args: &Value) -> Result<String> {
    let id = jstr(args, "user_id").unwrap_or_default().trim();
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Err(DiscordError::BadPayload(
            "user_id",
            "missing or malformed snowflake".into(),
        ));
    }
    Ok(id.into())
}

pub fn plan(action: &str, args: &Value) -> Result<Plan> {
    let arg = jstr(args, "action").unwrap_or("");
    let bad = |s: &str| DiscordError::BadPayload("action", s.into());
    match action {
        "toggle-microphone" => Ok(Plan::FlipMic),
        "toggle-headphone" => Ok(Plan::FlipDeaf),
        "microphone" => match arg {
            "enable_microphone" => Ok(Plan::SetMic(false)),
            "disable_microphone" => Ok(Plan::SetMic(true)),
            "toggle_microphone" => Ok(Plan::FlipMic),
            other => Err(bad(other)),
        },
        "headphone" => match arg {
            "enable_headphone" => Ok(Plan::SetDeaf(false)),
            "disable_headphone" => Ok(Plan::SetDeaf(true)),
            "toggle_headphone" => Ok(Plan::FlipDeaf),
            other => Err(bad(other)),
        },
        "connect-voice" => {
            Ok(non_empty(jstr(args, "channel_id")).map_or(Plan::Disconnect, Plan::ConnectChannel))
        }
        "disconnect-voice" => Ok(Plan::Disconnect),
        "change-input" => match arg {
            "toggle_input" => Ok(Plan::SetInputMode("toggle".into())),
            "push_to_talk" => Ok(Plan::SetInputMode("PUSH_TO_TALK".into())),
            "voice_activity" => Ok(Plan::SetInputMode("VOICE_ACTIVITY".into())),
            other => Err(bad(other)),
        },
        "user-volume" => {
            let v = args
                .get("value")
                .and_then(Value::as_f64)
                .ok_or_else(|| DiscordError::BadPayload("value", "slider value missing".into()))?;
            Ok(Plan::SetUserVolume {
                user_id: user_id_arg(args)?,
                value: v.clamp(0.0, 1.0),
            })
        }
        "user-mute" => Ok(Plan::FlipUserMute {
            user_id: user_id_arg(args)?,
        }),
        other => Err(bad(other)),
    }
}

pub struct FlipOutcome {
    pub label: &'static str,
    pub patch: Value,
}

pub fn apply_flip(cur: &Value, what: &Plan) -> Result<Option<FlipOutcome>> {
    let get = |k| {
        cur.get(k)
            .and_then(Value::as_bool)
            .ok_or(DiscordError::Call("GET_VOICE_SETTINGS"))
    };
    Ok(match what {
        Plan::SetMic(v) => Some(FlipOutcome {
            label: label_flag(*v),
            patch: json!({"mute": v}),
        }),
        Plan::SetDeaf(v) => Some(FlipOutcome {
            label: label_flag(*v),
            patch: json!({"deaf": v}),
        }),
        Plan::FlipMic => {
            let v = !get("mute")?;
            Some(FlipOutcome {
                label: label_flag(v),
                patch: json!({"mute": v}),
            })
        }
        Plan::FlipDeaf => {
            let v = !get("deaf")?;
            Some(FlipOutcome {
                label: label_flag(v),
                patch: json!({"deaf": v}),
            })
        }
        Plan::SetInputMode(m) => {
            let next = if m == "toggle" {
                if jpstr(cur, "/mode/type") == Some("PUSH_TO_TALK") {
                    "VOICE_ACTIVITY"
                } else {
                    "PUSH_TO_TALK"
                }
            } else {
                m.as_str()
            };
            Some(FlipOutcome {
                label: "",
                patch: json!({"mode": {"type": next}}),
            })
        }
        _ => None,
    })
}

// ------------------------------------------------------------ kept-alive client

#[derive(Debug)]
pub struct ExecOutcome {
    pub key: String,
    pub label: String,
}

#[cfg_attr(not(windows), allow(dead_code))]
enum Job {
    Exec {
        config: DiscordConfig,
        action: String,
        args: Value,
        deadline: Instant,
        reply: mpsc::SyncSender<Result<Option<ExecOutcome>>>,
    },
    Warm {
        config: DiscordConfig,
    },
    Close,
}

pub struct DiscordClient {
    jobs: Mutex<mpsc::Sender<Job>>,
    wake: Arc<win::WakeEvent>,
}

impl DiscordClient {
    pub fn spawn() -> Self {
        Self::spawn_push(None)
    }

    pub fn spawn_push(push: Option<tokio::sync::mpsc::UnboundedSender<Value>>) -> Self {
        let (tx, rx) = mpsc::channel();
        let wake = Arc::new(win::WakeEvent::new());
        win::spawn_actor(rx, wake.clone(), push);
        Self {
            jobs: Mutex::new(tx),
            wake,
        }
    }

    pub fn execute(
        &self,
        cfg: &DiscordConfig,
        action: &str,
        args: &Value,
        deadline: Instant,
    ) -> Result<Option<ExecOutcome>> {
        let (reply, rx) = mpsc::sync_channel(1);
        let job = Job::Exec {
            config: cfg.clone(),
            action: action.into(),
            args: args.clone(),
            deadline,
            reply,
        };
        self.jobs
            .lock()
            .unwrap()
            .send(job)
            .map_err(|_| DiscordError::Call("discord actor stopped"))?;
        self.wake.set();
        rx.recv()
            .map_err(|_| DiscordError::Call("discord actor stopped"))?
    }

    pub fn warm_up(&self, config: &DiscordConfig) {
        let _ = self.jobs.lock().unwrap().send(Job::Warm {
            config: config.clone(),
        });
        self.wake.set();
    }
}

impl Drop for DiscordClient {
    fn drop(&mut self) {
        let _ = self.jobs.lock().unwrap().send(Job::Close);
        self.wake.set();
    }
}

#[cfg(not(windows))]
mod win {
    use super::*;
    pub struct WakeEvent;
    impl WakeEvent {
        pub fn new() -> Self {
            Self
        }
        pub fn set(&self) {}
    }
    pub fn request_auth_code(_: &DiscordConfig, _: Instant, _: Option<&str>) -> Result<String> {
        Err(DiscordError::NotRunning)
    }
    pub fn probe_connection(_: &DiscordConfig) -> DiscordStatus {
        DiscordStatus::NotRunning
    }
    pub fn spawn_actor(
        _: mpsc::Receiver<Job>,
        _: Arc<WakeEvent>,
        _: Option<tokio::sync::mpsc::UnboundedSender<Value>>,
    ) {
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::collections::{BTreeMap, VecDeque};
    use std::ffi::c_void;

    const OP_HANDSHAKE: u32 = 0;
    const OP_PONG: u32 = 4;
    const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
    const IDLE_TICK: Duration = Duration::from_secs(10);
    const RECONNECT_EVERY: Duration = Duration::from_secs(15);
    const VOICE_EVTS: [&str; 3] = [
        "VOICE_STATE_CREATE",
        "VOICE_STATE_UPDATE",
        "VOICE_STATE_DELETE",
    ];
    const WAIT_WAKE: u32 = pipe::WAIT_OBJECT_0 + 1;

    pub mod pipe {
        use std::ffi::c_void;
        pub const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;
        pub const GENERIC_RW: u32 = 0xC000_0000;
        pub const OPEN_EXISTING: u32 = 3;
        pub const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
        pub const ERROR_IO_PENDING: u32 = 997;
        pub const WAIT_OBJECT_0: u32 = 0;
        pub const WAIT_TIMEOUT: u32 = 258;

        #[repr(C)]
        pub struct Overlapped {
            pub internal: usize,
            pub internal_high: usize,
            pub offset: u32,
            pub offset_high: u32,
            pub event: *mut c_void,
        }
        pub fn ov(event: *mut c_void) -> Overlapped {
            Overlapped {
                internal: 0,
                internal_high: 0,
                offset: 0,
                offset_high: 0,
                event,
            }
        }
        #[link(name = "kernel32")]
        extern "system" {
            pub fn CreateFileW(
                n: *const u16,
                a: u32,
                s: u32,
                sec: *mut c_void,
                d: u32,
                f: u32,
                t: *mut c_void,
            ) -> *mut c_void;
            pub fn ReadFile(
                h: *mut c_void,
                b: *mut u8,
                n: u32,
                r: *mut u32,
                o: *mut Overlapped,
            ) -> i32;
            pub fn WriteFile(
                h: *mut c_void,
                b: *const u8,
                n: u32,
                w: *mut u32,
                o: *mut Overlapped,
            ) -> i32;
            pub fn GetOverlappedResult(
                h: *mut c_void,
                o: *mut Overlapped,
                b: *mut u32,
                w: i32,
            ) -> i32;
            pub fn CancelIoEx(h: *mut c_void, o: *mut Overlapped) -> i32;
            pub fn CreateEventW(
                sec: *mut c_void,
                manual: i32,
                init: i32,
                name: *const u16,
            ) -> *mut c_void;
            pub fn CloseHandle(h: *mut c_void) -> i32;
            pub fn SetEvent(h: *mut c_void) -> i32;
            pub fn WaitForSingleObject(h: *mut c_void, ms: u32) -> u32;
            pub fn WaitForMultipleObjects(n: u32, h: *const *mut c_void, all: i32, ms: u32) -> u32;
            pub fn GetLastError() -> u32;
            #[cfg(test)]
            pub fn CreateNamedPipeW(
                n: *const u16,
                om: u32,
                pm: u32,
                i: u32,
                o: u32,
                ib: u32,
                t: u32,
                s: *mut c_void,
            ) -> *mut c_void;
            #[cfg(test)]
            pub fn ConnectNamedPipe(h: *mut c_void, o: *mut c_void) -> i32;
        }
    }

    pub struct WakeEvent(pub *mut c_void);
    unsafe impl Send for WakeEvent {}
    unsafe impl Sync for WakeEvent {}
    impl WakeEvent {
        pub fn new() -> Self {
            Self(unsafe { pipe::CreateEventW(std::ptr::null_mut(), 0, 0, std::ptr::null_mut()) })
        }
        pub fn set(&self) {
            if !self.0.is_null() {
                unsafe { pipe::SetEvent(self.0) };
            }
        }
    }
    impl Drop for WakeEvent {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { pipe::CloseHandle(self.0) };
            }
        }
    }

    struct EventGuard(*mut c_void);
    impl EventGuard {
        fn new() -> Result<Self> {
            let h = unsafe { pipe::CreateEventW(std::ptr::null_mut(), 0, 0, std::ptr::null_mut()) };
            if h.is_null() {
                Err(DiscordError::Call("CreateEventW"))
            } else {
                Ok(Self(h))
            }
        }
    }
    impl Drop for EventGuard {
        fn drop(&mut self) {
            unsafe { pipe::CloseHandle(self.0) };
        }
    }

    pub struct Pipe {
        pub handle: *mut c_void,
    }
    unsafe impl Send for Pipe {}
    impl Drop for Pipe {
        fn drop(&mut self) {
            unsafe { pipe::CloseHandle(self.handle) };
        }
    }

    impl Pipe {
        fn open() -> Result<Self> {
            for id in 0..10 {
                let p: Vec<u16> = format!("\\\\?\\pipe\\discord-ipc-{id}\0")
                    .encode_utf16()
                    .collect();
                let h = unsafe {
                    pipe::CreateFileW(
                        p.as_ptr(),
                        pipe::GENERIC_RW,
                        0,
                        std::ptr::null_mut(),
                        pipe::OPEN_EXISTING,
                        pipe::FILE_FLAG_OVERLAPPED,
                        std::ptr::null_mut(),
                    )
                };
                if h != pipe::INVALID_HANDLE_VALUE && !h.is_null() {
                    return Ok(Self { handle: h });
                }
            }
            Err(DiscordError::NotRunning)
        }

        fn cancel(&self, o: &mut pipe::Overlapped) -> u32 {
            let mut n = 0;
            unsafe {
                pipe::CancelIoEx(self.handle, o);
                pipe::GetOverlappedResult(self.handle, o, &mut n, 1);
            }
            n
        }

        fn write_all(&mut self, mut data: &[u8]) -> Result<()> {
            while !data.is_empty() {
                let ev = EventGuard::new()?;
                let mut o = pipe::ov(ev.0);
                let mut n = 0u32;
                let ok = unsafe {
                    pipe::WriteFile(
                        self.handle,
                        data.as_ptr(),
                        data.len().min(u32::MAX as usize) as u32,
                        std::ptr::null_mut(),
                        &mut o,
                    )
                };
                if ok == 0 {
                    if unsafe { pipe::GetLastError() } != pipe::ERROR_IO_PENDING {
                        return Err(DiscordError::Call("WriteFile"));
                    }
                    if unsafe { pipe::WaitForSingleObject(ev.0, WRITE_TIMEOUT.as_millis() as u32) }
                        != pipe::WAIT_OBJECT_0
                    {
                        self.cancel(&mut o);
                        return Err(DiscordError::Call("WriteFile timeout"));
                    }
                }
                if unsafe { pipe::GetOverlappedResult(self.handle, &mut o, &mut n, 1) } == 0
                    || n == 0
                {
                    return Err(DiscordError::Call("GetOverlappedResult(write)"));
                }
                data = &data[n as usize..];
            }
            Ok(())
        }

        fn read_some(
            &mut self,
            buf: &mut Vec<u8>,
            timeout: Duration,
            wake: *mut c_void,
        ) -> Result<(usize, bool)> {
            let ev = EventGuard::new()?;
            let mut o = pipe::ov(ev.0);
            let (mut chunk, mut n) = ([0u8; 4096], 0u32);
            if unsafe {
                pipe::ReadFile(
                    self.handle,
                    chunk.as_mut_ptr(),
                    4096,
                    std::ptr::null_mut(),
                    &mut o,
                )
            } == 0
            {
                if unsafe { pipe::GetLastError() } != pipe::ERROR_IO_PENDING {
                    return Err(DiscordError::Call("ReadFile"));
                }
                let ms = timeout.as_millis().min(u32::MAX as u128) as u32;
                let (wait, woke) = if wake.is_null() {
                    (unsafe { pipe::WaitForSingleObject(ev.0, ms) }, false)
                } else {
                    let hs = [ev.0, wake];
                    let w = unsafe { pipe::WaitForMultipleObjects(2, hs.as_ptr(), 0, ms) };
                    if w == WAIT_WAKE {
                        (pipe::WAIT_TIMEOUT, true)
                    } else {
                        (w, false)
                    }
                };
                if wait != pipe::WAIT_OBJECT_0 {
                    let got = self.cancel(&mut o) as usize;
                    if wait == pipe::WAIT_TIMEOUT || woke {
                        if got > 0 {
                            buf.extend_from_slice(&chunk[..got]);
                        }
                        return Ok((got, woke));
                    }
                    return Err(DiscordError::Call("WaitForSingleObject"));
                }
            }
            if unsafe { pipe::GetOverlappedResult(self.handle, &mut o, &mut n, 1) } == 0 || n == 0 {
                return Err(DiscordError::Call("GetOverlappedResult(read)"));
            }
            buf.extend_from_slice(&chunk[..n as usize]);
            Ok((n as usize, false))
        }
    }

    pub struct Conn {
        pipe: Pipe,
        nonce: u64,
        buf: Vec<u8>,
        inbox: VecDeque<(u32, Value)>,
        cache: Option<Value>,
        pub username: Option<String>,
        pub self_user_id: Option<String>,
        channel_id: Option<String>,
        pub members: BTreeMap<String, MemberVoice>,
        push: Option<tokio::sync::mpsc::UnboundedSender<Value>>,
        resync: bool,
    }

    impl Conn {
        pub fn new(pipe: Pipe, push: Option<tokio::sync::mpsc::UnboundedSender<Value>>) -> Self {
            Self {
                pipe,
                nonce: 0,
                buf: vec![],
                inbox: VecDeque::new(),
                cache: None,
                username: None,
                self_user_id: None,
                channel_id: None,
                members: BTreeMap::new(),
                push,
                resync: false,
            }
        }

        fn handshake(
            client_id: &str,
            dl: Instant,
            push: Option<tokio::sync::mpsc::UnboundedSender<Value>>,
        ) -> Result<Self> {
            let mut c = Self::new(Pipe::open()?, push);
            c.pipe.write_all(&encode_frame(
                OP_HANDSHAKE,
                &json!({"v": 1, "client_id": client_id}).to_string(),
            ))?;
            let (op, f) = c
                .wait_frame(dl, Duration::from_secs(1), std::ptr::null_mut())?
                .ok_or(DiscordError::Call("timeout"))?;
            if op == OP_FRAME
                && jstr(&f, "cmd") == Some("DISPATCH")
                && jstr(&f, "evt") == Some("READY")
            {
                Ok(c)
            } else {
                Err(DiscordError::Call("expected READY dispatch"))
            }
        }

        pub fn connect(
            cfg: &DiscordConfig,
            dl: Instant,
            push: Option<tokio::sync::mpsc::UnboundedSender<Value>>,
        ) -> Result<Self> {
            if cfg.client_id.is_empty() || cfg.client_secret.is_empty() {
                return Err(DiscordError::BadPayload(
                    "config",
                    "client id / secret missing".into(),
                ));
            }
            if cfg.access_token.is_empty() {
                return Err(DiscordError::AuthRejected);
            }
            let mut c = Self::handshake(&cfg.client_id, dl, push)?;
            let auth = c.request(
                dl,
                "AUTHENTICATE",
                json!({"access_token": cfg.access_token}),
            )?;
            if jstr(&auth, "evt") == Some("ERROR") {
                return Err(DiscordError::AuthRejected);
            }
            c.username = non_empty(jpstr(&auth, "/data/user/global_name"))
                .or_else(|| jpstr(&auth, "/data/user/username").map(str::to_string));
            c.self_user_id = jpstr(&auth, "/data/user/id").map(str::to_string);
            let vs = c.request(dl, "GET_VOICE_SETTINGS", json!({}))?;
            require_ok(&vs)?;
            c.cache = vs.get("data").filter(|v| v.is_object()).cloned();
            if c.subscribe(dl, true, "VOICE_CHANNEL_SELECT", json!({}))
                .is_ok()
                && c.attach_selected(dl).is_err()
            {
                c.channel_id = None;
                c.members.clear();
            }
            Ok(c)
        }

        fn next_nonce(&mut self) -> String {
            self.nonce += 1;
            format!("dk-{}", self.nonce)
        }

        fn send_wait(&mut self, dl: Instant, frame: Value, nonce: &str) -> Result<Value> {
            self.pipe
                .write_all(&encode_frame(OP_FRAME, &frame.to_string()))?;
            loop {
                let (op, f) = self
                    .wait_frame(dl, Duration::from_secs(1), std::ptr::null_mut())?
                    .ok_or(DiscordError::Call("timeout"))?;
                if let Some(r) = self.absorb(op, f, Some(nonce))? {
                    return Ok(r);
                }
            }
        }

        fn subscribe(&mut self, dl: Instant, on: bool, evt: &str, args: Value) -> Result<()> {
            let n = self.next_nonce();
            let cmd = if on { "SUBSCRIBE" } else { "UNSUBSCRIBE" };
            require_ok(&self.send_wait(
                dl,
                json!({"cmd": cmd, "evt": evt, "args": args, "nonce": n}),
                &n,
            )?)
        }

        fn request(&mut self, dl: Instant, cmd: &str, args: Value) -> Result<Value> {
            let n = self.next_nonce();
            self.send_wait(dl, json!({"cmd": cmd, "args": args, "nonce": n}), &n)
        }

        fn attach_selected(&mut self, dl: Instant) -> Result<()> {
            let r = self.request(dl, "GET_SELECTED_VOICE_CHANNEL", json!({}))?;
            require_ok(&r)?;
            let data = r.get("data").filter(|v| v.is_object());
            let ch = data.and_then(|d| jstr(d, "id")).map(str::to_string);
            if self.channel_id == ch {
                return Ok(());
            }
            if let Some(old) = self.channel_id.take() {
                for evt in VOICE_EVTS {
                    let _ = self.subscribe(dl, false, evt, json!({"channel_id": old}));
                }
                for m in self.members.values_mut() {
                    m.present = false;
                }
                self.push_members();
                self.members.clear();
            }
            if let Some(c) = ch.clone() {
                for st in data
                    .and_then(|d| d.get("voice_states"))
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if let Some(m) = MemberVoice::parse(st)
                        .filter(|m| Some(&m.user_id) != self.self_user_id.as_ref())
                    {
                        self.members.insert(m.user_id.clone(), m);
                    }
                }
                for evt in VOICE_EVTS {
                    self.subscribe(dl, true, evt, json!({"channel_id": c}))?;
                }
            }
            self.channel_id = ch;
            self.push_members();
            Ok(())
        }

        pub fn apply_voice_state(&mut self, evt: &str, data: &Value) {
            let Some(uid) = jpstr(data, "/user/id").map(str::to_string) else {
                return;
            };
            if Some(&uid) == self.self_user_id.as_ref() {
                return;
            }
            if evt == "VOICE_STATE_DELETE" {
                if let Some(m) = self.members.get_mut(&uid) {
                    m.present = false;
                    m.muted = false;
                }
            } else if let Some(m) = MemberVoice::parse(data) {
                self.members.insert(uid, m);
            }
            self.push_members();
        }

        fn push_members(&self) {
            let Some(push) = &self.push else { return };
            let map: serde_json::Map<String, Value> =
                self.members.values().flat_map(member_state_keys).collect();
            if !map.is_empty() {
                let _ = push.send(Value::Object(map));
            }
        }

        fn wait_frame(
            &mut self,
            dl: Instant,
            cap: Duration,
            wake: *mut c_void,
        ) -> Result<Option<(u32, Value)>> {
            loop {
                if let Some(f) = self.inbox.pop_front() {
                    return Ok(Some(f));
                }
                let now = Instant::now();
                if now >= dl {
                    return Ok(None);
                }
                let (n, woke) = self
                    .pipe
                    .read_some(&mut self.buf, cap.min(dl - now), wake)?;
                if n > 0 {
                    self.inbox.extend(extract_frames(&mut self.buf));
                }
                if woke {
                    return Ok(None);
                }
            }
        }

        fn absorb(&mut self, op: u32, frame: Value, nonce: Option<&str>) -> Result<Option<Value>> {
            match classify(op, &frame, nonce) {
                Incoming::Reply => return Ok(Some(frame)),
                Incoming::Ping(v) => self
                    .pipe
                    .write_all(&encode_frame(OP_PONG, &v.to_string()))?,
                Incoming::VoiceSettings(v) => self.cache = Some(v),
                Incoming::VoiceState(e, d) => self.apply_voice_state(e, &d),
                Incoming::ChannelSelect(_) => self.resync = true,
                Incoming::Other => {}
            }
            Ok(None)
        }

        fn serve(&mut self, tick: Duration, wake: *mut c_void) -> Result<()> {
            let dl = Instant::now() + tick;
            while let Some((op, f)) = self.wait_frame(dl, tick, wake)? {
                self.absorb(op, f, None)?;
                if std::mem::take(&mut self.resync) {
                    let _ = self.attach_selected(Instant::now() + Duration::from_secs(8));
                }
            }
            Ok(())
        }
    }

    pub fn request_auth_code(
        cfg: &DiscordConfig,
        dl: Instant,
        rpc: Option<&str>,
    ) -> Result<String> {
        let mut s = Conn::handshake(&cfg.client_id, dl, None)?;
        let mut args = json!({"scopes": SCOPES, "client_id": cfg.client_id, "prompt": "consent"});
        if let Some(t) = rpc {
            args["rpc_token"] = json!(t);
        }
        let r = s.request(dl, "AUTHORIZE", args)?;
        if jstr(&r, "evt") == Some("ERROR") {
            return Err(DiscordError::AuthCancelled);
        }
        jpstr(&r, "/data/code")
            .map(str::to_string)
            .ok_or(DiscordError::AuthCancelled)
    }

    pub fn probe_connection(cfg: &DiscordConfig) -> DiscordStatus {
        let dial = |c: &DiscordConfig| {
            Conn::connect(c, Instant::now() + Duration::from_millis(1500), None)
        };
        match dial(cfg) {
            Ok(c) => DiscordStatus::Connected {
                username: c.username.unwrap_or_else(|| "Discord".into()),
            },
            Err(DiscordError::NotRunning) => DiscordStatus::NotRunning,
            Err(DiscordError::AuthRejected) => match refresh(cfg) {
                Ok(t) => match dial(&DiscordConfig {
                    access_token: t.access_token,
                    refresh_token: t.refresh_token,
                    ..cfg.clone()
                }) {
                    Ok(c) => DiscordStatus::Connected {
                        username: c.username.unwrap_or_else(|| "Discord".into()),
                    },
                    Err(DiscordError::NotRunning) => DiscordStatus::NotRunning,
                    Err(_) => DiscordStatus::NeedsAuth,
                },
                Err(_) => DiscordStatus::NeedsAuth,
            },
            Err(e) => DiscordStatus::Error {
                message: e.to_string(),
            },
        }
    }

    pub fn spawn_actor(
        rx: mpsc::Receiver<Job>,
        wake: Arc<WakeEvent>,
        push: Option<tokio::sync::mpsc::UnboundedSender<Value>>,
    ) {
        std::thread::Builder::new()
            .name("discord-rpc".into())
            .spawn(move || actor_loop(rx, wake, None, push))
            .expect("spawn discord rpc actor");
    }

    pub fn actor_loop(
        rx: mpsc::Receiver<Job>,
        wake: Arc<WakeEvent>,
        mut conn: Option<Conn>,
        push: Option<tokio::sync::mpsc::UnboundedSender<Value>>,
    ) {
        let mut last_cfg: Option<DiscordConfig> = None;
        loop {
            if conn.is_none() {
                match rx.recv_timeout(RECONNECT_EVERY) {
                    Ok(j) => {
                        if !handle_job(&mut conn, &push, &mut last_cfg, j) {
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if let Some(cfg) = &last_cfg {
                            conn = Conn::connect(
                                cfg,
                                Instant::now() + Duration::from_secs(8),
                                push.clone(),
                            )
                            .ok();
                        }
                    }
                }
                continue;
            }
            if conn.as_mut().unwrap().serve(IDLE_TICK, wake.0).is_err() {
                conn = None;
                continue;
            }
            while let Ok(j) = rx.try_recv() {
                if !handle_job(&mut conn, &push, &mut last_cfg, j) {
                    return;
                }
                if conn.is_none() {
                    break;
                }
            }
        }
    }

    fn handle_job(
        conn: &mut Option<Conn>,
        push: &Option<tokio::sync::mpsc::UnboundedSender<Value>>,
        last: &mut Option<DiscordConfig>,
        job: Job,
    ) -> bool {
        match job {
            Job::Close => false,
            Job::Warm { config } => {
                *last = Some(config.clone());
                if conn.is_none() {
                    *conn = Conn::connect(
                        &config,
                        Instant::now() + Duration::from_secs(8),
                        push.clone(),
                    )
                    .ok();
                }
                if let Some(c) = conn.as_mut() {
                    if std::mem::take(&mut c.resync) {
                        let _ = c.attach_selected(Instant::now() + Duration::from_secs(8));
                    }
                }
                true
            }
            Job::Exec {
                config,
                action,
                args,
                deadline,
                reply,
            } => {
                *last = Some(config.clone());
                let res = plan(&action, &args).and_then(|what| {
                    if conn.is_none() {
                        *conn = Some(Conn::connect(&config, deadline, push.clone())?);
                    }
                    let out = run_connected(conn.as_mut().unwrap(), &what, deadline);
                    if matches!(&out, Err(DiscordError::Call(_) | DiscordError::Network(_))) {
                        *conn = None;
                    }
                    out
                });
                let _ = reply.send(res);
                true
            }
        }
    }

    fn run_connected(c: &mut Conn, what: &Plan, dl: Instant) -> Result<Option<ExecOutcome>> {
        match what {
            Plan::ConnectChannel(id) => {
                require_ok(&c.request(
                    dl,
                    "SELECT_VOICE_CHANNEL",
                    json!({"channel_id": id, "timeout": 30}),
                )?)?;
                Ok(None)
            }
            Plan::Disconnect => {
                require_ok(&c.request(
                    dl,
                    "SELECT_VOICE_CHANNEL",
                    json!({"channel_id": null, "timeout": 30}),
                )?)?;
                Ok(None)
            }
            Plan::SetUserVolume { user_id, value } => {
                let r = c.request(
                    dl,
                    "SET_USER_VOICE_SETTINGS",
                    json!({"user_id": user_id, "volume": slider_to_amplitude(*value)}),
                )?;
                require_ok(&r)?;
                if let Some(m) = c.members.get_mut(user_id) {
                    m.sent = Some(*value);
                }
                adopt_user_voice_settings(c, user_id, r.get("data"));
                c.push_members();
                Ok(None)
            }
            Plan::FlipUserMute { user_id } => {
                let muted = c
                    .members
                    .get(user_id)
                    .filter(|m| m.present)
                    .map(|m| m.muted)
                    .ok_or(DiscordError::Rpc("member not in the voice channel"))?;
                let r = c.request(
                    dl,
                    "SET_USER_VOICE_SETTINGS",
                    json!({"user_id": user_id, "mute": !muted}),
                )?;
                require_ok(&r)?;
                adopt_user_voice_settings(c, user_id, r.get("data"));
                c.push_members();
                Ok(Some(ExecOutcome {
                    key: format!("user-mute_{user_id}"),
                    label: label_flag(!muted).into(),
                }))
            }
            _ => {
                if c.cache.is_none() {
                    let r = c.request(dl, "GET_VOICE_SETTINGS", json!({}))?;
                    require_ok(&r)?;
                    c.cache = r.get("data").filter(|v| v.is_object()).cloned();
                }
                let cur = c
                    .cache
                    .as_ref()
                    .ok_or(DiscordError::Call("GET_VOICE_SETTINGS"))?;
                let Some(out) = apply_flip(cur, what)? else {
                    return Ok(None);
                };
                let r = c.request(dl, "SET_VOICE_SETTINGS", out.patch)?;
                require_ok(&r)?;
                if let Some(d) = r.get("data").filter(|v| v.is_object()) {
                    c.cache = Some(d.clone());
                }
                if out.label.is_empty() {
                    return Ok(None);
                }
                let key = if matches!(what, Plan::FlipMic | Plan::SetMic(_)) {
                    "toggle-microphone"
                } else {
                    "toggle-headphone"
                };
                Ok(Some(ExecOutcome {
                    key: key.into(),
                    label: out.label.into(),
                }))
            }
        }
    }

    pub fn adopt_user_voice_settings(c: &mut Conn, uid: &str, data: Option<&Value>) {
        let (Some(d), Some(m)) = (data, c.members.get_mut(uid)) else {
            return;
        };
        if let Some(v) = d.get("volume").and_then(Value::as_f64) {
            m.amplitude = v;
        }
        if let Some(b) = d.get("mute").and_then(Value::as_bool) {
            m.muted = b;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_json(p: &Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
    }

    #[test]
    fn settings_config_tokens_and_redaction() {
        assert_eq!(
            probe_status(&DiscordConfig::default()),
            DiscordStatus::NotConfigured
        );
        assert_eq!(
            probe_status(&DiscordConfig {
                client_id: "1".into(),
                ..Default::default()
            }),
            DiscordStatus::NeedsAuth
        );

        let s = json!({"discord-deckboard": {"discordClientId": {"value": "123"}, "discordAccessToken": {"value": "tok"}}});
        let cfg = DiscordConfig::from_settings(&s).unwrap();
        assert_eq!(
            (cfg.client_id.as_str(), cfg.access_token.as_str()),
            ("123", "tok")
        );
        assert!(DiscordConfig::from_settings(&json!({})).is_none());

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let tok = AuthTokens {
            access_token: "a".into(),
            refresh_token: Some("r".into()),
        };
        save_tokens(&path, &tok).unwrap();
        assert_eq!(
            read_json(&path)["discord-deckboard"]["discordRefreshToken"]["value"],
            "r"
        );
        for bad in [
            "[1,2,3]",
            r#"{"discord-deckboard": 5}"#,
            r#"{"discord-deckboard": {trunc"#,
        ] {
            std::fs::write(&path, bad).unwrap();
            assert_eq!(
                save_tokens(&path, &tok).unwrap_err().kind(),
                ErrorKind::InvalidData
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), bad);
        }
        assert!(!dir.path().join("settings.json.tmp").exists());

        std::fs::write(&path, r#"{"foreign":{"k":{"value":"keep"}},"discord-deckboard":{"discordAccessToken":{"value":"old"},"discordRefreshToken":{"value":"old-r"}}}"#).unwrap();
        save_config(&path, "id1", Some("sec1")).unwrap();
        let v = read_json(&path);
        assert_eq!(v["foreign"]["k"]["value"], "keep");
        assert_eq!(
            v["discord-deckboard"]["discordClientSecret"]["value"],
            "sec1"
        );
        save_config(&path, "id2", None).unwrap();
        assert_eq!(
            read_json(&path)["discord-deckboard"]["discordClientSecret"]["value"],
            "sec1"
        );
        clear_tokens(&path).unwrap();
        let v2 = read_json(&path);
        assert_eq!(v2["discord-deckboard"]["discordClientId"]["value"], "id2");
        assert_eq!(v2["discord-deckboard"]["discordAccessToken"]["value"], "");
        assert_eq!(v2["discord-deckboard"]["discordRefreshToken"]["value"], "");

        let sc = DiscordConfig {
            client_id: "123456".into(),
            client_secret: "sec-v".into(),
            access_token: "acc-v".into(),
            refresh_token: Some("ref-v".into()),
        };
        let dbg = format!("{sc:?}");
        assert!(
            dbg.contains("123456")
                && !dbg.contains("sec-v")
                && !dbg.contains("acc-v")
                && !dbg.contains("ref-v")
        );
        assert!(!format!("{tok:?}").contains("\"a\""));
    }

    #[test]
    fn transport_and_http_timeout() {
        assert!(matches!(
            post_form("http://127.0.0.1:9/oauth2/token", "a=b"),
            Err(DiscordError::Network(_))
        ));
        let cfg = DiscordConfig {
            client_id: "id".into(),
            client_secret: "s".into(),
            access_token: "t".into(),
            refresh_token: None,
        };
        assert!(matches!(refresh(&cfg), Err(DiscordError::AuthRejected)));
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            let _ = l.accept();
        });
        let t0 = Instant::now();
        assert!(http_agent(Duration::from_millis(300))
            .get(format!("http://{addr}/"))
            .call()
            .is_err());
        assert!(t0.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn frames_and_classification() {
        let a = encode_frame(OP_FRAME, r#"{"a":1}"#);
        assert_eq!(decode_frame(&a), Some((OP_FRAME, &br#"{"a":1}"#[..])));
        assert!(decode_frame(&a[..10]).is_none());

        let mut buf = [
            a.clone(),
            encode_frame(OP_PING, r#"{"b":"x"}"#),
            a[..5].to_vec(),
        ]
        .concat();
        let fs = extract_frames(&mut buf);
        assert_eq!(
            (fs.len(), fs[0].0, fs[1].0, buf.len()),
            (2, OP_FRAME, OP_PING, 5)
        );
        buf.extend_from_slice(&a[5..]);
        assert_eq!(extract_frames(&mut buf).len(), 1);
        assert!(buf.is_empty());

        let mut non_json = [
            encode_frame(OP_PING, "bad"),
            encode_frame(OP_FRAME, r#"{"a":2}"#),
        ]
        .concat();
        assert_eq!(extract_frames(&mut non_json)[0].1["a"], 2);

        let mut huge = encode_frame(OP_FRAME, "{}");
        huge[4..8].copy_from_slice(&i32::MAX.to_le_bytes());
        assert!(extract_frames(&mut huge).is_empty() && huge.is_empty());

        let rep = json!({"cmd":"SET_VOICE_SETTINGS","nonce":"dk-7","data":{"mute":false}});
        let err =
            json!({"cmd":"AUTHENTICATE","evt":"ERROR","nonce":"dk-2","data":{"message":"bad"}});
        assert_eq!(classify(OP_FRAME, &rep, Some("dk-7")), Incoming::Reply);
        assert_eq!(classify(OP_FRAME, &err, Some("dk-2")), Incoming::Reply);
        assert_eq!(classify(OP_FRAME, &rep, None), Incoming::Other);
        assert!(matches!(
            classify(OP_PING, &json!({"z":1}), None),
            Incoming::Ping(_)
        ));
        assert!(matches!(
            classify(
                OP_FRAME,
                &json!({"cmd":"DISPATCH","evt":"VOICE_SETTINGS_UPDATE","data":{"mute":true}}),
                None
            ),
            Incoming::VoiceSettings(_)
        ));
        assert!(matches!(
            classify(
                OP_FRAME,
                &json!({"cmd":"DISPATCH","evt":"VOICE_STATE_UPDATE","data":{"user":{"id":"7"}}}),
                None
            ),
            Incoming::VoiceState("VOICE_STATE_UPDATE", _)
        ));
        assert!(matches!(
            classify(
                OP_FRAME,
                &json!({"cmd":"DISPATCH","evt":"VOICE_STATE_DELETE","data":{"user":{"id":"7"}}}),
                None
            ),
            Incoming::VoiceState("VOICE_STATE_DELETE", _)
        ));
        assert!(matches!(
            classify(
                OP_FRAME,
                &json!({"cmd":"DISPATCH","evt":"VOICE_CHANNEL_SELECT","data":{"channel_id":"5"}}),
                None
            ),
            Incoming::ChannelSelect(_)
        ));
        assert_eq!(
            classify(OP_FRAME, &json!({"cmd":"DISPATCH","evt":"READY"}), None),
            Incoming::Other
        );
        assert!(require_ok(&rep).is_ok() && require_ok(&err).is_err());
    }

    #[test]
    fn plans_flips_members_and_perceptual_curve() {
        let cases = [
            (
                "microphone",
                json!({"action":"toggle_microphone"}),
                Plan::FlipMic,
            ),
            (
                "headphone",
                json!({"action":"toggle_headphone"}),
                Plan::FlipDeaf,
            ),
            ("disconnect-voice", json!({}), Plan::Disconnect),
            (
                "connect-voice",
                json!({"channel_id":"13483"}),
                Plan::ConnectChannel("13483".into()),
            ),
            (
                "user-volume",
                json!({"user_id":"411","value":0.25}),
                Plan::SetUserVolume {
                    user_id: "411".into(),
                    value: 0.25,
                },
            ),
            (
                "user-volume",
                json!({"user_id":"7","value":9.0}),
                Plan::SetUserVolume {
                    user_id: "7".into(),
                    value: 1.0,
                },
            ),
            (
                "user-mute",
                json!({"user_id":"7"}),
                Plan::FlipUserMute {
                    user_id: "7".into(),
                },
            ),
        ];
        for (a, args, w) in cases {
            assert!(is_discord_action(a) && plan(a, &args).unwrap() == w);
        }
        for (a, args) in [
            ("microphone", json!({"action":"x"})),
            ("user-volume", json!({"user_id":"7"})),
            ("user-mute", json!({"user_id":"abc"})),
        ] {
            assert!(plan(a, &args).is_err());
        }
        let muted = json!({"mute": true, "deaf": false});
        let f1 = apply_flip(&muted, &Plan::FlipMic).unwrap().unwrap();
        assert_eq!((f1.label, f1.patch), ("ON", json!({"mute": false})));
        let f2 = apply_flip(&muted, &Plan::FlipDeaf).unwrap().unwrap();
        assert_eq!((f2.label, f2.patch), ("OFF", json!({"deaf": true})));
        assert!(apply_flip(&muted, &Plan::Disconnect).unwrap().is_none());

        let m = MemberVoice::parse(&json!({"nick":"Jockie","mute":false,"volume":5.623,"user":{"id":"411","username":"j","bot":true}})).unwrap();
        assert_eq!(
            (m.user_id.as_str(), m.name.as_str(), m.is_bot),
            ("411", "Jockie", true)
        );
        assert!(MemberVoice::parse(&json!({"nick":"x"})).is_none());

        for (pct, amp) in [
            (0.0, 0.0),
            (25.0, 1.0),
            (50.0, 6.0),
            (75.0, 24.0),
            (100.0, 100.0),
            (150.0, 141.0),
            (200.0, 200.0),
        ] {
            assert!((perceptual_to_amplitude(pct) - amp).abs() <= 1.0);
            assert!(
                (amplitude_to_perceptual(amp) - pct).abs() <= if amp < 6.0 { 6.0 } else { 1.5 }
            );
        }
        assert_eq!(
            (
                slider_to_amplitude(0.5),
                slider_to_amplitude(-1.0),
                slider_to_amplitude(2.0),
                slider_to_amplitude(0.001)
            ),
            (100, 0, 200, 1)
        );
        for s in [0.3, 0.5, 0.7, 0.9, 1.0] {
            assert!(
                (amplitude_to_perceptual(slider_to_amplitude(s) as f64) / 200.0 - s).abs() < 0.01
            );
        }

        let live = MemberVoice {
            user_id: "411".into(),
            name: "Jockie".into(),
            is_bot: true,
            amplitude: 100.0,
            muted: false,
            present: true,
            sent: None,
        };
        let to_map = |mv: &MemberVoice| {
            member_state_keys(mv)
                .into_iter()
                .collect::<std::collections::HashMap<_, _>>()
        };
        let m1 = to_map(&live);
        assert_eq!(
            (
                &m1["user-volume_411"],
                &m1["user-volume-label_411"],
                &m1["user-mute_411"]
            ),
            (&json!(0.5), &json!("Jockie · 100%"), &json!("ON"))
        );
        assert_eq!(
            to_map(&MemberVoice {
                muted: true,
                ..live.clone()
            })["user-mute_411"],
            "OFF"
        );
        let m3 = to_map(&MemberVoice {
            present: false,
            ..live
        });
        assert_eq!(
            (&m3["user-volume_411"], &m3["user-volume-label_411"]),
            (&json!(0.0), &json!("Jockie · offline"))
        );
    }

    #[cfg(windows)]
    mod win_tests {
        use super::*;
        use std::ffi::c_void;
        use std::os::windows::ffi::OsStrExt;
        use win::{adopt_user_voice_settings, pipe, Conn, Pipe, WakeEvent};

        fn wide(s: &str) -> Vec<u16> {
            std::ffi::OsStr::new(s)
                .encode_wide()
                .chain(Some(0))
                .collect()
        }

        fn spawn_pipe(name: &str) -> Pipe {
            let w = wide(name);
            let srv = unsafe {
                pipe::CreateNamedPipeW(w.as_ptr(), 3, 0, 1, 4096, 4096, 0, std::ptr::null_mut())
            };
            struct SendH(*mut c_void);
            unsafe impl Send for SendH {}
            let h = SendH(srv);
            std::thread::spawn(move || {
                let h = h;
                unsafe { pipe::ConnectNamedPipe(h.0, std::ptr::null_mut()) };
                std::thread::sleep(Duration::from_secs(60));
            });
            let cli = unsafe {
                pipe::CreateFileW(
                    w.as_ptr(),
                    pipe::GENERIC_RW,
                    0,
                    std::ptr::null_mut(),
                    pipe::OPEN_EXISTING,
                    pipe::FILE_FLAG_OVERLAPPED,
                    std::ptr::null_mut(),
                )
            };
            Pipe { handle: cli }
        }

        #[test]
        fn windows_pipe_wake_voice_states_and_adopt() {
            let p1 = spawn_pipe(&format!(
                "\\\\.\\pipe\\pulpit-d1-{}-{}",
                std::process::id(),
                line!()
            ));
            let (tx, rx) = mpsc::channel();
            let wake = Arc::new(WakeEvent::new());
            let tw = wake.clone();
            std::thread::spawn(move || win::actor_loop(rx, tw, Some(Conn::new(p1, None)), None));
            let client = DiscordClient {
                jobs: Mutex::new(tx),
                wake,
            };
            let cfg = DiscordConfig {
                client_id: "id".into(),
                client_secret: "s".into(),
                access_token: "t".into(),
                refresh_token: None,
            };
            for _ in 0..2 {
                let t = Instant::now();
                assert!(matches!(
                    client.execute(
                        &cfg,
                        "bad",
                        &json!({}),
                        Instant::now() + Duration::from_secs(5)
                    ),
                    Err(DiscordError::BadPayload(_, _))
                ));
                assert!(t.elapsed() < Duration::from_secs(3));
            }
            let p2 = spawn_pipe(&format!(
                "\\\\.\\pipe\\pulpit-d2-{}-{}",
                std::process::id(),
                line!()
            ));
            let (ptx, mut prx) = tokio::sync::mpsc::unbounded_channel();
            let mut c = Conn::new(p2, Some(ptx));
            c.self_user_id = Some("1".into());
            c.apply_voice_state("VOICE_STATE_CREATE", &json!({"nick":"Jockie","volume":100.0,"mute":false,"user":{"id":"42","username":"j","bot":true}}));
            c.apply_voice_state(
                "VOICE_STATE_CREATE",
                &json!({"user":{"id":"1"},"nick":"me"}),
            );
            assert!(!c.members.contains_key("1") && c.members["42"].present);
            c.apply_voice_state("VOICE_STATE_UPDATE", &json!({"nick":"Jockie","volume":5.62,"mute":true,"user":{"id":"42","username":"j","bot":true}}));
            assert_eq!(prx.try_recv().unwrap()["user-mute_42"], "ON");
            assert_eq!(
                prx.try_recv().unwrap()["user-volume-label_42"],
                "Jockie · 50%"
            );
            c.members.get_mut("42").unwrap().sent = Some(0.25);
            adopt_user_voice_settings(
                &mut c,
                "42",
                Some(&json!({"user_id":"42","volume":6.0,"mute":false})),
            );
            assert_eq!(c.members["42"].amplitude, 6.0);
            c.apply_voice_state("VOICE_STATE_DELETE", &json!({"user":{"id":"42"}}));
            assert_eq!(
                prx.try_recv().unwrap()["user-volume-label_42"],
                "Jockie · offline"
            );
        }
    }
}
