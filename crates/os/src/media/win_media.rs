//! Windows SMTC media transport controls.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;
use windows::core::{PCWSTR, PWSTR};
use windows::Foundation::{EventRegistrationToken, TypedEventHandler};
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
    TimelineProperties, POSITION_HEARTBEAT,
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

/// Cover art bytes plus the sniffed file extension.
type CoverArt = (Vec<u8>, &'static str);

fn read_thumbnail(p: &MediaProps) -> Option<CoverArt> {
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

/// `None` when WinRT refused the read, so the caller leaves the slot empty and retries on
/// the next pass rather than caching the failure.
fn read_media_properties(s: &Session) -> Option<(MediaProperties, Option<CoverArt>)> {
    let p = s
        .TryGetMediaPropertiesAsync()
        .and_then(|op| op.get())
        .ok()?;
    let props = MediaProperties {
        title: p.Title().map(|s| s.to_string()).unwrap_or_default(),
        artist: p.Artist().map(|s| s.to_string()).unwrap_or_default(),
        album_title: p.AlbumTitle().map(|s| s.to_string()).unwrap_or_default(),
        album_artist: p.AlbumArtist().map(|s| s.to_string()).unwrap_or_default(),
        track_number: p.TrackNumber().ok(),
        genres: Vec::new(),
    };
    Some((props, read_thumbnail(&p)))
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

/// Handler that wakes the push loop and, when `flag` is given, marks a media-properties
/// change so the next pass re-reads the (expensive) properties and thumbnail.
fn wake_handler<S, A>(waker: &Arc<Waker>, flag: Option<&Arc<AtomicBool>>) -> TypedEventHandler<S, A>
where
    S: windows::core::RuntimeType + 'static,
    A: windows::core::RuntimeType + 'static,
{
    let (w, f) = (waker.clone(), flag.cloned());
    TypedEventHandler::new(move |_, _| {
        if let Some(f) = &f {
            f.store(true, Ordering::Release);
        }
        w.wake();
        Ok(())
    })
}

/// Wait between passes over the active session. The WinRT events above wake the waker on
/// every track / play / pause / seek change, so the periodic wake only backs up the
/// position heartbeat: half a heartbeat while playing, the no-session cadence otherwise.
fn push_wait(playing: bool) -> Duration {
    if playing {
        POSITION_HEARTBEAT / 2
    } else {
        poll_interval(None)
    }
}

/// Event subscriptions on the active session, kept so they can be revoked before the next
/// session is subscribed: alternating players would otherwise pile up handlers that keep
/// waking the loop for sessions nobody is watching.
struct SessionSubs {
    session: Session,
    props: Option<EventRegistrationToken>,
    playback: Option<EventRegistrationToken>,
    timeline: Option<EventRegistrationToken>,
}

impl SessionSubs {
    fn revoke(self) {
        let s = &self.session;
        if let Some(t) = self.props {
            let _ = s.RemoveMediaPropertiesChanged(t);
        }
        if let Some(t) = self.playback {
            let _ = s.RemovePlaybackInfoChanged(t);
        }
        if let Some(t) = self.timeline {
            let _ = s.RemoveTimelinePropertiesChanged(t);
        }
    }
}

#[derive(Default)]
struct ActiveSession {
    id: String,
    subs: Option<SessionSubs>,
}

impl ActiveSession {
    /// Make `session` (named by `id`) the active one, revoking the previous handlers first.
    fn switch(
        &mut self,
        id: &str,
        session: Option<&Session>,
        waker: &Arc<Waker>,
        props_evt: &Arc<AtomicBool>,
    ) {
        if let Some(subs) = self.subs.take() {
            subs.revoke();
        }
        self.id = id.to_string();
        self.subs = session.map(|s| SessionSubs {
            session: s.clone(),
            props: s
                .MediaPropertiesChanged(&wake_handler(waker, Some(props_evt)))
                .ok(),
            playback: s.PlaybackInfoChanged(&wake_handler(waker, None)).ok(),
            timeline: s.TimelinePropertiesChanged(&wake_handler(waker, None)).ok(),
        });
    }
}

/// Properties and thumbnail the active session last published, reused until WinRT reports
/// a change: `read_media_properties` streams up to 5 MiB of album art over async IPC and
/// hashes it, far too expensive for every pass.
#[derive(Default)]
struct PropsSlot {
    props: Option<MediaProperties>,
    art: Option<CoverArt>,
    art_key: Option<String>,
}

impl PropsSlot {
    /// Fill the slot from `s`; a refused read empties it instead so the next pass retries
    /// rather than serving the previous track until WinRT fires another event.
    fn refill(&mut self, s: &Session) {
        match read_media_properties(s) {
            Some((props, art)) => {
                self.art_key = art.as_ref().map(|(b, _)| art_digest(b));
                self.art = art;
                self.props = Some(props);
            }
            None => *self = Self::default(),
        }
    }
}

pub(crate) fn spawn_push(
    consumers: Arc<dyn Fn() -> usize + Send + Sync + 'static>,
) -> tokio::sync::mpsc::UnboundedReceiver<Value> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let (waker, props_evt, sessions_evt) = (
        global_waker(),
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
            let _ = mgr.SessionsChanged(&wake_handler(&waker, Some(&sessions_evt)));
            let _ = mgr.CurrentSessionChanged(&wake_handler(&waker, Some(&sessions_evt)));

            let (mut active, mut slot, mut app_name) = (
                ActiveSession::default(),
                PropsSlot::default(),
                String::new(),
            );
            let (mut gate, mut last_art, mut follow_up) = (PushGate::default(), None, false);
            let mut last_refill: Option<Instant> = None;

            loop {
                let follow_up_now = follow_up;
                if follow_up {
                    follow_up = false;
                    waker.wait_timeout(Duration::from_millis(400));
                }
                if consumers() == 0 {
                    waker.wait_timeout(Duration::from_secs(5));
                    // Events raised while nobody listens are not replayed, and a player may
                    // restart under the same AUMID while idle: drop handlers and cache so
                    // the first pass after a consumer returns re-subscribes and re-reads.
                    active.switch("", None, &waker, &props_evt);
                    slot = PropsSlot::default();
                    last_refill = None;
                    continue;
                }
                let props_fired = props_evt.swap(false, Ordering::AcqRel);
                let sessions_fired = sessions_evt.swap(false, Ordering::AcqRel);

                let session = mgr.GetCurrentSession().ok();
                let cur_id = session
                    .as_ref()
                    .and_then(|s| s.SourceAppUserModelId().ok())
                    .map(|h| h.to_string())
                    .unwrap_or_default();
                let session_changed = cur_id != active.id || sessions_fired;
                if session_changed {
                    app_name = aumid_to_friendly_name(&cur_id);
                    active.switch(&cur_id, session.as_ref(), &waker, &props_evt);
                    slot = PropsSlot::default();
                    last_refill = None;
                }

                let (props, pb, tl) = match &session {
                    Some(s) => {
                        let stale = last_refill.is_none_or(|t| t.elapsed() >= POSITION_HEARTBEAT);
                        if props_fired
                            || session_changed
                            || follow_up_now
                            || slot.props.is_none()
                            || stale
                        {
                            slot.refill(s);
                            last_refill = slot.props.as_ref().map(|_| Instant::now());
                        }
                        (
                            slot.props.as_ref(),
                            Some(read_playback_info(s)),
                            Some(read_timeline(s)),
                        )
                    }
                    None => (None, None, None),
                };
                let mut snap = build_snapshot_keyed(
                    props,
                    pb.as_ref(),
                    tl.as_ref(),
                    &app_name,
                    slot.art_key.as_deref(),
                );
                let d = decide_and_attach(
                    &mut gate,
                    &mut snap,
                    slot.art.as_ref(),
                    slot.art_key.clone(),
                    &mut last_art,
                );
                if d.send && tx.send(snap).is_err() {
                    break;
                }
                // Players publish the thumbnail a beat after the title, so re-poll once
                // 400 ms after an event-driven read that sent a change. That pass skips
                // the periodic wait so the late art is not delayed by a whole poll.
                follow_up = (props_fired || session_changed) && d.identity_changed;
                if !follow_up {
                    waker.wait_timeout(push_wait(pb.as_ref().is_some_and(|p| p.is_playing)));
                }
            }
        })
        .expect("spawn smtc worker thread");
    rx
}
