//! Windows SMTC media transport controls.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use serde_json::Value;
use windows::core::{PCWSTR, PWSTR};
use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as SessionManager,
    GlobalSystemMediaTransportControlsSessionMediaProperties as MediaProps,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as WinStatus,
};
use windows::Media::MediaPlaybackAutoRepeatMode as WinRepeat;
use windows::Storage::Streams::DataReader;
use windows::Win32::Foundation::WIN32_ERROR;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    REG_SZ,
};

use super::{
    art_digest, aumid_to_friendly_name, build_snapshot_keyed, decide_and_attach, poll_interval,
    sniff_art_ext, AutoRepeatMode, MediaProperties, PlaybackInfo, PlaybackStatus, PushGate,
    TimelineProperties,
};
use crate::{OsError, Result};

static WAKER: OnceLock<Arc<Waker>> = OnceLock::new();
fn global_waker() -> Arc<Waker> {
    WAKER.get_or_init(|| Arc::new(Waker::default())).clone()
}

#[derive(Default)]
struct Waker {
    mutex: Mutex<bool>,
    condvar: Condvar,
}

impl Waker {
    fn wake(&self) {
        *self.mutex.lock().unwrap() = true;
        self.condvar.notify_all();
    }
    fn wait_timeout(&self, timeout: Duration) -> bool {
        let mut trig = self.mutex.lock().unwrap();
        if *trig {
            *trig = false;
            return true;
        }
        let (mut g, res) = self.condvar.wait_timeout(trig, timeout).unwrap();
        let woken = !res.timed_out() || *g;
        *g = false;
        woken
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub(crate) fn lookup_registry_display_name(aumid: &str) -> Option<String> {
    let subkey = wide("Software\\Classes\\AppUserModelId");
    let mut root = HKEY::default();
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_READ,
            &mut root,
        )
    } != WIN32_ERROR(0)
    {
        return None;
    }
    let aumid_l = aumid.to_lowercase();
    let val_name = wide("DisplayName");
    let (mut idx, mut name_buf, mut found) = (0u32, [0u16; 260], None);
    loop {
        let mut len = name_buf.len() as u32;
        if unsafe {
            RegEnumKeyExW(
                root,
                idx,
                PWSTR(name_buf.as_mut_ptr()),
                &mut len,
                None,
                PWSTR::null(),
                None,
                None,
            )
        } != WIN32_ERROR(0)
        {
            break;
        }
        idx += 1;
        let sub = String::from_utf16_lossy(&name_buf[..len as usize]);
        let sub_l = sub.to_lowercase();
        if !sub_l.contains(&aumid_l) && !aumid_l.contains(&sub_l) {
            continue;
        }
        let mut sub_key = HKEY::default();
        if unsafe { RegOpenKeyExW(root, PCWSTR(wide(&sub).as_ptr()), 0, KEY_READ, &mut sub_key) }
            != WIN32_ERROR(0)
        {
            continue;
        }
        let (mut ty, mut data, mut size) = (REG_SZ, [0u16; 260], 520u32);
        let q = unsafe {
            RegQueryValueExW(
                sub_key,
                PCWSTR(val_name.as_ptr()),
                None,
                Some(&mut ty),
                Some(data.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        unsafe {
            let _ = RegCloseKey(sub_key);
        }
        if q == WIN32_ERROR(0) && size > 2 {
            let s = String::from_utf16_lossy(&data[..(size as usize / 2).saturating_sub(1)])
                .trim()
                .to_string();
            if !s.is_empty() {
                found = Some(s);
                break;
            }
        }
    }
    unsafe {
        let _ = RegCloseKey(root);
    }
    found
}

fn init_mta() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

fn get_manager() -> Result<SessionManager> {
    init_mta();
    SessionManager::RequestAsync()
        .map_err(|e| OsError::Failed(format!("request smtc manager: {e}")))?
        .get()
        .map_err(|e| OsError::Failed(format!("get smtc manager: {e}")))
}

fn read_thumbnail(p: &MediaProps) -> Option<(Vec<u8>, &'static str)> {
    let stream = p.Thumbnail().ok()?.OpenReadAsync().ok()?.get().ok()?;
    let size = stream.Size().ok()?;
    if size == 0 || size > 5 * 1024 * 1024 {
        return None;
    }
    let reader = DataReader::CreateDataReader(&stream).ok()?;
    reader.LoadAsync(size as u32).ok()?.get().ok()?;
    let mut bytes = vec![0u8; size as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    let ext = sniff_art_ext(&bytes).unwrap_or("jpg");
    Some((bytes, ext))
}

fn read_media_properties(s: &Session) -> (MediaProperties, Option<(Vec<u8>, &'static str)>) {
    let Ok(p) = s.TryGetMediaPropertiesAsync().and_then(|op| op.get()) else {
        return (MediaProperties::default(), None);
    };
    let props = MediaProperties {
        title: p.Title().map(|s| s.to_string()).unwrap_or_default(),
        artist: p.Artist().map(|s| s.to_string()).unwrap_or_default(),
        album_title: p.AlbumTitle().map(|s| s.to_string()).unwrap_or_default(),
        album_artist: p.AlbumArtist().map(|s| s.to_string()).unwrap_or_default(),
        track_number: p.TrackNumber().ok(),
        genres: Vec::new(),
    };
    (props, read_thumbnail(&p))
}

fn read_playback_info(s: &Session) -> PlaybackInfo {
    let Ok(p) = s.GetPlaybackInfo() else {
        return PlaybackInfo::default();
    };
    let status = match p.PlaybackStatus() {
        Ok(WinStatus::Playing) => PlaybackStatus::Playing,
        Ok(WinStatus::Paused) => PlaybackStatus::Paused,
        Ok(WinStatus::Stopped) => PlaybackStatus::Stopped,
        Ok(WinStatus::Changing) => PlaybackStatus::Changing,
        Ok(WinStatus::Opened) => PlaybackStatus::Opened,
        _ => PlaybackStatus::Closed,
    };
    let c = p.Controls().ok();
    PlaybackInfo {
        status,
        is_playing: status == PlaybackStatus::Playing,
        shuffle: p.IsShuffleActive().ok().and_then(|r| r.GetBoolean().ok()),
        repeat: p.AutoRepeatMode().ok().map(|r| match r.Value() {
            Ok(WinRepeat::Track) => AutoRepeatMode::Track,
            Ok(WinRepeat::List) => AutoRepeatMode::List,
            _ => AutoRepeatMode::None,
        }),
        can_play: c
            .as_ref()
            .and_then(|c| c.IsPlayEnabled().ok())
            .unwrap_or(false),
        can_pause: c
            .as_ref()
            .and_then(|c| c.IsPauseEnabled().ok())
            .unwrap_or(false),
        can_skip_next: c
            .as_ref()
            .and_then(|c| c.IsNextEnabled().ok())
            .unwrap_or(false),
        can_skip_prev: c
            .as_ref()
            .and_then(|c| c.IsPreviousEnabled().ok())
            .unwrap_or(false),
        can_stop: c
            .as_ref()
            .and_then(|c| c.IsStopEnabled().ok())
            .unwrap_or(false),
        can_seek: c
            .as_ref()
            .and_then(|c| c.IsPlaybackPositionEnabled().ok())
            .unwrap_or(false),
    }
}

fn read_timeline(s: &Session) -> TimelineProperties {
    let Ok(t) = s.GetTimelineProperties() else {
        return TimelineProperties::default();
    };
    let ms = |d: i64| (d.max(0) / 10_000) as u64;
    let start = t.StartTime().map(|x| x.Duration).unwrap_or(0);
    TimelineProperties {
        position_ms: t.Position().map(|x| ms(x.Duration)).unwrap_or(0),
        duration_ms: t.EndTime().map(|e| ms(e.Duration - start)).unwrap_or(0),
        min_seek_ms: t.MinSeekTime().map(|x| ms(x.Duration)).unwrap_or(0),
        max_seek_ms: t.MaxSeekTime().map(|x| ms(x.Duration)).unwrap_or(0),
    }
}

fn all_sessions(mgr: &SessionManager) -> Vec<Session> {
    let Ok(list) = mgr.GetSessions() else {
        return Vec::new();
    };
    (0..list.Size().unwrap_or(0))
        .filter_map(|i| list.GetAt(i).ok())
        .collect()
}

fn find_matching_session(mgr: &SessionManager, target_app: Option<&str>) -> Option<Session> {
    if let Some(pat) = target_app
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
    {
        return all_sessions(mgr).into_iter().find(|s| {
            s.SourceAppUserModelId().ok().is_some_and(|a| {
                let raw = a.to_string();
                raw.to_lowercase().contains(&pat)
                    || aumid_to_friendly_name(&raw).to_lowercase().contains(&pat)
            })
        });
    }
    mgr.GetCurrentSession().ok()
}

pub(crate) fn control(target_app: Option<&str>, action: &str, slider: Option<f64>) -> Result<bool> {
    let mgr = get_manager()?;
    let s = find_matching_session(&mgr, target_app)
        .ok_or_else(|| OsError::Failed("no active media session found".into()))?;
    let act = action.trim().to_lowercase();
    let op = match act.as_str() {
        "play-pause" => s.TryTogglePlayPauseAsync(),
        "play" => s.TryPlayAsync(),
        "pause" => s.TryPauseAsync(),
        "next" => s.TrySkipNextAsync(),
        "previous" | "prev" => s.TrySkipPreviousAsync(),
        "stop" => s.TryStopAsync(),
        "seek" => {
            let tl = s
                .GetTimelineProperties()
                .map_err(|e| OsError::Failed(format!("get timeline: {e}")))?;
            let start = tl.StartTime().map(|x| x.Duration).unwrap_or(0);
            let dur = (tl.EndTime().map(|x| x.Duration).unwrap_or(0) - start).max(0);
            let pos = start + (dur as f64 * slider.unwrap_or(0.0).clamp(0.0, 1.0)) as i64;
            s.TryChangePlaybackPositionAsync(pos)
        }
        other => {
            return Err(OsError::Failed(format!(
                "unsupported media action: {other}"
            )))
        }
    };
    let res = op
        .map_err(|e| OsError::Failed(format!("{act}: {e}")))?
        .get()
        .unwrap_or(false);
    global_waker().wake();
    Ok(res)
}

pub(crate) fn list_sessions() -> Result<Vec<String>> {
    let mut names = Vec::new();
    for s in all_sessions(&get_manager()?) {
        if let Ok(aumid) = s.SourceAppUserModelId() {
            let friendly = aumid_to_friendly_name(&aumid.to_string());
            if !friendly.is_empty() && !names.contains(&friendly) {
                names.push(friendly);
            }
        }
    }
    Ok(names)
}

fn wake_handler<S, A>(waker: &Arc<Waker>, flag: &Arc<AtomicBool>) -> TypedEventHandler<S, A>
where
    S: windows::core::RuntimeType + 'static,
    A: windows::core::RuntimeType + 'static,
{
    let (w, f) = (waker.clone(), flag.clone());
    TypedEventHandler::new(move |_, _| {
        f.store(true, Ordering::Release);
        w.wake();
        Ok(())
    })
}

pub(crate) fn spawn_push(
    consumers: Arc<dyn Fn() -> usize + Send + Sync + 'static>,
) -> tokio::sync::mpsc::UnboundedReceiver<Value> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let waker = global_waker();
    let (props_evt, other_evt) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );

    std::thread::Builder::new()
        .name("smtc-push".into())
        .spawn(move || {
            let mgr = match get_manager() {
                Ok(m) => m,
                Err(e) => {
                    tracing::warn!(error = %e, "failed to get SMTC session manager");
                    return;
                }
            };
            let _ = mgr.SessionsChanged(&wake_handler(&waker, &props_evt));
            let _ = mgr.CurrentSessionChanged(&wake_handler(&waker, &props_evt));

            let (mut last_id, mut app_name) = (String::new(), String::new());
            let (mut gate, mut last_art, mut follow_up) = (PushGate::default(), None, false);

            loop {
                if follow_up {
                    follow_up = false;
                    waker.wait_timeout(Duration::from_millis(400));
                }
                if consumers() == 0 {
                    waker.wait_timeout(Duration::from_secs(5));
                    continue;
                }
                let props_fired = props_evt.swap(false, Ordering::AcqRel);
                other_evt.store(false, Ordering::Release);

                let session = mgr.GetCurrentSession().ok();
                let cur_id = session
                    .as_ref()
                    .and_then(|s| s.SourceAppUserModelId().ok())
                    .map(|h| h.to_string())
                    .unwrap_or_default();
                let session_changed = cur_id != last_id;
                if session_changed {
                    last_id = cur_id.clone();
                    app_name = aumid_to_friendly_name(&cur_id);
                    if let Some(s) = &session {
                        let _ = s.MediaPropertiesChanged(&wake_handler(&waker, &props_evt));
                        let _ = s.PlaybackInfoChanged(&wake_handler(&waker, &other_evt));
                        let _ = s.TimelinePropertiesChanged(&wake_handler(&waker, &other_evt));
                    }
                }
                let (props, pb, tl, art) = match &session {
                    Some(s) => {
                        let (p, art) = read_media_properties(s);
                        (
                            Some(p),
                            Some(read_playback_info(s)),
                            Some(read_timeline(s)),
                            art,
                        )
                    }
                    None => (None, None, None, None),
                };
                let art_key = art.as_ref().map(|(b, _)| art_digest(b));
                let mut snap = build_snapshot_keyed(
                    props.as_ref(),
                    pb.as_ref(),
                    tl.as_ref(),
                    &app_name,
                    art_key.as_deref(),
                );
                let d =
                    decide_and_attach(&mut gate, &mut snap, art.as_ref(), art_key, &mut last_art);
                if d.send && tx.send(snap).is_err() {
                    break;
                }
                waker.wait_timeout(poll_interval(session.is_some()));
                // Re-poll once after 400ms on track/session changes to catch late-published art.
                follow_up = (props_fired || session_changed) && d.identity_changed;
            }
        })
        .expect("spawn smtc worker thread");
    rx
}
