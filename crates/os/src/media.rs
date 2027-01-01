//! System media integration (Windows SMTC / Linux MPRIS): shared snapshot builder & push gate.

#[cfg(not(any(windows, target_os = "linux")))]
use crate::OsError;
use crate::Result;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(windows)]
mod win_media;
#[cfg(target_os = "linux")]
use crate::linux;

const KNOWN_EXACT: &[(&str, &str)] = &[
    ("spotify.exe", "Spotify"),
    ("spotify", "Spotify"),
    ("chrome.exe", "Google Chrome"),
    ("google chrome", "Google Chrome"),
    ("msedge.exe", "Microsoft Edge"),
    ("microsoft edge", "Microsoft Edge"),
    ("firefox.exe", "Firefox"),
    ("mozilla firefox", "Firefox"),
    ("brave.exe", "Brave"),
    ("brave", "Brave"),
    ("zen.exe", "Zen Browser"),
    ("zen browser", "Zen Browser"),
    ("f0dc299d809b9700", "Zen Browser"),
    ("vlc.exe", "VLC"),
    ("vlc", "VLC"),
    ("foobar2000.exe", "foobar2000"),
    ("foobar2000", "foobar2000"),
    ("tidal.exe", "TIDAL"),
    ("tidal", "TIDAL"),
    ("applemusic.exe", "Apple Music"),
    ("itunes.exe", "iTunes"),
    ("itunes", "iTunes"),
    ("musicbee.exe", "MusicBee"),
    ("musicbee", "MusicBee"),
    ("aimp.exe", "AIMP"),
    ("aimp", "AIMP"),
];
const KNOWN_PREFIX: &[(&str, &str)] = &[
    ("chrome.", "Google Chrome"),
    ("microsoft.microsoftedge", "Microsoft Edge"),
    ("firefox.", "Firefox"),
    ("zentoast-", "Zen Browser"),
    ("appleinc.applemusic", "Apple Music"),
    ("microsoft.zunemusic", "Media Player"),
    ("microsoft.zunevideo", "Films & TV"),
    ("spotifyab.spotifymusic", "Spotify"),
];

pub fn aumid_to_friendly_name(aumid: &str) -> String {
    let raw = aumid.trim();
    if raw.is_empty() {
        return String::new();
    }
    let lower = raw.to_lowercase();
    if let Some((_, name)) = KNOWN_EXACT
        .iter()
        .find(|(k, _)| *k == lower)
        .or_else(|| KNOWN_PREFIX.iter().find(|(p, _)| lower.starts_with(p)))
    {
        return (*name).into();
    }
    #[cfg(windows)]
    if let Some(name) = win_media::lookup_registry_display_name(raw) {
        return name;
    }
    if let Some((pkg, app)) = raw.split_once('!') {
        let app = app.trim();
        if !app.is_empty() && !app.eq_ignore_ascii_case("app") {
            return humanize_identifier(app);
        }
        if let Some((name_part, _)) = pkg.split_once('_') {
            return humanize_identifier(name_part.split_once('.').map_or(name_part, |(_, a)| a));
        }
    }
    let stem = raw
        .strip_suffix(".exe")
        .or_else(|| raw.strip_suffix(".EXE"))
        .unwrap_or(raw);
    humanize_identifier(stem)
}

pub(crate) fn humanize_identifier(s: &str) -> String {
    let s = s.trim();
    if s.is_empty() {
        return String::new();
    }
    let (mut out, mut prev_lower) = (String::with_capacity(s.len() + 4), false);
    for ch in s.chars() {
        if matches!(ch, '_' | '-' | '.') {
            if !out.ends_with(' ') && !out.is_empty() {
                out.push(' ');
            }
            prev_lower = false;
        } else {
            if ch.is_uppercase() && prev_lower && !out.ends_with(' ') {
                out.push(' ');
            }
            out.push(ch);
            prev_lower = ch.is_lowercase();
        }
    }
    out.split_whitespace()
        .map(|w| {
            let mut cs = w.chars();
            cs.next().map_or_else(String::new, |c| {
                c.to_uppercase().collect::<String>() + cs.as_str()
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MediaProperties {
    pub title: String,
    pub artist: String,
    pub album_title: String,
    pub album_artist: String,
    pub track_number: Option<i32>,
    pub genres: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlaybackStatus {
    #[default]
    Closed,
    Opened,
    Changing,
    Stopped,
    Playing,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoRepeatMode {
    None,
    Track,
    List,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlaybackInfo {
    pub status: PlaybackStatus,
    pub is_playing: bool,
    pub shuffle: Option<bool>,
    pub repeat: Option<AutoRepeatMode>,
    pub can_play: bool,
    pub can_pause: bool,
    pub can_skip_next: bool,
    pub can_skip_prev: bool,
    pub can_stop: bool,
    pub can_seek: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TimelineProperties {
    pub position_ms: u64,
    pub duration_ms: u64,
    pub min_seek_ms: u64,
    pub max_seek_ms: u64,
}

pub fn input_declarations() -> Vec<(
    &'static str,
    &'static str,
    &'static str,
    Option<&'static str>,
)> {
    vec![
        ("media-now-playing", "music", "#8E44AD", Some("status")),
        ("media-control", "play", "#8E44AD", None),
        ("media-seek", "clock", "#8E44AD", Some("slider")),
    ]
}

pub fn is_media_action(kind: &str) -> bool {
    matches!(kind, "media-now-playing" | "media-control" | "media-seek")
}

pub const ART_DATA_KEY: &str = "media-art-data";
pub const ART_EXT_KEY: &str = "media-art-ext";
pub const ART_KEY_KEY: &str = "media-art-key";
pub const POSITION_HEARTBEAT: Duration = Duration::from_secs(10);

pub fn art_digest(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    hex::encode(sha2::Sha256::digest(bytes))
}

pub(crate) fn sniff_art_ext(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        Some("png")
    } else if bytes.len() > 12 && bytes.starts_with(b"RIFF") && bytes[8..].starts_with(b"WEBP") {
        Some("webp")
    } else {
        None
    }
}

pub fn attach_art_data(snapshot: &mut Value, bytes: &[u8], ext: &str) {
    use base64::Engine as _;
    snapshot[ART_DATA_KEY] = Value::String(base64::engine::general_purpose::STANDARD.encode(bytes));
    snapshot[ART_EXT_KEY] = Value::String(ext.into());
}

pub fn build_snapshot(
    props: Option<&MediaProperties>,
    playback: Option<&PlaybackInfo>,
    timeline: Option<&TimelineProperties>,
    app_name: &str,
    art: Option<(&[u8], &'static str)>,
) -> Value {
    let digest = art.map(|(b, _)| art_digest(b));
    let mut snap = build_snapshot_keyed(props, playback, timeline, app_name, digest.as_deref());
    if let Some((bytes, ext)) = art {
        attach_art_data(&mut snap, bytes, ext);
    }
    snap
}

pub fn build_snapshot_keyed(
    props: Option<&MediaProperties>,
    playback: Option<&PlaybackInfo>,
    timeline: Option<&TimelineProperties>,
    app_name: &str,
    art_key: Option<&str>,
) -> Value {
    let is_playing = playback.is_some_and(|p| p.is_playing);
    let shuffle = playback.and_then(|p| p.shuffle).unwrap_or(false);
    let repeat = match playback.and_then(|p| p.repeat) {
        Some(AutoRepeatMode::Track) => "track",
        Some(AutoRepeatMode::List) => "list",
        _ => "off",
    };
    let progress = match timeline {
        Some(t) if t.duration_ms > 0 => {
            format!(
                "{:.3}",
                (t.position_ms as f64 / t.duration_ms as f64).clamp(0.0, 1.0)
            )
        }
        _ => "0.000".into(),
    };
    let mut snap = json!({
        "media-playing": if is_playing { "ON" } else { "OFF" },
        "media-shuffle": if shuffle { "ON" } else { "OFF" },
        "media-repeat": repeat,
        "media-repeat-on": if repeat != "off" { "ON" } else { "OFF" },
        "media-progress": progress,
        "media-app": app_name,
    });
    if let Some(key) = art_key {
        snap[ART_KEY_KEY] = json!(key);
    }
    let title = if !app_name.is_empty() {
        app_name
    } else {
        pulpit_i18n::media_idle_title()
    };
    let mut np = json!({ "title": title, "compact": "", "summary": "", "rows": [] });
    if app_name.to_lowercase().contains("spotify") {
        np["provider"] = json!("spotify");
    }
    match props.filter(|p| !p.title.is_empty() || !p.artist.is_empty()) {
        None => {
            let idle = pulpit_i18n::media_idle();
            np["rows"] = json!([{ "label": "Status", "value": idle }]);
            np["compact"] = json!(idle);
            np["summary"] = json!(idle);
        }
        Some(p) => {
            let mut rows = Vec::new();
            for (lbl, val) in [
                ("Track", p.title.as_str()),
                ("Artist", p.artist.as_str()),
                ("Album", p.album_title.as_str()),
                ("App", app_name),
            ] {
                if !val.is_empty() {
                    rows.push(json!({ "label": lbl, "value": val }));
                }
            }
            let compact = match (p.title.is_empty(), p.artist.is_empty()) {
                (false, false) => format!("{} \u{2014} {}", p.title, p.artist),
                (false, true) => p.title.clone(),
                _ => p.artist.clone(),
            };
            np["compact"] = json!(compact);
            np["summary"] = json!(compact);
            np["rows"] = Value::Array(rows);
            if let Some(t) = timeline.filter(|t| t.duration_ms > 0) {
                np["progress"] = json!({
                    "position_ms": t.position_ms, "duration_ms": t.duration_ms, "playing": is_playing,
                });
            }
        }
    }
    snap["media-now-playing"] = np;
    snap
}

/// Snapshot with volatile position fields stripped so position-only ticks share an identity.
pub fn identity_string(snapshot: &Value) -> String {
    let mut id = snapshot.clone();
    if let Some(m) = id.as_object_mut() {
        m.remove("media-progress");
    }
    if let Some(p) = id
        .get_mut("media-now-playing")
        .and_then(|n| n.get_mut("progress"))
        .and_then(Value::as_object_mut)
    {
        p.remove("position_ms");
    }
    id.to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PushDecision {
    pub send: bool,
    pub identity_changed: bool,
}

#[derive(Debug, Default)]
pub struct PushGate {
    last_identity: Option<String>,
    last_full: String,
    last_send: Option<Instant>,
}

impl PushGate {
    pub fn decide(&mut self, snapshot: &Value, now: Instant) -> PushDecision {
        let identity = identity_string(snapshot);
        let identity_changed = self.last_identity.as_deref() != Some(identity.as_str());
        let paused = snapshot["media-playing"] != "ON";
        let full = if paused {
            snapshot.to_string()
        } else {
            String::new()
        };
        let heartbeat_due = !paused
            && self
                .last_send
                .is_none_or(|at| now.duration_since(at) >= POSITION_HEARTBEAT);
        let send = identity_changed || (paused && full != self.last_full) || heartbeat_due;
        if send {
            self.last_identity = Some(identity);
            self.last_full = full;
            self.last_send = Some(now);
        }
        PushDecision {
            send,
            identity_changed,
        }
    }
}

/// Poll cadence for media push loops: `None` without a session, `Some(is_playing)` with
/// one. A paused session only changes when someone presses something, so it backs off
/// further than a playing one (track changes and the [`POSITION_HEARTBEAT`] ticks).
#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn poll_interval(session: Option<bool>) -> Duration {
    Duration::from_secs(match session {
        None => 10,
        Some(true) => 2,
        Some(false) => 4,
    })
}

#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn decide_and_attach(
    gate: &mut PushGate,
    snap: &mut Value,
    art: Option<&(Vec<u8>, &'static str)>,
    art_key: Option<String>,
    last_art: &mut Option<String>,
) -> PushDecision {
    let d = gate.decide(snap, Instant::now());
    if d.send && art_key != *last_art {
        if let Some((bytes, ext)) = art {
            attach_art_data(snap, bytes, ext);
        }
        *last_art = art_key;
    }
    d
}

pub fn control(target_app: Option<&str>, action: &str, slider_value: Option<f64>) -> Result<bool> {
    #[cfg(windows)]
    return win_media::control(target_app, action, slider_value);
    #[cfg(target_os = "linux")]
    return linux::media::control(target_app, action, slider_value);
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (target_app, action, slider_value);
        Err(OsError::Unsupported("media"))
    }
}

pub fn list_sessions() -> Result<Vec<String>> {
    #[cfg(windows)]
    return win_media::list_sessions();
    #[cfg(target_os = "linux")]
    return linux::media::list_sessions();
    #[cfg(not(any(windows, target_os = "linux")))]
    Err(OsError::Unsupported("media"))
}

pub fn spawn_push(
    consumers: Arc<dyn Fn() -> usize + Send + Sync + 'static>,
) -> tokio::sync::mpsc::UnboundedReceiver<Value> {
    #[cfg(windows)]
    return win_media::spawn_push(consumers);
    #[cfg(target_os = "linux")]
    return linux::media::spawn_push(consumers);
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = consumers;
        tokio::sync::mpsc::unbounded_channel().1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static LOCALE_GUARD: std::sync::Mutex<()> = std::sync::Mutex::new(());
    fn pin_locale(loc: &str) -> std::sync::MutexGuard<'static, ()> {
        let g = LOCALE_GUARD.lock().unwrap_or_else(|e| e.into_inner());
        pulpit_i18n::set_locale(loc);
        g
    }

    fn gate_snap(title: &str, playing: bool, pos: u64, art: Option<&str>) -> Value {
        let p = MediaProperties {
            title: title.into(),
            artist: "Queen".into(),
            ..Default::default()
        };
        let pb = PlaybackInfo {
            is_playing: playing,
            ..Default::default()
        };
        let tl = TimelineProperties {
            position_ms: pos,
            duration_ms: 354000,
            ..Default::default()
        };
        build_snapshot_keyed(Some(&p), Some(&pb), Some(&tl), "Spotify", art)
    }

    #[test]
    fn aumid_and_declarations() {
        for (raw, want) in [
            ("Spotify.exe", "Spotify"),
            ("spotify.exe", "Spotify"),
            ("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify", "Spotify"),
            ("chrome.exe", "Google Chrome"),
            ("msedge.exe", "Microsoft Edge"),
            ("firefox.exe", "Firefox"),
            ("vlc.exe", "VLC"),
            ("foobar2000.exe", "foobar2000"),
            ("Tidal.exe", "TIDAL"),
            ("AppleMusic.exe", "Apple Music"),
            (
                "Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic",
                "Media Player",
            ),
            ("custom_player.exe", "Custom Player"),
            ("F0DC299D809B9700", "Zen Browser"),
        ] {
            assert_eq!(aumid_to_friendly_name(raw), want);
        }
        assert_eq!(input_declarations().len(), 3);
        assert!(input_declarations()
            .iter()
            .all(|(k, ..)| is_media_action(k)));
        assert!(!is_media_action("vol") && !is_media_action("media-unknown-future"));
    }

    #[test]
    fn snapshots_locale_art_and_provider() {
        let _g = pin_locale("pl");
        let idle_pl = build_snapshot(None, None, None, "", None);
        assert_eq!(
            (&idle_pl["media-playing"], &idle_pl["media-progress"]),
            (&json!("OFF"), &json!("0.000"))
        );
        assert_eq!(
            (
                &idle_pl["media-now-playing"]["title"],
                &idle_pl["media-now-playing"]["compact"]
            ),
            (&json!("Multimedia"), &json!("Nic nie jest odtwarzane"))
        );
        assert!(
            idle_pl["media-now-playing"].get("provider").is_none()
                && idle_pl.get(ART_KEY_KEY).is_none()
        );

        pulpit_i18n::set_locale("en");
        let idle_en = build_snapshot(None, None, None, "", None);
        assert_eq!(
            (
                &idle_en["media-now-playing"]["title"],
                &idle_en["media-now-playing"]["compact"]
            ),
            (&json!("Media"), &json!("Nothing is playing"))
        );
        let app_idle = build_snapshot(None, None, None, "Spotify", None);
        assert_eq!(
            (
                &app_idle["media-now-playing"]["title"],
                &app_idle["media-now-playing"]["compact"]
            ),
            (&json!("Spotify"), &json!("Nothing is playing"))
        );

        let props = MediaProperties {
            title: "Bohemian Rhapsody".into(),
            artist: "Queen".into(),
            album_title: "A Night at the Opera".into(),
            ..Default::default()
        };
        let pb = PlaybackInfo {
            status: PlaybackStatus::Playing,
            is_playing: true,
            shuffle: Some(true),
            repeat: Some(AutoRepeatMode::Track),
            ..Default::default()
        };
        let tl = TimelineProperties {
            position_ms: 60000,
            duration_ms: 354000,
            ..Default::default()
        };
        let bytes = b"fake-jpg-content";
        let s = build_snapshot(
            Some(&props),
            Some(&pb),
            Some(&tl),
            "Spotify",
            Some((bytes, "jpg")),
        );
        assert_eq!(
            (
                &s["media-playing"],
                &s["media-shuffle"],
                &s["media-repeat"],
                &s["media-progress"]
            ),
            (&json!("ON"), &json!("ON"), &json!("track"), &json!("0.169"))
        );
        assert_eq!(
            (
                &s[ART_EXT_KEY],
                &s[ART_KEY_KEY],
                &s["media-now-playing"]["provider"]
            ),
            (&json!("jpg"), &json!(art_digest(bytes)), &json!("spotify"))
        );
        let chrome = build_snapshot(Some(&props), Some(&pb), Some(&tl), "Google Chrome", None);
        assert!(chrome["media-now-playing"].get("provider").is_none());

        let key = art_digest(bytes);
        assert_eq!(key.len(), 64);
        let mut keyed = build_snapshot_keyed(None, None, None, "Spotify", Some(&key));
        assert!(keyed.get(ART_DATA_KEY).is_none() && keyed[ART_KEY_KEY] == key);
        assert_ne!(
            keyed.to_string(),
            build_snapshot_keyed(None, None, None, "Spotify", Some(&art_digest(b"other")))
                .to_string()
        );
        attach_art_data(&mut keyed, bytes, "jpg");
        assert_eq!(
            keyed,
            build_snapshot(None, None, None, "Spotify", Some((bytes, "jpg")))
        );
        pulpit_i18n::reset_locale();
    }

    #[test]
    fn identity_and_push_gate_dead_band() {
        let base = identity_string(&gate_snap("Song", true, 1000, Some("a")));
        assert_eq!(
            base,
            identity_string(&gate_snap("Song", true, 61000, Some("a")))
        );
        for s in [
            gate_snap("Song", true, 1000, Some("b")),
            gate_snap("Song", true, 1000, None),
            gate_snap("Other", true, 1000, Some("a")),
            gate_snap("Song", false, 1000, Some("a")),
        ] {
            assert_ne!(base, identity_string(&s));
        }
        let mut longer = gate_snap("Song", true, 1000, Some("a"));
        longer["media-now-playing"]["progress"]["duration_ms"] = json!(999);
        assert_ne!(base, identity_string(&longer));

        let (t0, mut gate) = (Instant::now(), PushGate::default());
        let step = |g: &mut PushGate, title, play, pos, art, sec| {
            let d = g.decide(
                &gate_snap(title, play, pos, art),
                t0 + Duration::from_secs(sec),
            );
            (d.send, d.identity_changed)
        };
        assert_eq!(
            step(&mut gate, "Song", true, 1000, Some("a"), 0),
            (true, true)
        );
        assert_eq!(
            step(&mut gate, "Song", true, 2000, Some("a"), 1),
            (false, false)
        );
        assert_eq!(
            step(&mut gate, "Song", true, 9000, Some("a"), 9),
            (false, false)
        );
        assert_eq!(
            step(&mut gate, "Song", true, 10000, Some("a"), 10),
            (true, false)
        );
        assert_eq!(
            step(&mut gate, "Song", true, 11000, Some("a"), 11),
            (false, false)
        );
        assert_eq!(
            step(&mut gate, "Song", true, 12000, Some("b"), 12),
            (true, true)
        );
        assert_eq!(
            step(&mut gate, "Next", true, 0, Some("b"), 13),
            (true, true)
        );
        // Paused: pause pushes, repeats don't, seek does
        assert_eq!(
            step(&mut gate, "Next", false, 0, Some("b"), 14),
            (true, true)
        );
        assert_eq!(
            step(&mut gate, "Next", false, 0, Some("b"), 74),
            (false, false)
        );
        assert_eq!(
            step(&mut gate, "Next", false, 90000, Some("b"), 75),
            (true, false)
        );
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn poll_interval_backs_off_when_paused_or_absent() {
        assert_eq!(poll_interval(Some(true)), Duration::from_secs(2));
        assert_eq!(poll_interval(Some(false)), Duration::from_secs(4));
        assert_eq!(poll_interval(None), Duration::from_secs(10));
        // Polling faster than half a heartbeat keeps the position tick on schedule.
        assert!(poll_interval(Some(true)) <= POSITION_HEARTBEAT / 2);
        assert!(poll_interval(Some(true)) < poll_interval(Some(false)));
        assert!(poll_interval(Some(false)) < poll_interval(None));
    }
}
