//! Spotify playback snapshot builder and adaptive poller thread.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::client::Spotify;
use crate::{jbool, jstr, pstr, pu64, SpotifyError};

const PLAYING_POLL: Duration = Duration::from_secs(3);
const PAUSED_POLL: Duration = Duration::from_secs(20);
const IDLE_POLL: Duration = Duration::from_secs(5);
const FAST_REPOLL: Duration = Duration::from_millis(300);
const TRACK_END_MARGIN: Duration = Duration::from_millis(250);
const NEEDS_LOGIN_POLL: Duration = Duration::from_secs(30);
const TRANSIENT_RETRY: Duration = Duration::from_secs(5);
const PAUSE_POLL_CAP: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthState {
    Ok,
    NeedsLogin,
}

impl AuthState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::NeedsLogin => "needs-login",
        }
    }
}

fn on_off(on: bool) -> &'static str {
    if on {
        "ON"
    } else {
        "OFF"
    }
}
fn vol_lvl(pct: u32) -> String {
    format!("{:.2}", f64::from(pct.min(100)) / 100.0)
}

fn art_url(player: &Value) -> String {
    let imgs = player
        .pointer("/item/album/images")
        .and_then(Value::as_array);
    imgs.into_iter()
        .flatten()
        .filter_map(|i| {
            let u = jstr(i, "url").filter(|s| !s.is_empty())?;
            let d = i
                .get("width")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                .abs_diff(300);
            Some((d, u))
        })
        .min_by_key(|(d, _)| *d)
        .map_or_else(String::new, |(_, u)| u.into())
}

fn now_playing(player: Option<&Value>, auth: AuthState) -> Value {
    if auth == AuthState::NeedsLogin {
        let h = pulpit_i18n::spotify_login_hint();
        return json!({"title": "Spotify", "rows": [{"label": "Status", "value": h}], "compact": h, "summary": h});
    }
    let mut payload = json!({"title": "Spotify", "provider": "spotify", "compact": "", "summary": "", "rows": []});
    let (mut rows, mut track, mut artist) = (Vec::new(), String::new(), String::new());
    if let Some(p) = player {
        track = pstr(p, "/item/name").into();
        artist = p
            .pointer("/item/artists")
            .and_then(Value::as_array)
            .map(|l| {
                l.iter()
                    .filter_map(|a| jstr(a, "name"))
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        for (lbl, val) in [
            ("Track", track.as_str()),
            ("Artist", &artist),
            ("Album", pstr(p, "/item/album/name")),
            ("Device", pstr(p, "/device/name")),
        ] {
            if !val.is_empty() {
                rows.push(json!({"label": lbl, "value": val}));
            }
        }
        if let (Some(pos), Some(dur)) = (pu64(p, "/progress_ms"), pu64(p, "/item/duration_ms")) {
            payload["progress"] =
                json!({"position_ms": pos, "duration_ms": dur, "playing": jbool(p, "is_playing")});
        }
    }
    let summary = if rows.is_empty() {
        let idle = pulpit_i18n::spotify_idle();
        rows.push(json!({"label": "Status", "value": idle}));
        idle.to_string()
    } else if artist.is_empty() {
        track
    } else {
        format!("{track} \u{2014} {artist}")
    };
    payload["rows"] = Value::Array(rows);
    payload["compact"] = json!(summary);
    payload["summary"] = json!(summary);
    payload
}

pub fn build_snapshot(
    player: Option<&Value>,
    liked: Option<bool>,
    auth: AuthState,
    last_vol: Option<u32>,
) -> Value {
    let p = (auth == AuthState::Ok).then_some(player).flatten();
    let playing = p.is_some_and(|x| jbool(x, "is_playing"));
    let shuffle = p.is_some_and(|x| jbool(x, "shuffle_state"));
    let repeat = p.and_then(|x| jstr(x, "repeat_state")).unwrap_or("off");
    let vol = p
        .and_then(|x| pu64(x, "/device/volume_percent"))
        .map(|v| v.min(100) as u32)
        .or(last_vol)
        .unwrap_or(100);
    let progress = match (
        p.and_then(|x| pu64(x, "/progress_ms")),
        p.and_then(|x| pu64(x, "/item/duration_ms")),
    ) {
        (Some(pos), Some(dur)) if dur > 0 => {
            format!("{:.3}", (pos as f64 / dur as f64).clamp(0.0, 1.0))
        }
        _ => "0.000".into(),
    };
    json!({
        "spotify-playing": on_off(playing), "spotify-shuffle": on_off(shuffle),
        "spotify-repeat": repeat, "spotify-repeat-on": on_off(repeat != "off"),
        "spotify-liked": on_off(auth == AuthState::Ok && liked.unwrap_or(false)),
        "spotify-volume": vol.to_string(), "spotify-volume-level": vol_lvl(vol),
        "spotify-progress": progress, "spotify-device": p.map(|x| pstr(x, "/device/name")).unwrap_or_default(),
        "spotify-auth": auth.as_str(), "spotify-art-url": p.map(art_url).unwrap_or_default(),
        "spotify-now-playing": now_playing(p, auth),
    })
}

pub fn spawn_push(
    spotify: Spotify,
    consumers: Arc<dyn Fn() -> usize + Send + Sync + 'static>,
) -> tokio::sync::mpsc::UnboundedReceiver<Value> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    std::thread::Builder::new()
        .name("spotify-push".into())
        .spawn(move || poll_loop(&tx, &spotify, consumers))
        .expect("spawn spotify poller thread");
    rx
}

fn poll_loop(
    tx: &tokio::sync::mpsc::UnboundedSender<Value>,
    spotify: &Spotify,
    consumers: Arc<dyn Fn() -> usize + Send + Sync>,
) {
    let wake = spotify.wake();
    let (mut liked, mut last_vol, mut last_track) = (None, None, None);
    loop {
        if consumers() == 0 {
            wake.sleep_until(Instant::now() + IDLE_POLL);
            continue;
        }
        let (auth, player) = match spotify.player() {
            Ok(found) => (AuthState::Ok, found),
            Err(SpotifyError::NeedsLogin) => (AuthState::NeedsLogin, None),
            Err(SpotifyError::RateLimited {
                retry_after_secs: s,
            }) => {
                wake.sleep_until(
                    Instant::now() + Duration::from_secs(s as u64 + 1).min(PAUSE_POLL_CAP),
                );
                continue;
            }
            Err(_) => {
                if wake.sleep_until(Instant::now() + TRANSIENT_RETRY) {
                    std::thread::sleep(FAST_REPOLL);
                }
                continue;
            }
        };
        if auth == AuthState::Ok {
            let track = player
                .as_ref()
                .and_then(|p| p.pointer("/item/uri")?.as_str().map(str::to_string));
            if track != last_track {
                spotify.mark_liked_dirty();
                last_track = track;
            }
            if spotify.take_liked_dirty() {
                liked = last_track
                    .as_deref()
                    .and_then(|u| spotify.library_contains(u).ok());
            }
        }
        let snap = build_snapshot(player.as_ref(), liked, auth, last_vol);
        if let Some(v) = player
            .as_ref()
            .and_then(|p| pu64(p, "/device/volume_percent"))
        {
            last_vol = Some(v.min(100) as u32);
        }
        if tx.send(snap).is_err() {
            return;
        }
        let wait = if auth == AuthState::NeedsLogin {
            NEEDS_LOGIN_POLL
        } else {
            next_deadline(player.as_ref())
        };
        if wake.sleep_until(Instant::now() + wait) {
            std::thread::sleep(FAST_REPOLL);
        }
    }
}

fn next_deadline(player: Option<&Value>) -> Duration {
    let Some(p) = player.filter(|p| jbool(p, "is_playing")) else {
        return PAUSED_POLL;
    };
    if let (Some(pos), Some(dur)) = (pu64(p, "/progress_ms"), pu64(p, "/item/duration_ms")) {
        let end = Duration::from_millis(dur.saturating_sub(pos)) + TRACK_END_MARGIN;
        if end < PLAYING_POLL {
            return end;
        }
    }
    PLAYING_POLL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{FakeTransport, HttpResponse};
    use crate::SpotifyConfig;

    static GUARD: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn sample() -> Value {
        json!({
            "device": {"id":"d1","name":"Kitchen","volume_percent":55,"is_active":true},
            "shuffle_state": true, "repeat_state": "context", "is_playing": true, "progress_ms": 61234,
            "item": {
                "uri": "spotify:track:abc", "name": "Song", "duration_ms": 201000,
                "artists": [{"name":"A"},{"name":"B"}],
                "album": {"name":"Best","images":[{"url":"https://i/640","width":640},{"url":"https://i/300","width":300}]}
            }
        })
    }

    fn handle(logged_in: bool) -> (Spotify, Arc<FakeTransport>, tempfile::TempDir) {
        let (dir, fake) = (tempfile::tempdir().unwrap(), Arc::new(FakeTransport::new()));
        let cfg = SpotifyConfig {
            client_id: "cid".into(),
            access_token: if logged_in {
                "AT".into()
            } else {
                String::new()
            },
            refresh_token: logged_in.then(|| "RT".into()),
            expires_at: logged_in.then(|| crate::auth::now_unix() + 3600),
            user: None,
            product: None,
        };
        (
            Spotify::with_transport(cfg, dir.path().join("s.json"), Box::new(fake.clone())),
            fake,
            dir,
        )
    }

    fn recv(rx: &mut tokio::sync::mpsc::UnboundedReceiver<Value>, ms: u64) -> Option<Value> {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            if let Ok(v) = rx.try_recv() {
                return Some(v);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        None
    }

    #[test]
    fn snapshot_keys_locales_and_cadence() {
        let _g = GUARD.lock().unwrap_or_else(|e| e.into_inner());
        let p = sample();
        let snap = build_snapshot(Some(&p), Some(true), AuthState::Ok, None);
        let mut keys: Vec<_> = snap
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        let exp: Vec<_> = "spotify-art-url spotify-auth spotify-device spotify-liked spotify-now-playing spotify-playing spotify-progress spotify-repeat spotify-repeat-on spotify-shuffle spotify-volume spotify-volume-level".split(' ').collect();
        assert_eq!(keys, exp);
        assert_eq!(
            (
                &snap["spotify-playing"],
                &snap["spotify-volume-level"],
                &snap["spotify-progress"],
                &snap["spotify-art-url"],
                &snap["spotify-now-playing"]["compact"]
            ),
            (
                &json!("ON"),
                &json!("0.55"),
                &json!("0.305"),
                &json!("https://i/300"),
                &json!("Song \u{2014} A, B")
            )
        );
        assert_eq!(
            (vol_lvl(0), vol_lvl(7), vol_lvl(250)),
            ("0.00".into(), "0.07".into(), "1.00".into())
        );

        for (loc, idle_t, login_t) in [
            (
                "pl",
                "Nic nie jest odtwarzane",
                "Zaloguj się w ustawieniach Pulpita",
            ),
            ("en", "Nothing is playing", "Log in via Pulpit settings"),
        ] {
            pulpit_i18n::set_locale(loc);
            assert_eq!(
                build_snapshot(None, None, AuthState::Ok, Some(42))["spotify-now-playing"]
                    ["compact"],
                idle_t
            );
            let l = build_snapshot(None, None, AuthState::NeedsLogin, Some(30));
            assert!(
                l["spotify-auth"] == "needs-login"
                    && l["spotify-volume-level"] == "0.30"
                    && l["spotify-now-playing"]["compact"] == login_t
            );
        }
        pulpit_i18n::reset_locale();

        let mut ad = sample();
        (ad["item"], ad["device"]["name"]) = (Value::Null, Value::Null);
        assert_eq!(
            build_snapshot(Some(&ad), None, AuthState::Ok, None)["spotify-now-playing"]["compact"],
            "Nothing is playing"
        );
        let near_end =
            json!({"is_playing":true,"progress_ms":199_000,"item":{"duration_ms":200_000}});
        assert_eq!(
            (
                next_deadline(Some(&p)),
                next_deadline(Some(&near_end)),
                next_deadline(None)
            ),
            (PLAYING_POLL, Duration::from_millis(1250), PAUSED_POLL)
        );

        let w = crate::client::Wake::default();
        let w2 = w.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            w2.signal();
        });
        assert!(
            w.sleep_until(Instant::now() + Duration::from_secs(5))
                && !w.sleep_until(Instant::now() + Duration::from_millis(10))
        );
    }

    #[test]
    fn poller_idle_login_contains_wake_rate_limit_and_recovery() {
        let (sp, f, _d) = handle(true);
        let mut rx = spawn_push(sp, Arc::new(|| 0));
        assert!(recv(&mut rx, 100).is_none() && f.requests().is_empty());

        let (sp, f, _d) = handle(false);
        let mut rx = spawn_push(sp, Arc::new(|| 1));
        assert!(
            recv(&mut rx, 5000).unwrap()["spotify-auth"] == "needs-login"
                && f.requests().is_empty()
        );

        let (sp, f, _d) = handle(true);
        f.push_json(200, sample()).push_json(200, json!([true]));
        let w = sp.wake();
        let mut rx = spawn_push(sp, Arc::new(|| 2));
        let first = recv(&mut rx, 5000).unwrap();
        assert!(first["spotify-playing"] == "ON" && first["spotify-liked"] == "ON");
        w.signal();
        assert!(recv(&mut rx, 900).is_none());
        f.push_json(200, sample());
        w.signal();
        assert!(recv(&mut rx, 5000).unwrap() == first && f.requests().len() == 4);

        let (sp, f, _d) = handle(true);
        let r204 = HttpResponse {
            status: 204,
            headers: vec![],
            body: vec![],
        };
        f.push(HttpResponse {
            status: 429,
            headers: vec![("Retry-After".into(), "0".into())],
            body: vec![],
        })
        .push(r204.clone())
        .push(r204);
        let w = sp.wake();
        let mut rx = spawn_push(sp, Arc::new(|| 1));
        assert!(
            recv(&mut rx, 400).is_none()
                && recv(&mut rx, 5000).unwrap()["spotify-playing"] == "OFF"
        );
        drop(rx);
        w.signal();
        std::thread::sleep(Duration::from_millis(700));
        assert_eq!(f.requests().len(), 3);
    }
}
