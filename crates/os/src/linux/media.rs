//! Now-playing media on Linux via MPRIS over D-Bus (`busctl --user`).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::linux::{run_tool, TOOL_TIMEOUT};
use crate::media::{
    art_digest, aumid_to_friendly_name, build_snapshot_keyed, decide_and_attach, poll_interval,
    sniff_art_ext, AutoRepeatMode, MediaProperties, PlaybackInfo, PlaybackStatus, PushGate,
    TimelineProperties,
};
use crate::{OsError, Result};

const MPRIS_PREFIX: &str = "org.mpris.MediaPlayer2.";
const PLAYER_PATH: &str = "/org/mpris/MediaPlayer2";

fn busctl(args: &[&str]) -> Result<String> {
    let mut full = vec!["--user", "--json=short", "call"];
    full.extend_from_slice(args);
    let out = run_tool(
        "media: busctl not found",
        "busctl",
        &full,
        None,
        TOOL_TIMEOUT,
    )?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

pub(crate) fn unwrap_busctl(v: &Value) -> &Value {
    v.get("data").unwrap_or(v)
}

pub(crate) fn as_int(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
}

pub(crate) fn get_all_dict(reply: &str) -> Option<serde_json::Map<String, Value>> {
    let v: Value = serde_json::from_str(reply).ok()?;
    unwrap_busctl(&v).as_array()?.first()?.as_object().cloned()
}

pub(crate) fn get_string(reply: &str) -> Option<String> {
    let v: Value = serde_json::from_str(reply).ok()?;
    let var = unwrap_busctl(&v).as_array()?.first()?;
    unwrap_busctl(var)
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub(crate) fn mpris_players() -> Result<Vec<String>> {
    let reply = busctl(&[
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "ListNames",
    ])?;
    parse_bus_names(&reply)
}

pub(crate) fn parse_bus_names(reply: &str) -> Result<Vec<String>> {
    let v: Value = serde_json::from_str(reply)
        .map_err(|e| OsError::Failed(format!("busctl ListNames: {e}")))?;
    Ok(unwrap_busctl(&v)
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(Value::as_array)
        .flatten()
        .filter_map(Value::as_str)
        .filter(|n| n.starts_with(MPRIS_PREFIX) && n.len() > MPRIS_PREFIX.len())
        .map(str::to_string)
        .collect())
}

pub(crate) fn fallback_friendly_name(bus_name: &str) -> String {
    let suffix = bus_name.strip_prefix(MPRIS_PREFIX).unwrap_or(bus_name);
    aumid_to_friendly_name(suffix.split(".instance").next().unwrap_or(suffix))
}

pub(crate) fn friendly_name(bus_name: &str) -> String {
    busctl(&[
        bus_name,
        PLAYER_PATH,
        "org.freedesktop.DBus.Properties",
        "Get",
        "ss",
        "org.mpris.MediaPlayer2",
        "Identity",
    ])
    .ok()
    .and_then(|r| get_string(&r))
    .unwrap_or_else(|| fallback_friendly_name(bus_name))
}

#[derive(Clone)]
pub(crate) struct PlayerSnapshot {
    pub bus_name: String,
    pub friendly: String,
    pub props: MediaProperties,
    pub playback: PlaybackInfo,
    pub timeline: TimelineProperties,
    pub art_url: Option<String>,
    pub track_id: Option<String>,
}

fn player_snapshot(bus_name: &str, friendly: &str) -> PlayerSnapshot {
    let reply = busctl(&[
        bus_name,
        PLAYER_PATH,
        "org.freedesktop.DBus.Properties",
        "GetAll",
        "s",
        "org.mpris.MediaPlayer2.Player",
    ])
    .unwrap_or_default();
    parse_player(get_all_dict(&reply).as_ref(), bus_name, friendly)
}

pub(crate) fn parse_player(
    dict: Option<&serde_json::Map<String, Value>>,
    bus_name: &str,
    friendly: &str,
) -> PlayerSnapshot {
    let (mut props, mut pb, mut tl) = (
        MediaProperties::default(),
        PlaybackInfo::default(),
        TimelineProperties::default(),
    );
    let (mut art_url, mut track_id) = (None, None);
    if let Some(d) = dict {
        let f = |k| d.get(k).map(unwrap_busctl);
        let flag = |k| f(k).and_then(Value::as_bool) == Some(true);
        if let Some(s) = f("PlaybackStatus").and_then(Value::as_str) {
            pb.status = match s {
                "Playing" => PlaybackStatus::Playing,
                "Paused" => PlaybackStatus::Paused,
                "Stopped" => PlaybackStatus::Stopped,
                _ => PlaybackStatus::Closed,
            };
            pb.is_playing = pb.status == PlaybackStatus::Playing;
        }
        pb.shuffle = f("Shuffle").and_then(Value::as_bool);
        pb.repeat = f("LoopStatus").and_then(Value::as_str).map(|r| match r {
            "Track" => AutoRepeatMode::Track,
            "Playlist" => AutoRepeatMode::List,
            _ => AutoRepeatMode::None,
        });
        pb.can_play = flag("CanPlay");
        pb.can_pause = flag("CanPause");
        pb.can_skip_next = flag("CanGoNext");
        pb.can_skip_prev = flag("CanGoPrevious");
        pb.can_stop = flag("CanStop");
        pb.can_seek = flag("CanSeek");

        if let Some(meta_obj) = f("Metadata").and_then(|v| match v {
            Value::Object(_) => Some(v),
            Value::Array(a) => a.first(),
            _ => None,
        }) {
            let m = |k| meta_obj.get(k).map(unwrap_busctl);
            fn first_str(v: &Value) -> Option<&str> {
                match unwrap_busctl(v).as_array()?.first()? {
                    Value::String(s) => Some(s.as_str()),
                    Value::Array(a) => a.first().and_then(Value::as_str),
                    _ => None,
                }
            }
            props.title = m("xesam:title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .into();
            props.artist = m("xesam:artist")
                .and_then(first_str)
                .unwrap_or_default()
                .into();
            props.album_title = m("xesam:album")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .into();
            props.album_artist = m("xesam:albumArtist")
                .and_then(first_str)
                .unwrap_or_default()
                .into();
            props.track_number = m("xesam:trackNumber")
                .and_then(Value::as_i64)
                .map(|n| n as i32);
            if let Some(us) = m("mpris:length").and_then(as_int) {
                tl.duration_ms = (us.max(0) / 1000) as u64;
                tl.max_seek_ms = tl.duration_ms;
            }
            art_url = m("mpris:artUrl")
                .and_then(Value::as_str)
                .map(str::to_string);
            track_id = m("mpris:trackid")
                .and_then(Value::as_str)
                .map(str::to_string);
        }
        if let Some(pos) = f("Position").and_then(Value::as_i64) {
            tl.position_ms = (pos.max(0) / 1000) as u64;
        }
    }
    PlayerSnapshot {
        bus_name: bus_name.into(),
        friendly: friendly.into(),
        props,
        playback: pb,
        timeline: tl,
        art_url,
        track_id,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MprisAction {
    PlayPause,
    Play,
    Pause,
    Next,
    Previous,
    Stop,
    Seek,
}

pub(crate) fn action_of(action: &str) -> Option<MprisAction> {
    Some(match action.trim().to_lowercase().as_str() {
        "play-pause" => MprisAction::PlayPause,
        "play" => MprisAction::Play,
        "pause" => MprisAction::Pause,
        "next" => MprisAction::Next,
        "previous" | "prev" => MprisAction::Previous,
        "stop" => MprisAction::Stop,
        "seek" => MprisAction::Seek,
        _ => return None,
    })
}

pub(crate) fn select_player<'a>(
    states: &'a [PlayerSnapshot],
    target_app: Option<&str>,
) -> Option<&'a PlayerSnapshot> {
    if let Some(pat) = target_app
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
    {
        return states.iter().find(|p| {
            p.friendly.to_lowercase().contains(&pat) || p.bus_name.to_lowercase().contains(&pat)
        });
    }
    states
        .iter()
        .find(|p| p.playback.status == PlaybackStatus::Playing)
        .or_else(|| states.first())
}

pub(crate) fn control(target_app: Option<&str>, action: &str, slider: Option<f64>) -> Result<bool> {
    let states: Vec<_> = mpris_players()?
        .iter()
        .map(|n| player_snapshot(n, &friendly_name(n)))
        .collect();
    let p = select_player(&states, target_app)
        .ok_or_else(|| OsError::Failed("no active media session found".into()))?;
    let act = action_of(action)
        .ok_or_else(|| OsError::Failed(format!("unsupported media action: {}", action.trim())))?;
    let capable = match act {
        MprisAction::PlayPause => p.playback.can_play || p.playback.can_pause,
        MprisAction::Play => p.playback.can_play,
        MprisAction::Pause => p.playback.can_pause,
        MprisAction::Next => p.playback.can_skip_next,
        MprisAction::Previous => p.playback.can_skip_prev,
        MprisAction::Stop => p.playback.can_stop,
        MprisAction::Seek => p.playback.can_seek,
    };
    if !capable {
        return Ok(false);
    }
    let iface = "org.mpris.MediaPlayer2.Player";
    if act == MprisAction::Seek {
        let Some(tid) = p.track_id.as_deref().filter(|s| !s.is_empty()) else {
            return Ok(false);
        };
        let pos =
            (p.timeline.duration_ms as f64 * 1000.0 * slider.unwrap_or(0.0).clamp(0.0, 1.0)) as i64;
        let pos_s = pos.to_string();
        return busctl(&[
            &p.bus_name,
            PLAYER_PATH,
            iface,
            "SetPosition",
            "ox",
            tid,
            &pos_s,
        ])
        .map(|_| true);
    }
    let method = match act {
        MprisAction::PlayPause => "PlayPause",
        MprisAction::Play => "Play",
        MprisAction::Pause => "Pause",
        MprisAction::Next => "Next",
        MprisAction::Previous => "Previous",
        MprisAction::Stop => "Stop",
        MprisAction::Seek => unreachable!(),
    };
    busctl(&[&p.bus_name, PLAYER_PATH, iface, method]).map(|_| true)
}

pub(crate) fn list_sessions() -> Result<Vec<String>> {
    let mut out = Vec::new();
    for name in mpris_players()? {
        let f = friendly_name(&name);
        if !f.is_empty() && !out.contains(&f) {
            out.push(f);
        }
    }
    Ok(out)
}

/// Drop the friendly names of bus names that vanished from the bus, so ephemeral
/// `.instance*` Chromium / Electron players cannot grow the cache without bound.
pub(crate) fn prune_names_cache(cache: &mut HashMap<String, String>, present: &[String]) {
    cache.retain(|name, _| present.contains(name));
}

/// Cover art memo keyed by `(mpris:artUrl, file mtime, file len)`: the disk read in
/// [`load_art`] and the SHA-256 in [`art_digest`] run only when the URL or file metadata
/// changes. Failed reads (`None`) are never cached, so a cover file written a moment after
/// the player announces its URL appears on the next poll.
#[derive(Default)]
struct ArtMemo {
    key: Option<(String, Option<std::time::SystemTime>, u64)>,
    art: Option<(Vec<u8>, &'static str)>,
    digest: Option<String>,
}

fn art_file_stamp(url: &str) -> Option<(Option<std::time::SystemTime>, u64)> {
    let path = percent_decode(url.strip_prefix("file://")?);
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok(), meta.len()))
}

impl ArtMemo {
    /// `(art, digest)` for `url`, re-reading and re-hashing only when the URL or its
    /// underlying file stamp changed (or the previous read returned `None`).
    fn get(&mut self, url: Option<&str>) -> (Option<&(Vec<u8>, &'static str)>, Option<&str>) {
        let Some(u) = url else {
            *self = Self::default();
            return (None, None);
        };
        let Some((mtime, len)) = art_file_stamp(u) else {
            *self = Self::default();
            return (None, None);
        };
        let hit = self
            .key
            .as_ref()
            .is_some_and(|(cu, cm, cl)| cu == u && *cm == mtime && *cl == len);
        if !hit || self.art.is_none() {
            match load_art(Some(u)) {
                Some(art) => {
                    self.digest = Some(art_digest(&art.0));
                    self.art = Some(art);
                    self.key = Some((u.to_string(), mtime, len));
                }
                None => {
                    *self = Self::default();
                }
            }
        }
        (self.art.as_ref(), self.digest.as_deref())
    }
}

pub(crate) fn spawn_push(
    consumers: Arc<dyn Fn() -> usize + Send + Sync + 'static>,
) -> tokio::sync::mpsc::UnboundedReceiver<Value> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    std::thread::Builder::new()
        .name("mpris-push".into())
        .spawn(move || {
            let (mut names_cache, mut memo, mut gate, mut last_art) = (
                HashMap::<String, String>::new(),
                ArtMemo::default(),
                PushGate::default(),
                None,
            );
            loop {
                if consumers() == 0 {
                    std::thread::sleep(Duration::from_secs(5));
                    continue;
                }
                let names = mpris_players().unwrap_or_default();
                prune_names_cache(&mut names_cache, &names);
                let states: Vec<_> = names
                    .into_iter()
                    .map(|n| {
                        let f = names_cache
                            .entry(n.clone())
                            .or_insert_with(|| friendly_name(&n))
                            .clone();
                        player_snapshot(&n, &f)
                    })
                    .collect();
                let current = select_player(&states, None);
                let to_send = match current {
                    Some(p) => {
                        let (art, key) = memo.get(p.art_url.as_deref());
                        let mut snap = build_snapshot_keyed(
                            Some(&p.props),
                            Some(&p.playback),
                            Some(&p.timeline),
                            &p.friendly,
                            key,
                        );
                        decide_and_attach(
                            &mut gate,
                            &mut snap,
                            art,
                            key.map(str::to_string),
                            &mut last_art,
                        )
                        .send
                        .then_some(snap)
                    }
                    None => {
                        let snap = build_snapshot_keyed(None, None, None, "", None);
                        gate.decide(&snap, Instant::now()).send.then_some(snap)
                    }
                };
                if let Some(snap) = to_send {
                    if tx.send(snap).is_err() {
                        break;
                    }
                }
                // Each tick forks `busctl` (one ListNames plus one GetAll per player), so a
                // paused player is polled slower than a playing one and no player slowest.
                let playing = current.is_some_and(|p| p.playback.is_playing);
                std::thread::sleep(poll_interval(current.is_some().then_some(playing)));
            }
        })
        .expect("spawn mpris worker thread");
    rx
}

fn load_art(url: Option<&str>) -> Option<(Vec<u8>, &'static str)> {
    let bytes = std::fs::read(percent_decode(url?.strip_prefix("file://")?)).ok()?;
    if bytes.is_empty() || bytes.len() > 5 * 1024 * 1024 {
        return None;
    }
    let ext = sniff_art_ext(&bytes)?;
    Some((bytes, ext))
}

pub(crate) fn percent_decode(text: &str) -> String {
    let b = text.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        if b[i] == b'%' {
            if let Some(byte) = b
                .get(i + 1..i + 3)
                .and_then(|p| std::str::from_utf8(p).ok())
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busctl_unwrapping_and_names() {
        let s: Value = serde_json::from_str(r#"{"type":"s","data":"Spotify"}"#).unwrap();
        assert_eq!(unwrap_busctl(&s).as_str(), Some("Spotify"));
        assert_eq!(
            get_string(r#"{"type":"v","data":[{"type":"s","data":"Spotify"}]}"#).as_deref(),
            Some("Spotify")
        );
        assert_eq!(
            get_string(r#"{"type":"v","data":[{"type":"s","data":""}]}"#),
            None
        );
        assert_eq!(get_string("not json"), None);

        let list = r#"{"type":"as","data":[["org.freedesktop.DBus","org.mpris.MediaPlayer2.spotify","org.mpris.MediaPlayer2."]]}"#;
        assert_eq!(
            parse_bus_names(list).unwrap(),
            vec!["org.mpris.MediaPlayer2.spotify"]
        );
        assert!(parse_bus_names("garbage").is_err());
        assert_eq!(
            fallback_friendly_name("org.mpris.MediaPlayer2.firefox.instance_1_2"),
            "Firefox"
        );
        assert_eq!(fallback_friendly_name("org.mpris.MediaPlayer2.vlc"), "VLC");
    }

    #[test]
    fn parse_player_flat_wrapped_and_defaults() {
        let flat = r#"{"type":"a{sv}","data":[{"PlaybackStatus":{"type":"s","data":"Playing"},"LoopStatus":{"type":"s","data":"Track"},"Shuffle":{"type":"b","data":true},"Metadata":{"type":"a{sv}","data":{"mpris:trackid":{"type":"o","data":"/t/1"},"mpris:length":{"type":"x","data":354000000},"mpris:artUrl":{"type":"s","data":"file:///cov%20er.jpg"},"xesam:title":{"type":"s","data":"Bohemian Rhapsody"},"xesam:artist":{"type":"as","data":["Queen"]},"xesam:album":{"type":"s","data":"Opera"},"xesam:albumArtist":{"type":"as","data":["Queen"]},"xesam:trackNumber":{"type":"i","data":11}}},"Position":{"type":"x","data":60000000},"CanGoNext":{"type":"b","data":true},"CanSeek":{"type":"b","data":true}}]}"#;
        let d = get_all_dict(flat).unwrap();
        let p = parse_player(Some(&d), "org.mpris.MediaPlayer2.spotify", "Spotify");
        assert_eq!(
            (
                p.props.title.as_str(),
                p.props.artist.as_str(),
                p.props.album_title.as_str(),
                p.props.track_number
            ),
            ("Bohemian Rhapsody", "Queen", "Opera", Some(11))
        );
        assert_eq!(
            (p.playback.status, p.playback.shuffle, p.playback.repeat),
            (
                PlaybackStatus::Playing,
                Some(true),
                Some(AutoRepeatMode::Track)
            )
        );
        assert_eq!(
            (p.timeline.position_ms, p.timeline.duration_ms),
            (60_000, 354_000)
        );
        assert_eq!(
            (p.art_url.as_deref(), p.track_id.as_deref()),
            (Some("file:///cov%20er.jpg"), Some("/t/1"))
        );

        let wrapped = r#"{"type":"a{sv}","data":[{"PlaybackStatus":{"type":"s","data":"Paused"},"Metadata":{"type":"a{sv}","data":[{"xesam:title":{"type":"s","data":"Wrapped"},"xesam:artist":{"type":"as","data":[["Queen"]]},"mpris:length":{"type":"t","data":61000000}}]}}]}"#;
        let w = parse_player(
            get_all_dict(wrapped).as_ref(),
            "org.mpris.MediaPlayer2.x",
            "X",
        );
        assert_eq!(
            (
                w.props.title.as_str(),
                w.props.artist.as_str(),
                w.playback.status,
                w.timeline.duration_ms
            ),
            ("Wrapped", "Queen", PlaybackStatus::Paused, 61_000)
        );

        assert!(get_all_dict("[]").is_none() && get_all_dict("bad").is_none());
        let empty = parse_player(None, "org.mpris.MediaPlayer2.x", "X");
        assert_eq!(
            (empty.playback.status, empty.playback.is_playing),
            (PlaybackStatus::Closed, false)
        );
    }

    #[test]
    fn actions_selection_percent_decode_and_art() {
        for (k, want) in [
            ("play-pause", Some(MprisAction::PlayPause)),
            ("Play", Some(MprisAction::Play)),
            ("pause", Some(MprisAction::Pause)),
            ("next", Some(MprisAction::Next)),
            ("previous", Some(MprisAction::Previous)),
            ("prev", Some(MprisAction::Previous)),
            ("stop", Some(MprisAction::Stop)),
            ("seek", Some(MprisAction::Seek)),
            ("volume", None),
            ("", None),
        ] {
            assert_eq!(action_of(k), want);
        }
        let states: Vec<_> = [
            ("org.mpris.MediaPlayer2.vlc", "VLC", PlaybackStatus::Paused),
            (
                "org.mpris.MediaPlayer2.spotify",
                "Spotify",
                PlaybackStatus::Playing,
            ),
            (
                "org.mpris.MediaPlayer2.firefox.instance_1",
                "Firefox",
                PlaybackStatus::Paused,
            ),
        ]
        .into_iter()
        .map(|(b, f, st)| {
            let mut p = parse_player(None, b, f);
            (p.playback.status, p.playback.is_playing) = (st, st == PlaybackStatus::Playing);
            p
        })
        .collect();
        assert_eq!(select_player(&states, None).unwrap().friendly, "Spotify");
        assert_eq!(select_player(&states[..1], None).unwrap().friendly, "VLC");
        assert!(select_player(&[], None).is_none());
        assert_eq!(select_player(&states, Some("vlc")).unwrap().friendly, "VLC");
        assert_eq!(
            select_player(&states, Some("FIREFOX")).unwrap().friendly,
            "Firefox"
        );
        assert!(select_player(&states, Some("tidal")).is_none());

        assert_eq!(percent_decode("/u/cov%20er.jpg"), "/u/cov er.jpg");
        assert_eq!(
            (percent_decode("/50%"), percent_decode("/%zz")),
            ("/50%".into(), "/%zz".into())
        );

        assert_eq!(sniff_art_ext(b"plain text"), None);
        assert_eq!(sniff_art_ext(&[0xFF, 0xD8, 0xFF, 0]), Some("jpg"));
        assert_eq!(sniff_art_ext(&[0x89, b'P', b'N', b'G']), Some("png"));
        assert_eq!(sniff_art_ext(b"RIFF\0\0\0\0WEBPVP8 "), Some("webp"));

        let dir = tempfile::tempdir().unwrap();
        let (txt, png) = (dir.path().join("c.txt"), dir.path().join("c.bin"));
        std::fs::write(&txt, "not an image").unwrap();
        std::fs::write(&png, b"\x89PNG\r\n\x1a\nbody").unwrap();
        assert!(load_art(Some(&format!("file://{}", txt.display()))).is_none());
        let (bytes, ext) = load_art(Some(&format!("file://{}", png.display()))).unwrap();
        assert!(ext == "png" && bytes.starts_with(&[0x89, b'P', b'N', b'G']));
    }

    #[test]
    fn art_memo_rereads_on_url_or_file_change_and_never_caches_none() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b, late) = (
            dir.path().join("a.png"),
            dir.path().join("b.png"),
            dir.path().join("late.png"),
        );
        let (pa, pb, pa2) = (
            b"\x89PNG\r\n\x1a\nAAAA".to_vec(),
            b"\x89PNG\r\n\x1a\nBBBB".to_vec(),
            b"\x89PNG\r\n\x1a\nUPDATED-COVER".to_vec(),
        );
        std::fs::write(&a, &pa).unwrap();
        std::fs::write(&b, &pb).unwrap();
        let (ua, ub, ulate) = (
            format!("file://{}", a.display()),
            format!("file://{}", b.display()),
            format!("file://{}", late.display()),
        );
        let mut memo = ArtMemo::default();
        assert_eq!(memo.get(None), (None, None));

        // Missing file returns None and is NOT cached: creating it afterwards loads immediately.
        assert_eq!(memo.get(Some(&ulate)), (None, None));
        std::fs::write(&late, &pa).unwrap();
        assert_eq!(memo.get(Some(&ulate)).0.unwrap().0, pa);

        let (art, digest) = memo.get(Some(&ua));
        assert_eq!(
            (art.unwrap().0.as_slice(), art.unwrap().1),
            (pa.as_slice(), "png")
        );
        let digest = digest.unwrap().to_string();
        assert_eq!(digest, art_digest(&pa));

        // Unchanged URL + stamp hits memo.
        let (art, again) = memo.get(Some(&ua));
        assert_eq!(
            (art.unwrap().0.as_slice(), again),
            (pa.as_slice(), Some(digest.as_str()))
        );

        // Player overwrites the same path with a new cover: stamp changes, so memo reloads.
        std::fs::write(&a, &pa2).unwrap();
        let (art, d2) = memo.get(Some(&ua));
        assert_eq!(art.unwrap().0, pa2);
        assert_eq!(d2, Some(art_digest(&pa2).as_str()));

        // Deleting the file clears memo cleanly; switching URLs works as expected.
        std::fs::remove_file(&a).unwrap();
        assert_eq!(memo.get(Some(&ua)), (None, None));
        assert_eq!(memo.get(Some(&ub)).0.unwrap().0, pb);
        assert_eq!(memo.get(None), (None, None));
    }

    #[test]
    fn names_cache_pruning_drops_vanished_bus_names() {
        let mut cache: HashMap<String, String> = [
            ("org.mpris.MediaPlayer2.spotify", "Spotify"),
            ("org.mpris.MediaPlayer2.firefox.instance_1", "Firefox"),
            ("org.mpris.MediaPlayer2.vlc", "VLC"),
        ]
        .into_iter()
        .map(|(k, v)| (k.into(), v.into()))
        .collect();
        let keep = [
            "org.mpris.MediaPlayer2.spotify",
            "org.mpris.MediaPlayer2.vlc",
        ]
        .map(String::from);
        prune_names_cache(&mut cache, &keep);
        assert_eq!(cache.len(), 2, "{cache:?}");
        assert_eq!(cache.get("org.mpris.MediaPlayer2.firefox.instance_1"), None);
        let before = cache.clone();
        prune_names_cache(&mut cache, &keep);
        assert_eq!(cache, before, "pruning with every name present is a no-op");

        prune_names_cache(&mut cache, &[]);
        assert!(cache.is_empty());
    }
}
