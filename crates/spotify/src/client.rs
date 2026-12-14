//! Spotify tile action planning and API handle (token refresh, 429 pause, playback controls).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::auth::{self, now_unix};
use crate::http::{HttpRequest, HttpResponse, Method, Transport};
use crate::{jbool, jstr, pstr, pu64, Result, SpotifyConfig, SpotifyError};

const API: &str = "https://api.spotify.com/v1";
const EXPIRY_MARGIN: i64 = 60;
const MAX_PAUSE_SECS: u64 = 300;
const PAUSE_SLACK: Duration = Duration::from_millis(500);

const ACTIONS: [(&str, &str, Option<&str>); 10] = [
    ("spotify-playback", "play", None),
    ("spotify-shuffle", "random", Some("custom-value")),
    ("spotify-repeat", "repeat", Some("custom-value")),
    ("spotify-like", "heart", Some("custom-value")),
    ("spotify-add", "plus", None),
    ("spotify-tracks", "record-vinyl", None),
    ("spotify-device", "tv", None),
    ("spotify-volume", "volume-up", Some("slider")),
    ("spotify-seek", "clock", Some("slider")),
    ("spotify-now-playing", "music", Some("status")),
];

#[derive(Debug, PartialEq, Clone)]
pub enum Plan {
    PlayPause,
    Next,
    Previous,
    VolumeUp,
    VolumeDown,
    VolumeMute,
    Shuffle,
    Repeat,
    Like,
    AddToPlaylist(String),
    PlayUri(String),
    TransferDevice(String),
    SetVolume(f64),
    Seek(f64),
    Noop,
}

pub fn plan(kind: &str, command: &str, slider: Option<f64>) -> Result<Plan> {
    let sl = |f: fn(f64) -> Plan| {
        slider
            .map(|v| f(v.clamp(0.0, 1.0)))
            .ok_or_else(|| SpotifyError::BadPayload("slider", "missing".into()))
    };
    let field = |k: &str| -> Result<String> {
        let v: Value = serde_json::from_str(command)
            .map_err(|e| SpotifyError::BadPayload("command", e.to_string()))?;
        jstr(&v, k)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .ok_or_else(|| SpotifyError::BadPayload("command", format!("missing \"{k}\"")))
    };
    use Plan::*;
    match kind {
        "spotify-playback" => match command.trim().trim_matches('"') {
            "play" => Ok(PlayPause),
            "next" => Ok(Next),
            "prev" => Ok(Previous),
            "vol_up" => Ok(VolumeUp),
            "vol_down" => Ok(VolumeDown),
            "vol_mute" => Ok(VolumeMute),
            o => Err(SpotifyError::BadPayload(
                "spotify-playback",
                format!("unknown {o:?}"),
            )),
        },
        "spotify-shuffle" => Ok(Shuffle),
        "spotify-repeat" => Ok(Repeat),
        "spotify-like" => Ok(Like),
        "spotify-add" => Ok(AddToPlaylist(field("playlist")?)),
        "spotify-tracks" => Ok(PlayUri(field("uri")?)),
        "spotify-device" => Ok(TransferDevice(field("device")?)),
        "spotify-volume" => sl(SetVolume),
        "spotify-seek" => sl(Seek),
        "spotify-now-playing" => Ok(Noop),
        o => Err(SpotifyError::BadPayload(
            "kind",
            format!("not spotify: {o}"),
        )),
    }
}

pub fn is_spotify_action(kind: &str) -> bool {
    ACTIONS.iter().any(|(v, ..)| *v == kind)
}

pub fn input_declarations() -> Vec<(
    &'static str,
    &'static str,
    &'static str,
    Option<&'static str>,
)> {
    ACTIONS
        .into_iter()
        .map(|(v, i, m)| (v, i, "#1DB954", m))
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum LibraryEndpoint {
    New,
    Legacy,
}

#[derive(Clone, Default)]
pub(crate) struct Wake(Arc<(Mutex<bool>, Condvar)>);

impl Wake {
    pub(crate) fn signal(&self) {
        *self.0 .0.lock().unwrap() = true;
        self.0 .1.notify_all();
    }
    pub(crate) fn sleep_until(&self, deadline: Instant) -> bool {
        let mut g = self.0 .0.lock().unwrap();
        loop {
            if std::mem::take(&mut *g) {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            g = self
                .0
                 .1
                .wait_timeout(g, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

struct Inner {
    path: PathBuf,
    transport: Box<dyn Transport>,
    cfg: Mutex<SpotifyConfig>,
    paused_until: Mutex<Instant>,
    library: Mutex<Option<LibraryEndpoint>>,
    last_volume: Mutex<Option<u32>>,
    liked_dirty: AtomicBool,
    wake: Wake,
}

#[derive(Clone)]
pub struct Spotify {
    inner: Arc<Inner>,
}

impl Spotify {
    pub fn new(config: SpotifyConfig, path: PathBuf) -> Self {
        Self::with_transport(config, path, Box::new(crate::http::UreqTransport::new()))
    }

    pub fn with_transport(
        config: SpotifyConfig,
        path: PathBuf,
        transport: Box<dyn Transport>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                path,
                transport,
                cfg: Mutex::new(config),
                paused_until: Mutex::new(Instant::now()),
                library: Mutex::new(None),
                last_volume: Mutex::new(None),
                liked_dirty: AtomicBool::new(false),
                wake: Wake::default(),
            }),
        }
    }

    pub(crate) fn wake(&self) -> Wake {
        self.inner.wake.clone()
    }
    pub fn needs_login(&self) -> bool {
        !self.inner.cfg.lock().unwrap().has_login()
    }
    pub fn user(&self) -> Option<String> {
        self.inner.cfg.lock().unwrap().user.clone()
    }
    pub fn product(&self) -> Option<String> {
        self.inner.cfg.lock().unwrap().product.clone()
    }
    pub fn reload(&self) -> Result<()> {
        *self.inner.cfg.lock().unwrap() = SpotifyConfig::load(&self.inner.path)?;
        Ok(())
    }
    pub(crate) fn mark_liked_dirty(&self) {
        self.inner.liked_dirty.store(true, Ordering::Relaxed);
    }
    pub(crate) fn take_liked_dirty(&self) -> bool {
        self.inner.liked_dirty.swap(false, Ordering::Relaxed)
    }

    pub fn config(&self) -> SpotifyConfig {
        let mut c = self.inner.cfg.lock().unwrap().clone();
        if !c.has_login() {
            c.access_token.clear();
        }
        c
    }

    fn request(&self, method: Method, url: &str, body: Option<&Value>) -> Result<HttpResponse> {
        let rem = self
            .inner
            .paused_until
            .lock()
            .unwrap()
            .saturating_duration_since(Instant::now());
        if rem > Duration::ZERO {
            return Err(SpotifyError::RateLimited {
                retry_after_secs: rem.as_secs() as u32,
            });
        }
        let mut resp = self.send(method, url, body, &self.usable_token(false)?)?;
        if resp.status == 401 {
            resp = self.send(method, url, body, &self.usable_token(true)?)?;
        }
        if resp.status == 429 {
            return Err(self.apply_pause(&resp));
        }
        Ok(resp)
    }

    fn send(
        &self,
        method: Method,
        url: &str,
        body: Option<&Value>,
        tok: &str,
    ) -> Result<HttpResponse> {
        let body = body
            .map(|v| serde_json::to_vec(v).map_err(|e| SpotifyError::Io(std::io::Error::other(e))))
            .transpose()?;
        let req = HttpRequest {
            method,
            url: url.into(),
            body,
            headers: vec![
                ("authorization".into(), format!("Bearer {tok}")),
                ("content-type".into(), "application/json".into()),
            ],
        };
        self.inner
            .transport
            .send(&req)
            .map_err(|_| SpotifyError::Network("api request"))
    }

    fn usable_token(&self, force: bool) -> Result<String> {
        let mut cfg = self.inner.cfg.lock().unwrap();
        if !cfg.has_login() {
            return Err(SpotifyError::NeedsLogin);
        }
        if force
            || cfg
                .expires_at
                .is_none_or(|at| now_unix() >= at - EXPIRY_MARGIN)
        {
            let rt = cfg.refresh_token.clone().ok_or(SpotifyError::NeedsLogin)?;
            match auth::refresh_tokens(self.inner.transport.as_ref(), &cfg.client_id, &rt) {
                Ok(tok) => {
                    cfg.access_token = tok.access_token;
                    cfg.expires_at = Some(now_unix() + tok.expires_in as i64);
                    if tok.refresh_token.is_some() {
                        cfg.refresh_token = tok.refresh_token;
                    }
                    let _ = cfg.save(&self.inner.path);
                }
                Err(SpotifyError::NeedsLogin) => {
                    (cfg.access_token, cfg.refresh_token, cfg.expires_at) =
                        (String::new(), None, None);
                    let _ = cfg.save(&self.inner.path);
                    return Err(SpotifyError::NeedsLogin);
                }
                Err(e) => return Err(e),
            }
        }
        if cfg.access_token.is_empty() {
            return Err(SpotifyError::NeedsLogin);
        }
        Ok(cfg.access_token.clone())
    }

    fn apply_pause(&self, resp: &HttpResponse) -> SpotifyError {
        let secs = resp
            .header("retry-after")
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(1)
            .min(MAX_PAUSE_SECS);
        *self.inner.paused_until.lock().unwrap() =
            Instant::now() + Duration::from_secs(secs) + PAUSE_SLACK;
        SpotifyError::RateLimited {
            retry_after_secs: secs as u32,
        }
    }

    fn api_error(r: &HttpResponse) -> SpotifyError {
        let p = r.json().unwrap_or_default();
        let (reason, msg) = (pstr(&p, "/error/reason"), pstr(&p, "/error/message"));
        match (r.status, reason) {
            (403, "PREMIUM_REQUIRED") => SpotifyError::PremiumRequired,
            (404, "NO_ACTIVE_DEVICE") => SpotifyError::NoActiveDevice,
            _ if msg.is_empty() => SpotifyError::Api(format!("HTTP {}", r.status)),
            _ => SpotifyError::Api(format!("HTTP {}: {msg}", r.status)),
        }
    }

    fn ctl(&self, m: Method, path: &str, body: Option<&Value>) -> Result<()> {
        let r = self.request(m, &format!("{API}{path}"), body)?;
        if (200..300).contains(&r.status) {
            Ok(())
        } else {
            Err(Self::api_error(&r))
        }
    }

    fn get_json(&self, path: &str) -> Result<Value> {
        let r = self.request(Method::Get, &format!("{API}{path}"), None)?;
        if r.status == 401 {
            return Err(SpotifyError::NeedsLogin);
        }
        if !(200..300).contains(&r.status) {
            return Err(Self::api_error(&r));
        }
        Ok(r.json().unwrap_or_default())
    }

    pub fn player(&self) -> Result<Option<Value>> {
        let r = self.request(Method::Get, &format!("{API}/me/player"), None)?;
        match r.status {
            204 => Ok(None),
            200 => Ok(r.json()),
            _ => Err(Self::api_error(&r)),
        }
    }

    pub fn devices(&self) -> Result<Vec<Device>> {
        let v = self.get_json("/me/player/devices")?;
        let arr = v
            .pointer("/devices")
            .and_then(Value::as_array)
            .into_iter()
            .flatten();
        Ok(arr
            .map(|d| Device {
                id: jstr(d, "id").unwrap_or_default().into(),
                name: jstr(d, "name").unwrap_or_default().into(),
                is_active: jbool(d, "is_active"),
            })
            .filter(|d| !d.id.is_empty())
            .collect())
    }

    pub fn playlists(&self) -> Result<Vec<Playlist>> {
        let mut out = Vec::new();
        for page in 0..10 {
            let v = self.get_json(&format!("/me/playlists?limit=50&offset={}", page * 50))?;
            let items = v
                .pointer("/items")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            if items.is_empty() {
                break;
            }
            out.extend(
                items
                    .iter()
                    .filter(|i| !jstr(i, "id").unwrap_or_default().is_empty())
                    .map(|i| Playlist {
                        id: jstr(i, "id").unwrap_or_default().into(),
                        name: jstr(i, "name").unwrap_or_default().into(),
                        uri: jstr(i, "uri").unwrap_or_default().into(),
                    }),
            );
            if v.pointer("/next").and_then(Value::as_str).is_none() {
                break;
            }
        }
        Ok(out)
    }

    fn library_call(
        &self,
        f: impl Fn(LibraryEndpoint) -> Result<HttpResponse>,
    ) -> Result<HttpResponse> {
        let order = match *self.inner.library.lock().unwrap() {
            Some(LibraryEndpoint::Legacy) => [LibraryEndpoint::Legacy, LibraryEndpoint::New],
            _ => [LibraryEndpoint::New, LibraryEndpoint::Legacy],
        };
        let mut last = None;
        for v in order {
            let r = f(v)?;
            if (200..300).contains(&r.status) {
                *self.inner.library.lock().unwrap() = Some(v);
                return Ok(r);
            }
            if matches!(r.status, 400 | 404) {
                last = Some(Self::api_error(&r));
                continue;
            }
            return Err(Self::api_error(&r));
        }
        Err(last.unwrap_or_else(|| SpotifyError::Api("library endpoints exhausted".into())))
    }

    fn track_id(uri: &str) -> &str {
        uri.rsplit(':').next().unwrap_or(uri)
    }

    fn library_mutate(&self, save: bool, uri: &str) -> Result<()> {
        let m = if save { Method::Put } else { Method::Delete };
        self.library_call(|v| match v {
            LibraryEndpoint::New => self.request(
                m,
                &format!("{API}/me/library"),
                Some(&json!({"uris": [uri]})),
            ),
            LibraryEndpoint::Legacy => self.request(
                m,
                &format!("{API}/me/tracks?ids={}", Self::track_id(uri)),
                None,
            ),
        })
        .map(|_| ())
    }

    pub(crate) fn library_contains(&self, uri: &str) -> Result<bool> {
        let r = self.library_call(|v| {
            let u = match v {
                LibraryEndpoint::New => {
                    format!("{API}/me/library/contains?uris={}", auth::urlencode(uri))
                }
                LibraryEndpoint::Legacy => {
                    format!("{API}/me/tracks/contains?ids={}", Self::track_id(uri))
                }
            };
            self.request(Method::Get, &u, None)
        })?;
        Ok(r.json()
            .and_then(|v| v.as_array()?.first()?.as_bool())
            .unwrap_or(false))
    }

    pub fn exec(&self, kind: &str, command: &str, slider: Option<f64>) -> Result<()> {
        let what = plan(kind, command, slider)?;
        if what == Plan::Noop {
            return Ok(());
        }
        let out = self.apply(&what);
        self.inner.wake.signal();
        out
    }

    fn apply(&self, what: &Plan) -> Result<()> {
        use Method::{Post, Put};
        match what {
            Plan::Noop => Ok(()),
            Plan::PlayPause => {
                if self.player()?.is_some_and(|p| jbool(&p, "is_playing")) {
                    self.ctl(Put, "/me/player/pause", None)
                } else {
                    self.ctl(Put, "/me/player/play", Some(&json!({})))
                }
            }
            Plan::Next => self.ctl(Post, "/me/player/next", None),
            Plan::Previous => self.ctl(Post, "/me/player/previous", None),
            Plan::VolumeUp => self.set_vol((self.cur_vol()? as i32 + 10).clamp(0, 100) as u32),
            Plan::VolumeDown => self.set_vol((self.cur_vol()? as i32 - 10).clamp(0, 100) as u32),
            Plan::VolumeMute => {
                let cur = self.cur_vol()?;
                let next = {
                    let mut mem = self.inner.last_volume.lock().unwrap();
                    if cur > 0 {
                        *mem = Some(cur);
                        0
                    } else {
                        mem.unwrap_or(50)
                    }
                };
                self.set_vol(next)
            }
            Plan::Shuffle => {
                let on = self.player()?.is_some_and(|p| jbool(&p, "shuffle_state"));
                self.ctl(Put, &format!("/me/player/shuffle?state={}", !on), None)
            }
            Plan::Repeat => {
                let cur = self.player()?;
                let next = match cur
                    .as_ref()
                    .and_then(|p| jstr(p, "repeat_state"))
                    .unwrap_or("off")
                {
                    "off" => "context",
                    "context" => "track",
                    _ => "off",
                };
                self.ctl(Put, &format!("/me/player/repeat?state={next}"), None)
            }
            Plan::Like => {
                let uri = self.cur_uri()?;
                let out = self.library_mutate(!self.library_contains(&uri).unwrap_or(false), &uri);
                self.mark_liked_dirty();
                out
            }
            Plan::AddToPlaylist(t) => {
                let uri = self.cur_uri()?;
                let id = t.rsplit(':').next().filter(|s| !s.is_empty()).unwrap_or(t);
                self.ctl(
                    Post,
                    &format!("/playlists/{id}/tracks"),
                    Some(&json!({"uris": [uri]})),
                )
            }
            Plan::PlayUri(raw) => {
                let uri = normalize_context_uri(raw);
                let b = if uri.starts_with("spotify:track:") {
                    json!({"uris": [uri]})
                } else {
                    json!({"context_uri": uri})
                };
                self.ctl(Put, "/me/player/play", Some(&b))
            }
            Plan::TransferDevice(t) => {
                let devs = self.devices()?;
                let dev = match_device(&devs, t)
                    .ok_or_else(|| SpotifyError::Api(format!("unknown device {t:?}")))?;
                self.ctl(
                    Put,
                    "/me/player",
                    Some(&json!({"device_ids": [dev.id], "play": false})),
                )
            }
            Plan::SetVolume(v) => self.set_vol((v.clamp(0.0, 1.0) * 100.0).round() as u32),
            Plan::Seek(v) => {
                let p = self.player()?.ok_or(SpotifyError::NoActiveDevice)?;
                let dur = pu64(&p, "/item/duration_ms")
                    .ok_or_else(|| SpotifyError::Api("no track duration".into()))?;
                let pos = (v.clamp(0.0, 1.0) * dur as f64).round() as u64;
                self.ctl(Put, &format!("/me/player/seek?position_ms={pos}"), None)
            }
        }
    }

    fn set_vol(&self, pct: u32) -> Result<()> {
        self.ctl(
            Method::Put,
            &format!("/me/player/volume?volume_percent={pct}"),
            None,
        )
    }
    fn cur_vol(&self) -> Result<u32> {
        self.player()?
            .and_then(|p| pu64(&p, "/device/volume_percent"))
            .map(|v| v.min(100) as u32)
            .ok_or(SpotifyError::NoActiveDevice)
    }
    fn cur_uri(&self) -> Result<String> {
        self.player()?
            .and_then(|p| p.pointer("/item/uri")?.as_str().map(str::to_string))
            .ok_or(SpotifyError::NoActiveDevice)
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub is_active: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub uri: String,
}

fn match_device<'a>(devs: &'a [Device], target: &str) -> Option<&'a Device> {
    let lo = target.to_ascii_lowercase();
    devs.iter()
        .find(|d| d.name.to_ascii_lowercase() == lo)
        .or_else(|| {
            devs.iter()
                .find(|d| d.name.to_ascii_lowercase().contains(&lo))
        })
        .or_else(|| devs.iter().find(|d| d.id == target))
}

fn normalize_context_uri(raw: &str) -> String {
    let raw = raw.trim();
    if let Some(rest) = raw.strip_prefix("https://open.spotify.com/") {
        let mut p = rest.split('/');
        if let (Some(k), Some(id)) = (p.next(), p.next()) {
            let id = id.split(['?', '#']).next().unwrap_or(id);
            if matches!(k, "playlist" | "album" | "track" | "artist") && !id.is_empty() {
                return format!("spotify:{k}:{id}");
            }
        }
    }
    raw.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::FakeTransport;

    fn handle(exp: i64) -> (Spotify, Arc<FakeTransport>, tempfile::TempDir) {
        let (dir, fake) = (tempfile::tempdir().unwrap(), Arc::new(FakeTransport::new()));
        let path = dir.path().join("spotify.json");
        let cfg = SpotifyConfig {
            client_id: "cid".into(),
            access_token: "ACCESS".into(),
            refresh_token: Some("REFRESH".into()),
            expires_at: Some(now_unix() + exp),
            user: Some("u".into()),
            product: Some("premium".into()),
        };
        cfg.save(&path).unwrap();
        (
            Spotify::with_transport(cfg, path, Box::new(fake.clone())),
            fake,
            dir,
        )
    }

    fn ok(status: u16) -> HttpResponse {
        HttpResponse {
            status,
            headers: vec![],
            body: vec![],
        }
    }
    fn err(status: u16, r: &str) -> HttpResponse {
        HttpResponse {
            status,
            headers: vec![],
            body: serde_json::to_vec(&json!({"error":{"message":"m","reason":r}})).unwrap(),
        }
    }
    fn pb(playing: bool, vol: u64) -> HttpResponse {
        HttpResponse {
            status: 200, headers: vec![],
            body: serde_json::to_vec(&json!({
                "is_playing": playing, "shuffle_state": true, "repeat_state": "off", "progress_ms": 1000,
                "device": {"id":"d","name":"Kitchen","volume_percent":vol,"is_active":true},
                "item": {"uri":"spotify:track:abc","name":"S","duration_ms":200_000}
            })).unwrap(),
        }
    }
    fn body_s(r: &HttpRequest) -> String {
        String::from_utf8_lossy(r.body.as_deref().unwrap_or(&[])).into()
    }

    macro_rules! check_plans {
        ($($k:literal, $c:literal, $s:expr => $w:expr;)*) => { $(assert_eq!(plan($k, $c, $s).unwrap(), $w);)* };
    }

    #[test]
    fn plan_grammar_and_action_declarations() {
        use Plan::*;
        check_plans! {
            "spotify-playback", "play", None => PlayPause;
            "spotify-playback", " \"play\" ", None => PlayPause;
            "spotify-playback", "next", None => Next;
            "spotify-playback", "prev", None => Previous;
            "spotify-playback", "vol_up", None => VolumeUp;
            "spotify-playback", "vol_down", None => VolumeDown;
            "spotify-playback", "vol_mute", None => VolumeMute;
            "spotify-shuffle", "", None => Shuffle;
            "spotify-repeat", "", None => Repeat;
            "spotify-like", "", None => Like;
            "spotify-now-playing", "", None => Noop;
            "spotify-add", r#"{"playlist":"spotify:playlist:1"}"#, None => AddToPlaylist("spotify:playlist:1".into());
            "spotify-tracks", r#"{"uri":"spotify:album:1"}"#, None => PlayUri("spotify:album:1".into());
            "spotify-device", r#"{"device":"Kitchen"}"#, None => TransferDevice("Kitchen".into());
            "spotify-volume", "", Some(0.55) => SetVolume(0.55);
            "spotify-volume", "", Some(7.0) => SetVolume(1.0);
            "spotify-seek", "", Some(-1.0) => Seek(0.0);
        }
        for (k, c) in [
            ("spotify-playback", "x"),
            ("spotify-tracks", r#"{"uri":""}"#),
            ("spotify-add", "x"),
            ("spotify-volume", ""),
        ] {
            assert!(plan(k, c, None).is_err());
        }
        assert!(input_declarations()
            .iter()
            .all(|(k, ..)| is_spotify_action(k)));
        assert!(!is_spotify_action("spotify") && !is_spotify_action("obs-start"));
    }

    #[test]
    fn auth_refresh_rate_limit_and_error_mapping() {
        let (sp, f, d) = handle(3600);
        f.push(ok(401))
            .push_json(
                200,
                json!({"access_token":"FRESH","expires_in":3600,"refresh_token":"ROT"}),
            )
            .push_json(200, json!({"is_playing":false}));
        assert!(sp.player().unwrap().is_some());
        assert!(f.requests()[2]
            .headers
            .iter()
            .any(|(k, v)| k == "authorization" && v == "Bearer FRESH"));
        let saved = SpotifyConfig::load(&d.path().join("spotify.json")).unwrap();
        assert_eq!(
            (saved.refresh_token.as_deref(), saved.access_token.as_str()),
            (Some("ROT"), "FRESH")
        );

        let (sp, f, _) = handle(3600);
        f.push(pb(true, 55)).push(err(403, "PREMIUM_REQUIRED"));
        assert!(matches!(
            sp.exec("spotify-playback", "play", None),
            Err(SpotifyError::PremiumRequired)
        ));

        let (sp, f, _) = handle(3600);
        f.push(err(404, "NO_ACTIVE_DEVICE"));
        assert!(matches!(
            sp.exec("spotify-playback", "next", None),
            Err(SpotifyError::NoActiveDevice)
        ));

        let (sp, f, _) = handle(3600);
        let mut r429 = err(429, "limit");
        r429.headers.push(("retry-after".into(), "3".into()));
        f.push(r429);
        assert!(matches!(
            sp.exec("spotify-playback", "next", None),
            Err(SpotifyError::RateLimited { .. })
        ));
        assert!(
            matches!(sp.player(), Err(SpotifyError::RateLimited { retry_after_secs: s }) if s <= 4)
        );

        let (sp, f, d) = handle(-10);
        f.push_json(400, json!({"error":"invalid_grant"}));
        assert!(matches!(sp.player(), Err(SpotifyError::NeedsLogin)) && sp.needs_login());
        assert!(SpotifyConfig::load(&d.path().join("spotify.json"))
            .unwrap()
            .refresh_token
            .is_none());
        assert!(
            matches!(
                sp.exec("spotify-playback", "play", None),
                Err(SpotifyError::NeedsLogin)
            ) && f.requests().len() == 1
        );
    }

    #[test]
    fn library_fallback_and_control_actions() {
        let (sp, f, _) = handle(3600);
        f.push(ok(400)).push(ok(200)).push_json(200, json!([true]));
        sp.library_mutate(true, "spotify:track:abc").unwrap();
        assert!(sp.library_contains("spotify:track:abc").unwrap());
        let urls: Vec<_> = f.requests().into_iter().map(|r| r.url).collect();
        assert_eq!(
            urls,
            [
                format!("{API}/me/library"),
                format!("{API}/me/tracks?ids=abc"),
                format!("{API}/me/tracks/contains?ids=abc")
            ]
        );

        let (sp, f, _) = handle(3600);
        f.push(ok(404)).push_json(200, json!([false]));
        assert!(!sp.library_contains("spotify:track:abc").unwrap());

        let (sp, f, _) = handle(3600);
        for r in [
            pb(true, 55),
            ok(204),
            pb(false, 55),
            ok(204),
            pb(true, 55),
            ok(204),
            pb(true, 55),
            ok(204),
            pb(false, 0),
            ok(204),
            ok(204),
            pb(true, 55),
            ok(204),
        ] {
            f.push(r);
        }
        for (k, c, sl, suf) in [
            ("spotify-playback", "play", None, "/pause"),
            ("spotify-playback", "play", None, "/play"),
            ("spotify-playback", "vol_up", None, "volume_percent=65"),
            ("spotify-playback", "vol_mute", None, "volume_percent=0"),
            ("spotify-playback", "vol_mute", None, "volume_percent=55"),
            ("spotify-volume", "", Some(0.55), "volume_percent=55"),
            ("spotify-seek", "", Some(0.5), "position_ms=100000"),
        ] {
            sp.exec(k, c, sl).unwrap();
            assert!(f.last_url().ends_with(suf), "{suf}");
        }

        f.push(ok(204))
            .push(pb(true, 55))
            .push(ok(204))
            .push(pb(true, 55))
            .push(ok(204));
        assert!(matches!(
            sp.exec("spotify-seek", "", Some(0.5)),
            Err(SpotifyError::NoActiveDevice)
        ));
        sp.exec("spotify-shuffle", "", None).unwrap();
        assert!(f.last_url().ends_with("shuffle?state=false"));
        sp.exec("spotify-repeat", "", None).unwrap();
        assert!(f.last_url().ends_with("repeat?state=context"));

        f.push_json(
            200,
            json!({"devices":[{"id":"id-1","name":"Kitchen","is_active":false}]}),
        )
        .push(ok(204))
        .push(ok(204))
        .push(ok(204));
        for (k, c, want) in [
            (
                "spotify-device",
                r#"{"device":"kitchen"}"#,
                r#"{"device_ids":["id-1"],"play":false}"#,
            ),
            (
                "spotify-tracks",
                r#"{"uri":"spotify:track:xyz"}"#,
                r#"{"uris":["spotify:track:xyz"]}"#,
            ),
            (
                "spotify-tracks",
                r#"{"uri":"https://open.spotify.com/album/5z7?si=a"}"#,
                r#"{"context_uri":"spotify:album:5z7"}"#,
            ),
        ] {
            sp.exec(k, c, None).unwrap();
            assert_eq!(body_s(f.requests().last().unwrap()), want);
        }

        f.push(pb(true, 55))
            .push(ok(201))
            .push(pb(true, 55))
            .push_json(200, json!([true]))
            .push(ok(200));
        sp.exec("spotify-add", r#"{"playlist":"spotify:playlist:P1"}"#, None)
            .unwrap();
        assert!(f.last_url().ends_with("/playlists/P1/tracks"));
        sp.exec("spotify-like", "", None).unwrap();
        assert!(sp.take_liked_dirty() && f.requests().last().unwrap().method == Method::Delete);

        let before = f.requests().len();
        sp.exec("spotify-now-playing", "", None).unwrap();
        assert_eq!(f.requests().len(), before);

        f.push_json(
            200,
            json!({"items":[{"id":"p1","name":"Focus","uri":"spotify:playlist:p1"}],"next":null}),
        )
        .push_json(
            200,
            json!({"devices":[{"id":"d1","name":"Kitchen","is_active":true}]}),
        );
        assert!(sp.playlists().unwrap()[0].name == "Focus" && sp.devices().unwrap()[0].is_active);
    }
}
