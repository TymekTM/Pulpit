//! Shared host runtime: input registration, producer pumps, activity tracking, speaker watch.

use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Duration};

use pulpit_legacy::{props, Backend, Hub};
use pulpit_v2::V2Hub;
use serde_json::{json, Value};
use tokio::sync::mpsc::UnboundedReceiver as Rx;
use tokio::time::{interval, Interval, MissedTickBehavior};

pub mod art;
pub mod media;
pub mod spotify;

/// Client lanes a live-value producer fans out to (v2, legacy hub, host UI).
pub trait ClientFeed: Send + Sync + 'static {
    fn engine_set(&self, key: &str, value: Value);
    fn broadcast_status<'a>(
        &'a self,
        payload: &'a str,
    ) -> impl std::future::Future<Output = ()> + Send + 'a;
    fn emit_status(&self, payload: &Value) -> bool;
    /// Whether a legacy (socket.io) client is connected. With none, producers
    /// skip the broadcast lane and leave its gate untouched, so a client that
    /// connects later receives everything that changed in the meantime.
    fn has_legacy_clients(&self) -> bool {
        true
    }
    /// Monotonic counter of legacy client connections (incremented on every
    /// connect/reconnect) so watchers can replay unchanged state to new clients.
    fn legacy_connect_count(&self) -> u64 {
        0
    }
    /// Whether anything listens for `emit_status` at all (a headless server
    /// has no host UI, so its packet building is skipped entirely).
    fn has_host_ui(&self) -> bool {
        true
    }
}

/// Legacy `app_status_update` app names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusApp {
    CustomValue,
    ThirdParty,
}

impl StatusApp {
    pub fn wire_name(self) -> &'static str {
        match self {
            Self::CustomValue => "APP_CUSTOM_VALUE",
            Self::ThirdParty => "THIRD_PARTY_APP",
        }
    }
}

fn packet(app: StatusApp, data: &Value) -> Value {
    json!({ "app": app.wire_name(), "data": data })
}

fn push_engine(feed: &impl ClientFeed, data: &Value) {
    for (k, v) in data.as_object().into_iter().flatten() {
        feed.engine_set(k, v.clone());
    }
}

/// Per-lane change gate: hub advances on broadcast, host only on delivery.
#[derive(Default)]
pub struct ProducerGate {
    hub: BTreeMap<String, Value>,
    host: BTreeMap<String, Value>,
}

impl ProducerGate {
    /// Clears the legacy-hub gate so the next `forward_snapshot` replays all
    /// keys to newly connected or reconnected legacy clients.
    pub fn reset_hub(&mut self) {
        self.hub.clear();
    }
}

fn pending(lane: &BTreeMap<String, Value>, snap: &Value) -> Option<Value> {
    let sample = |v: &Value| v.as_object().is_some_and(|o| o.contains_key("value"));
    let out: serde_json::Map<_, _> = snap
        .as_object()?
        .iter()
        .filter(|(k, v)| sample(v) || lane.get(*k) != Some(*v))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    (!out.is_empty()).then_some(Value::Object(out))
}

fn record(lane: &mut BTreeMap<String, Value>, delta: &Value) {
    for (k, v) in delta.as_object().into_iter().flatten() {
        lane.insert(k.clone(), v.clone());
    }
}

/// Forward one producer snapshot to v2 (ungated), legacy hub, and host sink.
/// A lane nobody is listening to is skipped wholesale - gate included.
pub async fn forward_snapshot(
    feed: &impl ClientFeed,
    app: StatusApp,
    gate: &mut ProducerGate,
    snapshot: &Value,
) {
    push_engine(feed, snapshot);
    if feed.has_legacy_clients() {
        if let Some(d) = pending(&gate.hub, snapshot) {
            feed.broadcast_status(&packet(app, &d).to_string()).await;
            record(&mut gate.hub, &d);
        }
    }
    if feed.has_host_ui() {
        if let Some(d) = pending(&gate.host, snapshot) {
            if feed.emit_status(&packet(app, &d)) {
                record(&mut gate.host, &d);
            }
        }
    }
}

/// Ungated one-shot value fan-out for user-driven exec pushes.
pub async fn push_values(feed: &impl ClientFeed, app: StatusApp, data: &Value) {
    push_engine(feed, data);
    if feed.has_legacy_clients() {
        feed.broadcast_status(&packet(app, data).to_string()).await;
    }
    if feed.has_host_ui() {
        feed.emit_status(&packet(app, data));
    }
}

/// Forward a snapshot stream from any producer onto every client lane.
pub async fn forward_producer<F: ClientFeed>(feed: Arc<F>, mut rx: Rx<Value>) {
    let mut gate = ProducerGate::default();
    while let Some(snap) = rx.recv().await {
        forward_snapshot(&*feed, StatusApp::CustomValue, &mut gate, &snap).await;
    }
}

/// Forward extension `SetValue` events onto every client lane.
pub async fn forward_ext_events<F: ClientFeed>(feed: Arc<F>, mut events: Rx<pulpit_ext::ExtEvent>) {
    let mut gate = ProducerGate::default();
    while let Some(pulpit_ext::ExtEvent::SetValue(data)) = events.recv().await {
        tracing::debug!(keys = ?data.as_object().map(|o| o.keys().collect::<Vec<_>>()), "extension value push");
        forward_snapshot(&*feed, StatusApp::CustomValue, &mut gate, &data).await;
    }
}

fn delay_tick(secs: u64) -> Interval {
    let mut t = interval(Duration::from_secs(secs));
    t.set_missed_tick_behavior(MissedTickBehavior::Delay);
    t
}

async fn speaker_tick<F: ClientFeed>(
    feed: &F,
    backend: &Arc<dyn Backend>,
    gate: &mut ProducerGate,
    want: bool,
) {
    let b = backend.clone();
    let Ok((vol, muted, dev)) = tokio::task::spawn_blocking(move || b.speaker_snapshot(want)).await
    else {
        return;
    };
    if let (Some(v), Some(m)) = (vol, muted) {
        let lvl = (v / 100.0 * 1000.0).round() / 1000.0;
        let s = json!({ "speaker-volume": lvl, "speaker-muted": m });
        forward_snapshot(feed, StatusApp::CustomValue, gate, &s).await;
    }
    if let Some(d) = dev {
        let s = json!({ "speaker-device": d });
        forward_snapshot(feed, StatusApp::ThirdParty, gate, &s).await;
    }
}

/// Speaker poll period while at least one consumer is attached.
const SPEAKER_TICK: Duration = Duration::from_secs(5);
/// Default-output-device reads happen every sixth tick (~30 s).
const SPEAKER_DEVICE_EVERY: u32 = 6;
/// How often the consumer count is re-checked while nobody is attached.
const SPEAKER_IDLE_POLL: Duration = Duration::from_millis(500);

/// Speaker watcher: volume/mute every 5 s, default output device every ~30 s.
///
/// While `consumers()` is 0 the OS poll (two `pactl` forks on Linux, WASAPI COM on Windows)
/// is skipped and only the count is re-checked, so a desktop with the window hidden or a
/// server without clients stops touching the audio stack - and the first client after an
/// idle stretch is served on the next check instead of after a whole tick.
pub async fn speaker_watch<F: ClientFeed>(
    feed: Arc<F>,
    backend: Arc<dyn Backend>,
    consumers: Arc<dyn Fn() -> usize + Send + Sync + 'static>,
) {
    speaker_watch_every(feed, backend, consumers, SPEAKER_TICK, SPEAKER_IDLE_POLL).await
}

/// Voicemeeter dirty-flag poll cadence while active consumers and VM tiles exist.
const VM_POLL_TICK: Duration = Duration::from_millis(75);
/// Re-check interval while no consumers or no Voicemeeter tiles exist.
const VM_IDLE_POLL: Duration = Duration::from_millis(500);
/// Periodic board target refresh when `board_gen()` is static (headless read-only server).
const VM_TARGET_REFRESH: Duration = Duration::from_secs(30);

fn collect_vm_targets(backend: &Arc<dyn Backend>) -> Vec<(bool, i64, String, bool)> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for b in backend.all_buttons_meta() {
        if let Some(t) = pulpit_vm::parse_vm_target(&b.kind, b.command.as_deref()) {
            let key = (t.is_bus, t.number, t.param.clone(), t.is_slider);
            if seen.insert(key.clone()) {
                out.push(key);
            }
        }
    }
    out
}

/// Shared snapshot of the latest Voicemeeter live values, read by the desktop
/// frontend on mount / WebView rebuild / visibility restore so tiles show
/// accurate mute & slider states even when nothing changed while hidden.
pub type VmStateCache = Arc<std::sync::Mutex<serde_json::Map<String, Value>>>;

/// Voicemeeter live-state watcher and push forwarder.
///
/// Owns both `vm_push_rx` (immediate updates from taps/sliders) and the Windows
/// `VBVMR_IsParametersDirty()` poll under a single `ProducerGate` and merged `latest` map,
/// so external changes in Voicemeeter are never suppressed by a separate gate, new or
/// reconnecting legacy clients get a full replay of `latest` even when values are unchanged,
/// and the desktop UI can read `vm_cache` directly on mount or WebView rebuild.
/// Pass `periodic_target_refresh = true` only when `board_gen()` does not advance on edits
/// (e.g. read-only headless `pulpit-server`).
pub async fn voicemeeter_watch<F: ClientFeed>(
    feed: Arc<F>,
    backend: Arc<dyn Backend>,
    consumers: Arc<dyn Fn() -> usize + Send + Sync + 'static>,
    board_gen: Arc<dyn Fn() -> u64 + Send + Sync + 'static>,
    vm_push_rx: Rx<Value>,
    vm_cache: Option<VmStateCache>,
    periodic_target_refresh: bool,
) {
    voicemeeter_watch_every(
        feed,
        backend,
        consumers,
        board_gen,
        vm_push_rx,
        vm_cache,
        pulpit_vm::SUPPORTED,
        VM_POLL_TICK,
        VM_IDLE_POLL,
        periodic_target_refresh.then_some(VM_TARGET_REFRESH),
    )
    .await
}

fn sync_vm_cache(cache: &Option<VmStateCache>, latest: &serde_json::Map<String, Value>) {
    if let Some(c) = cache {
        *c.lock().unwrap_or_else(|p| p.into_inner()) = latest.clone();
    }
}

#[allow(clippy::too_many_arguments)]
async fn voicemeeter_watch_every<F: ClientFeed>(
    feed: Arc<F>,
    backend: Arc<dyn Backend>,
    consumers: Arc<dyn Fn() -> usize + Send + Sync + 'static>,
    board_gen: Arc<dyn Fn() -> u64 + Send + Sync + 'static>,
    mut vm_push_rx: Rx<Value>,
    vm_cache: Option<VmStateCache>,
    poll_enabled: bool,
    tick: Duration,
    idle_poll: Duration,
    target_refresh: Option<Duration>,
) {
    let mut gate = ProducerGate::default();
    let mut latest = serde_json::Map::new();
    let mut last_legacy_connects = feed.legacy_connect_count();
    let mut rx_open = true;

    if !poll_enabled {
        while let Some(snap) = vm_push_rx.recv().await {
            if let Value::Object(obj) = snap {
                latest.extend(obj);
                sync_vm_cache(&vm_cache, &latest);
                let cur_connects = feed.legacy_connect_count();
                if cur_connects != last_legacy_connects {
                    last_legacy_connects = cur_connects;
                    gate.reset_hub();
                }
                forward_snapshot(
                    &*feed,
                    StatusApp::CustomValue,
                    &mut gate,
                    &Value::Object(latest.clone()),
                )
                .await;
            }
        }
        return;
    }

    let mut last_gen: Option<u64> = None;
    let mut last_scan: Option<std::time::Instant> = None;
    let mut targets: Vec<(bool, i64, String, bool)> = Vec::new();
    let mut force_read = true;
    let mut was_idle = true;

    loop {
        let sleep_dur = if consumers() == 0 {
            was_idle = true;
            idle_poll
        } else {
            let cur_connects = feed.legacy_connect_count();
            if cur_connects != last_legacy_connects {
                last_legacy_connects = cur_connects;
                gate.reset_hub();
            }
            let g = board_gen();
            let stale_scan =
                target_refresh.is_some_and(|dur| last_scan.is_none_or(|t| t.elapsed() >= dur));
            if last_gen != Some(g) || stale_scan {
                let b = backend.clone();
                if let Ok(next) = tokio::task::spawn_blocking(move || collect_vm_targets(&b)).await
                {
                    if next != targets {
                        targets = next;
                        force_read = true;
                    }
                }
                last_gen = Some(g);
                last_scan = Some(std::time::Instant::now());
            }
            if was_idle {
                was_idle = false;
                force_read = true;
            }
            if targets.is_empty() {
                if !latest.is_empty() {
                    forward_snapshot(
                        &*feed,
                        StatusApp::CustomValue,
                        &mut gate,
                        &Value::Object(latest.clone()),
                    )
                    .await;
                }
                idle_poll
            } else {
                let (b, t, force) = (backend.clone(), targets.clone(), force_read);
                if let Ok(Some(map)) =
                    tokio::task::spawn_blocking(move || b.poll_voicemeeter(&t, force)).await
                {
                    force_read = false;
                    latest.extend(map);
                    sync_vm_cache(&vm_cache, &latest);
                }
                // Forward merged `latest` every active tick: gates and `StateEngine` drop
                // unchanged scalars in O(k), while a reconnected or newly joined legacy client
                // (whose `legacy_connect_count()` reset `gate.hub`) receives the full snapshot.
                if !latest.is_empty() {
                    forward_snapshot(
                        &*feed,
                        StatusApp::CustomValue,
                        &mut gate,
                        &Value::Object(latest.clone()),
                    )
                    .await;
                }
                tick
            }
        };

        // Wake immediately on user-driven `vm_push_rx` updates instead of waiting for `sleep_dur`.
        if rx_open {
            tokio::select! {
                biased;
                pushed = vm_push_rx.recv() => match pushed {
                    Some(Value::Object(obj)) => {
                        latest.extend(obj);
                        sync_vm_cache(&vm_cache, &latest);
                        let cur_connects = feed.legacy_connect_count();
                        if cur_connects != last_legacy_connects {
                            last_legacy_connects = cur_connects;
                            gate.reset_hub();
                        }
                        forward_snapshot(
                            &*feed,
                            StatusApp::CustomValue,
                            &mut gate,
                            &Value::Object(latest.clone()),
                        )
                        .await;
                    }
                    Some(_) => {}
                    None => rx_open = false,
                },
                _ = tokio::time::sleep(sleep_dur) => {}
            }
        } else {
            tokio::time::sleep(sleep_dur).await;
        }
    }
}

async fn speaker_watch_every<F: ClientFeed>(
    feed: Arc<F>,
    backend: Arc<dyn Backend>,
    consumers: Arc<dyn Fn() -> usize + Send + Sync + 'static>,
    tick: Duration,
    idle_poll: Duration,
) {
    let (mut gate, mut cycle) = (ProducerGate::default(), 0u32);
    loop {
        if consumers() == 0 {
            tokio::time::sleep(idle_poll).await;
            continue;
        }
        cycle = (cycle + 1) % SPEAKER_DEVICE_EVERY;
        speaker_tick(&*feed, &backend, &mut gate, cycle == 1).await;
        tokio::time::sleep(tick).await;
    }
}

/// Keep extension timer throttling synced with the active client count.
pub async fn activity_loop(
    ext: Arc<pulpit_ext::ExtManager>,
    legacy: Arc<Hub>,
    v2: Option<Arc<V2Hub>>,
) {
    let mut tick = delay_tick(10);
    loop {
        tick.tick().await;
        ext.set_activity(legacy.len().await + v2.as_ref().map_or(0, |h| h.count()));
    }
}

/// On-demand consumer count reader (legacy + v2 + optional host-local consumer).
pub fn consumer_reader(
    legacy: Arc<Hub>,
    v2_hub: Option<Arc<V2Hub>>,
    extra: Option<Arc<dyn Fn() -> usize + Send + Sync + 'static>>,
) -> Arc<dyn Fn() -> usize + Send + Sync + 'static> {
    Arc::new(move || {
        let n = legacy.try_len().unwrap_or(1) + v2_hub.as_ref().map_or(0, |h| h.count());
        if n > 0 {
            n
        } else {
            extra.as_deref().map_or(0, |f| f())
        }
    })
}

/// Extension packages replaced by native Rust implementations.
pub fn native_replaced() -> Vec<String> {
    vec!["deckboard-system-info".into(), "deckboard-callurl".into()]
}

fn reg(v: &str, icon: Option<&str>, color: &str, font: &str, mode: Option<&str>) {
    props::register_extension_input(props::ExtInput {
        value: v.into(),
        icon: icon.map(Into::into),
        color: Some(color.into()),
        font_icon: Some(font.into()),
        mode: mode.map(Into::into),
        command: None,
    });
}

/// Register all extension and native button-style inputs with the legacy mapper.
pub fn register_inputs(ext: &pulpit_ext::ExtManager) {
    for i in ext.inputs().iter().cloned() {
        let font = Some(i.font_icon.unwrap_or_else(|| "fas".into()));
        props::register_extension_input(props::ExtInput {
            value: i.value,
            icon: i.icon,
            color: i.color,
            font_icon: font,
            mode: i.mode,
            command: i.command,
        });
    }
    for (v, i, f, c) in pulpit_vm::input_declarations() {
        reg(v, i, c, f, None);
    }
    for (v, i, f, c, m) in pulpit_sysinfo::input_declarations() {
        reg(v, Some(i), c, f, Some(m));
    }
    reg("url-to-call", Some("link"), "#ff29df", "fas", None);
    for (v, i, c, m) in pulpit_aidev::input_declarations() {
        reg(v, Some(i), c, "fas", Some(m));
    }
    let fas = [
        pulpit_discord::input_declarations(),
        pulpit_spotify::input_declarations(),
        pulpit_tools::input_declarations(),
        pulpit_season::input_declarations(),
        pulpit_os::media::input_declarations(),
    ];
    for (v, i, c, m) in fas.into_iter().flatten() {
        reg(v, Some(i), c, "fas", m);
    }
}

/// Source paths for the AI dev-work producer (`config` plus user-home roots).
pub fn aidev_paths(config: PathBuf) -> pulpit_aidev::Paths {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    let p = |parts: &[&str]| parts.iter().fold(home.clone(), |acc, s| acc.join(s));
    pulpit_aidev::Paths {
        config,
        zcode_cli: p(&[".zcode", "cli"]),
        claude_projects: p(&[".claude", "projects"]),
        codex_sessions: p(&[".codex", "sessions"]),
        opencode_db: p(&[".local", "share", "opencode", "opencode.db"]),
        antigravity_conversations: p(&[".gemini", "antigravity", "conversations"]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::art::{attach_image, SharedArtLru, SHARED_ART_LRU_CAP};
    use crate::media::{
        forward_media, forward_media_disabled, ART_DATA_KEY, ART_EXT_KEY, ART_KEY_KEY,
    };
    use crate::spotify::{
        forward_spotify_disabled, forward_spotify_with, take_art_url, ArtFetch, ART_URL_KEY,
    };
    use base64::Engine as _;
    use std::sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
        Mutex,
    };
    use std::time::Instant;
    use tokio::sync::mpsc::unbounded_channel as chan;

    struct FakeFeed {
        engine: pulpit_v2::StateEngine,
        bcast: Mutex<Vec<String>>,
        attempts: AtomicUsize,
        emits: Mutex<Vec<Value>>,
        delivers: AtomicBool,
        legacy: AtomicBool,
        legacy_connects: std::sync::atomic::AtomicU64,
        host_ui: AtomicBool,
    }

    impl FakeFeed {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                engine: pulpit_v2::StateEngine::new(64),
                bcast: Mutex::default(),
                attempts: AtomicUsize::new(0),
                emits: Mutex::default(),
                delivers: AtomicBool::new(true),
                legacy: AtomicBool::new(true),
                legacy_connects: std::sync::atomic::AtomicU64::new(0),
                host_ui: AtomicBool::new(true),
            })
        }
        fn emits(&self) -> Vec<Value> {
            self.emits.lock().unwrap().clone()
        }
        fn bcast(&self) -> Vec<String> {
            self.bcast.lock().unwrap().clone()
        }
        fn val(&self, k: &str) -> Option<Value> {
            self.engine.snapshot().values.get(k).cloned()
        }
    }

    impl ClientFeed for FakeFeed {
        fn engine_set(&self, k: &str, v: Value) {
            self.engine.set(&pulpit_v2::ext_channel(k), v);
        }
        async fn broadcast_status(&self, p: &str) {
            self.bcast.lock().unwrap().push(p.into());
        }
        fn emit_status(&self, p: &Value) -> bool {
            self.attempts.fetch_add(1, Relaxed);
            if !self.delivers.load(Relaxed) {
                return false;
            }
            self.emits.lock().unwrap().push(p.clone());
            true
        }
        fn has_legacy_clients(&self) -> bool {
            self.legacy.load(Relaxed)
        }
        fn legacy_connect_count(&self) -> u64 {
            self.legacy_connects.load(Relaxed)
        }
        fn has_host_ui(&self) -> bool {
            self.host_ui.load(Relaxed)
        }
    }

    struct FakeSpeaker(f32, bool, &'static str);
    impl Backend for FakeSpeaker {
        fn get_boards(&self) -> Vec<pulpit_db::BoardRow> {
            vec![]
        }
        fn get_board(&self, _: i64) -> Option<pulpit_db::BoardRow> {
            None
        }
        fn get_buttons_by_board(&self, _: i64) -> Vec<pulpit_db::ButtonRow> {
            vec![]
        }
        fn get_button(&self, _: i64) -> Option<pulpit_db::ButtonRow> {
            None
        }
        fn exec(&self, _: pulpit_db::ButtonRow, _: bool, _: &mut dyn pulpit_actions::EventSink) {}
        fn slider(&self, _: pulpit_db::ButtonRow, _: f64) {}
        fn speaker_snapshot(&self, w: bool) -> (Option<f32>, Option<bool>, Option<String>) {
            (Some(self.0), Some(self.1), w.then(|| self.2.into()))
        }
    }

    fn img(e: &Value, k: &str) -> Option<String> {
        e["data"][k].get("image")?.as_str().map(str::to_string)
    }

    fn sp(url: Option<&str>, c: &str) -> Value {
        let mut v = json!({"spotify-playing":"ON","spotify-auth":"ok","spotify-now-playing":{"title":"S","rows":[],"compact":c}});
        if let Some(u) = url {
            v[ART_URL_KEY] = json!(u);
        }
        v
    }

    async fn fwd(f: &FakeFeed, g: &mut ProducerGate, v: &Value) {
        forward_snapshot(f, StatusApp::CustomValue, g, v).await;
    }

    #[test]
    fn shared_art_lru_evicts_promotes_and_withholds_multi_ref() {
        let lru = SharedArtLru::new();
        assert!((0..SHARED_ART_LRU_CAP).all(|i| lru.touch(&format!("h{i}")).is_empty()));
        assert_eq!(
            (lru.touch("h-new"), lru.touch("h0")),
            (vec!["h0".into()], vec!["h1".into()])
        );

        let lru = SharedArtLru::new();
        (0..SHARED_ART_LRU_CAP).for_each(|i| {
            lru.touch(&format!("h{i}"));
        });
        assert!(lru.touch("h0").is_empty() && lru.touch("h-new") == ["h1"]);
        assert!((0..3).all(|_| lru.touch("h-new").is_empty()));

        let lru = SharedArtLru::new();
        lru.entries
            .lock()
            .unwrap()
            .extend((0..SHARED_ART_LRU_CAP).map(|_| "shared".into()));
        let got: Vec<_> = (0..=SHARED_ART_LRU_CAP)
            .flat_map(|i| lru.touch(&format!("n{i}")))
            .collect();
        assert_eq!(got, ["shared", "n0"]);
    }

    #[tokio::test]
    async fn forward_gating_retries_samples_push_and_speaker() {
        let (f, mut g) = (FakeFeed::new(), ProducerGate::default());
        let s = json!({ "speaker-volume": 0.5, "speaker-muted": false });
        fwd(&f, &mut g, &s).await;
        assert_eq!(f.val("ext.speaker-volume"), Some(json!(0.5)));
        assert_eq!(f.val("ext.speaker-muted"), Some(json!(false)));
        let e0 =
            r#"{"app":"APP_CUSTOM_VALUE","data":{"speaker-muted":false,"speaker-volume":0.5}}"#;
        let e1 = r#"{"app":"APP_CUSTOM_VALUE","data":{"speaker-muted":true}}"#;
        assert_eq!(
            (f.bcast(), &f.emits()[0]["data"]["speaker-volume"]),
            (vec![e0.into()], &json!(0.5))
        );
        fwd(&f, &mut g, &s).await;
        fwd(
            &f,
            &mut g,
            &json!({ "speaker-volume": 0.5, "speaker-muted": true }),
        )
        .await;
        assert_eq!(f.bcast(), [e0, e1]);

        let (f, mut g) = (FakeFeed::new(), ProducerGate::default());
        f.delivers.store(false, Relaxed);
        let s = json!({ "speaker-volume": 0.42 });
        fwd(&f, &mut g, &s).await;
        fwd(&f, &mut g, &s).await;
        assert_eq!((f.bcast().len(), f.attempts.load(Relaxed)), (1, 2));
        f.delivers.store(true, Relaxed);
        fwd(&f, &mut g, &s).await;
        assert_eq!((f.bcast().len(), f.emits().len()), (1, 1));

        let (f, mut g) = (FakeFeed::new(), ProducerGate::default());
        let smp = json!({ "si-load-cpu": { "title": "CPU", "value": "45.2", "suffix": "%" } });
        fwd(&f, &mut g, &smp).await;
        fwd(&f, &mut g, &smp).await;
        assert_eq!(
            (
                f.bcast().len(),
                f.emits().len(),
                f.engine.drain_dirty().len()
            ),
            (2, 2, 1)
        );

        let f = FakeFeed::new();
        let val = json!({ "toggle-microphone": "ON" });
        push_values(&*f, StatusApp::CustomValue, &val).await;
        push_values(&*f, StatusApp::CustomValue, &val).await;
        assert_eq!((f.bcast().len(), f.emits().len()), (2, 2));
        assert_eq!(f.val("ext.toggle-microphone"), Some(json!("ON")));

        let (f, mut g) = (FakeFeed::new(), ProducerGate::default());
        let b1: Arc<dyn Backend> = Arc::new(FakeSpeaker(42.0, false, "speakers"));
        speaker_tick(&*f, &b1, &mut g, true).await;
        let lvl = (42.0f32 / 100.0 * 1000.0).round() / 1000.0;
        assert_eq!(f.val("ext.speaker-volume"), Some(json!(lvl)));
        assert_eq!(f.val("ext.speaker-muted"), Some(json!(false)));
        assert_eq!(f.val("ext.speaker-device"), Some(json!("speakers")));
        let p0 =
            json!({"app":"APP_CUSTOM_VALUE","data":{"speaker-muted":false,"speaker-volume":lvl}});
        let p1 = r#"{"app":"THIRD_PARTY_APP","data":{"speaker-device":"speakers"}}"#;
        assert_eq!(f.bcast(), [p0.to_string(), p1.into()]);
        speaker_tick(&*f, &b1, &mut g, false).await;
        let b2: Arc<dyn Backend> = Arc::new(FakeSpeaker(43.0, false, "speakers"));
        speaker_tick(&*f, &b2, &mut g, false).await;
        let nxt = (43.0f32 / 100.0 * 1000.0).round() / 1000.0;
        let p2 = json!({"app":"APP_CUSTOM_VALUE","data":{"speaker-volume":nxt}}).to_string();
        assert_eq!((f.bcast().len(), f.bcast()[2].as_str()), (3, p2.as_str()));
    }

    #[tokio::test]
    async fn lanes_without_consumers_are_skipped_and_catch_up_when_they_return() {
        let (f, mut g) = (FakeFeed::new(), ProducerGate::default());
        f.legacy.store(false, Relaxed);
        f.host_ui.store(false, Relaxed);
        let (a, b) = (
            json!({ "speaker-volume": 0.5, "speaker-muted": false }),
            json!({ "speaker-volume": 0.7, "speaker-muted": false }),
        );
        fwd(&f, &mut g, &a).await;
        fwd(&f, &mut g, &b).await;
        // v2 is fed regardless; for the other lanes nothing is even serialized.
        assert_eq!(
            (f.bcast(), f.emits(), f.attempts.load(Relaxed)),
            (vec![], vec![], 0)
        );
        assert_eq!(f.val("ext.speaker-volume"), Some(json!(0.7)));

        // A legacy client connects: its gate never advanced, so it gets the whole
        // current state - not just the last delta - and then settles back to deltas.
        f.legacy.store(true, Relaxed);
        fwd(&f, &mut g, &b).await;
        let full =
            r#"{"app":"APP_CUSTOM_VALUE","data":{"speaker-muted":false,"speaker-volume":0.7}}"#;
        assert_eq!(f.bcast(), [full]);
        fwd(&f, &mut g, &b).await;
        assert_eq!(f.bcast().len(), 1);

        // The host UI lane is skipped the same way, and fed the current state on return.
        f.host_ui.store(true, Relaxed);
        fwd(&f, &mut g, &b).await;
        assert_eq!((f.attempts.load(Relaxed), f.emits().len()), (1, 1));
        assert_eq!(
            f.emits()[0]["data"],
            json!({"speaker-muted": false, "speaker-volume": 0.7})
        );
        fwd(&f, &mut g, &b).await;
        assert_eq!(f.attempts.load(Relaxed), 1);

        // User-driven exec pushes follow the same lanes.
        let f = FakeFeed::new();
        f.legacy.store(false, Relaxed);
        f.host_ui.store(false, Relaxed);
        let val = json!({ "toggle-microphone": "ON" });
        push_values(&*f, StatusApp::CustomValue, &val).await;
        assert_eq!(
            (f.bcast(), f.emits(), f.attempts.load(Relaxed)),
            (vec![], vec![], 0)
        );
        assert_eq!(f.val("ext.toggle-microphone"), Some(json!("ON")));
    }

    #[tokio::test]
    async fn speaker_watch_skips_polls_without_consumers_and_resumes_promptly() {
        struct Counting(Arc<AtomicUsize>);
        impl Backend for Counting {
            fn speaker_snapshot(&self, _: bool) -> (Option<f32>, Option<bool>, Option<String>) {
                self.0.fetch_add(1, Relaxed);
                (Some(50.0), Some(false), None)
            }
        }
        let (calls, live) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let consumers: Arc<dyn Fn() -> usize + Send + Sync> = {
            let live = live.clone();
            Arc::new(move || live.load(Relaxed))
        };
        let (tick, idle_poll) = (Duration::from_millis(200), Duration::from_millis(5));
        let watcher = tokio::spawn(speaker_watch_every(
            FakeFeed::new(),
            Arc::new(Counting(calls.clone())),
            consumers,
            tick,
            idle_poll,
        ));

        // Nobody attached: the OS audio stack is never polled, however long the idle stretch.
        tokio::time::sleep(tick * 2).await;
        assert_eq!(calls.load(Relaxed), 0);

        // First consumer arrives: served on the next idle check, well before a whole tick.
        live.store(1, Relaxed);
        let attached = Instant::now();
        while calls.load(Relaxed) == 0 {
            assert!(
                attached.elapsed() < tick / 2,
                "no poll within {:?} of attaching",
                attached.elapsed()
            );
            tokio::time::sleep(Duration::from_millis(1)).await;
        }

        // Then it keeps ticking at the normal cadence.
        let seen = calls.load(Relaxed);
        tokio::time::sleep(tick * 2 + tick / 2).await;
        assert!(calls.load(Relaxed) >= seen + 2);

        // Last consumer leaves: once the in-flight tick ends, the polls stop again.
        live.store(0, Relaxed);
        tokio::time::sleep(tick * 2).await;
        let stopped = calls.load(Relaxed);
        tokio::time::sleep(tick * 2).await;
        assert_eq!(calls.load(Relaxed), stopped);
        assert!(stopped >= 3);
        watcher.abort();
    }

    #[tokio::test]
    async fn voicemeeter_watch_gates_on_consumers_targets_and_board_gen() {
        type Target = (bool, i64, String, bool);
        struct FakeVmBackend {
            buttons: Mutex<Vec<pulpit_db::ButtonRow>>,
            polls: Mutex<Vec<(Vec<Target>, bool)>>,
        }
        impl Backend for FakeVmBackend {
            fn all_buttons_by_board(
                &self,
            ) -> std::collections::HashMap<i64, Vec<pulpit_db::ButtonRow>> {
                std::collections::HashMap::from([(1, self.buttons.lock().unwrap().clone())])
            }
            fn poll_voicemeeter(
                &self,
                targets: &[(bool, i64, String, bool)],
                force_read: bool,
            ) -> Option<serde_json::Map<String, Value>> {
                self.polls
                    .lock()
                    .unwrap()
                    .push((targets.to_vec(), force_read));
                if !force_read {
                    return None;
                }
                let mut map = serde_json::Map::new();
                map.insert("vm-strip-0-Mute".into(), json!("ON"));
                Some(map)
            }
        }

        let b = Arc::new(FakeVmBackend {
            buttons: Mutex::new(Vec::new()),
            polls: Mutex::new(Vec::new()),
        });
        let live = Arc::new(AtomicUsize::new(0));
        let gen = Arc::new(std::sync::atomic::AtomicU64::new(1));
        let consumers: Arc<dyn Fn() -> usize + Send + Sync> = {
            let live = live.clone();
            Arc::new(move || live.load(Relaxed))
        };
        let board_gen: Arc<dyn Fn() -> u64 + Send + Sync> = {
            let gen = gen.clone();
            Arc::new(move || gen.load(Relaxed))
        };
        let (_push_tx, push_rx) = chan();
        let feed = FakeFeed::new();
        let watcher = tokio::spawn(voicemeeter_watch_every(
            feed.clone(),
            b.clone(),
            consumers,
            board_gen,
            push_rx,
            None,
            true,
            Duration::from_millis(15),
            Duration::from_millis(10),
            None,
        ));

        // 0 consumers: never polls.
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(b.polls.lock().unwrap().is_empty());

        // Consumer attached, but 0 VM tiles: still never polls Voicemeeter.
        live.store(1, Relaxed);
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(b.polls.lock().unwrap().is_empty());

        // Add a VM toggle tile and bump board generation -> immediate force_read poll.
        b.buttons.lock().unwrap().push(pulpit_db::ButtonRow {
            id: 1,
            board_id: 1,
            kind: "vm-toggle-strip".into(),
            command: Some(r#"{"number":0,"param":"Mute"}"#.into()),
            ..Default::default()
        });
        gen.store(2, Relaxed);

        let start = Instant::now();
        while b.polls.lock().unwrap().len() < 2 {
            assert!(start.elapsed() < Duration::from_secs(2));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let polls = b.polls.lock().unwrap().clone();
        assert_eq!(polls[0].0, vec![(false, 0, "Mute".into(), false)]);
        assert!(polls[0].1, "first poll must force initial read");
        assert!(!polls[1].1, "subsequent poll must only read when dirty");
        assert_eq!(feed.val("ext.vm-strip-0-Mute"), Some(json!("ON")));

        watcher.abort();
    }

    #[tokio::test]
    async fn voicemeeter_watch_unified_gate_and_late_consumer_catchup() {
        struct ToggleVmBackend {
            next_poll: Mutex<Option<serde_json::Map<String, Value>>>,
        }
        impl Backend for ToggleVmBackend {
            fn all_buttons_meta(&self) -> Vec<pulpit_db::ButtonRow> {
                vec![pulpit_db::ButtonRow {
                    id: 1,
                    board_id: 1,
                    kind: "vm-toggle-strip".into(),
                    command: Some(r#"{"number":0,"param":"Mute"}"#.into()),
                    ..Default::default()
                }]
            }
            fn poll_voicemeeter(
                &self,
                _: &[(bool, i64, String, bool)],
                _: bool,
            ) -> Option<serde_json::Map<String, Value>> {
                self.next_poll.lock().unwrap().take()
            }
        }

        let mut init = serde_json::Map::new();
        init.insert("vm-strip-0-Mute".into(), json!("OFF"));
        let b = Arc::new(ToggleVmBackend {
            next_poll: Mutex::new(Some(init)),
        });
        let (push_tx, push_rx) = chan();
        let feed = FakeFeed::new();
        let cache: VmStateCache = Arc::new(Mutex::new(serde_json::Map::new()));
        let watcher = tokio::spawn(voicemeeter_watch_every(
            feed.clone(),
            b.clone(),
            Arc::new(|| 1),
            Arc::new(|| 1),
            push_rx,
            Some(cache.clone()),
            true,
            Duration::from_millis(15),
            Duration::from_millis(10),
            None,
        ));

        // 1. Initial poll delivers OFF on all lanes.
        let t0 = Instant::now();
        while feed.bcast().is_empty() || feed.emits().is_empty() {
            assert!(t0.elapsed() < Duration::from_secs(2));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            feed.emits().last().unwrap()["data"]["vm-strip-0-Mute"],
            "OFF"
        );

        // 2. Tablet tap pushes ON through vm_push -> unified gate delivers ON immediately.
        push_tx.send(json!({ "vm-strip-0-Mute": "ON" })).unwrap();
        let t1 = Instant::now();
        while feed.bcast().len() < 2 || feed.emits().len() < 2 {
            assert!(t1.elapsed() < Duration::from_secs(2));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            feed.emits().last().unwrap()["data"]["vm-strip-0-Mute"],
            "ON"
        );

        // 3. External unmute in Voicemeeter -> watcher polls OFF -> MUST NOT be suppressed!
        let mut ext_off = serde_json::Map::new();
        ext_off.insert("vm-strip-0-Mute".into(), json!("OFF"));
        *b.next_poll.lock().unwrap() = Some(ext_off);
        let t2 = Instant::now();
        while feed.bcast().len() < 3 || feed.emits().len() < 3 {
            assert!(t2.elapsed() < Duration::from_secs(2));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            feed.emits().last().unwrap()["data"]["vm-strip-0-Mute"],
            "OFF"
        );
        assert!(feed.bcast().last().unwrap().contains("\"OFF\""));

        // 4. Desktop window hides & legacy leaves while state flips to ON, then both return
        //    with NO new Voicemeeter dirty pulse -> both catch up automatically!
        feed.delivers.store(false, Relaxed);
        feed.legacy.store(false, Relaxed);
        push_tx.send(json!({ "vm-strip-0-Mute": "ON" })).unwrap();
        let t3 = Instant::now();
        while feed.val("ext.vm-strip-0-Mute") != Some(json!("ON")) {
            assert!(t3.elapsed() < Duration::from_secs(2));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!((feed.bcast().len(), feed.emits().len()), (3, 3));

        feed.delivers.store(true, Relaxed);
        feed.legacy.store(true, Relaxed);
        let t4 = Instant::now();
        while feed.bcast().len() < 4 || feed.emits().len() < 4 {
            assert!(t4.elapsed() < Duration::from_secs(2));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            feed.emits().last().unwrap()["data"]["vm-strip-0-Mute"],
            "ON"
        );
        assert!(feed.bcast().last().unwrap().contains("\"ON\""));
        assert_eq!(
            cache.lock().unwrap().get("vm-strip-0-Mute"),
            Some(&json!("ON"))
        );

        // 5. A second legacy client joins (or reconnects after a drop) while the value is
        //    UNCHANGED: `legacy_connect_count()` advances, resetting `gate.hub` so the new
        //    client receives the full current state without waiting for a Voicemeeter change.
        feed.legacy_connects.fetch_add(1, Relaxed);
        let t5 = Instant::now();
        while feed.bcast().len() < 5 {
            assert!(t5.elapsed() < Duration::from_secs(2));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(feed.bcast().last().unwrap().contains("\"ON\""));

        watcher.abort();
    }

    #[tokio::test]
    async fn media_and_spotify_pumps_and_cross_lane_churn() {
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        let dir = tempfile::tempdir().unwrap();
        let assets = Arc::new(pulpit_v2::AssetStore::open(dir.path().to_path_buf()).unwrap());
        let board = assets.import_bytes(b"board-image", "png").unwrap();
        let has = |h: &str| assets.get(h).is_some();
        let np = |t: &str| json!({ "title": t, "rows": [] });

        // media: import, digest memo, swap, internal key strip, disabled
        let (f, (tx, rx), art) = (FakeFeed::new(), chan(), Arc::new(SharedArtLru::new()));
        let p = tokio::spawn(forward_media(f.clone(), rx, Some(assets.clone()), art));
        let d1 = pulpit_os::media::art_digest(b"c1");
        let d2 = pulpit_os::media::art_digest(b"c2");
        for s in [
            json!({"media-playing":"ON","media-now-playing":np("T1"),"media-art-data":b64(b"c0"),"media-art-ext":"jpg"}),
            json!({"media-progress":"0.1","media-now-playing":np("T2"),"media-art-key":d1,"media-art-data":b64(b"c1"),"media-art-ext":"jpg"}),
            json!({"media-progress":"0.2","media-now-playing":np("T3"),"media-art-key":d1}),
            json!({"media-now-playing":np("T4"),"media-art-key":d2,"media-art-data":b64(b"c2"),"media-art-ext":"jpg"}),
        ] {
            tx.send(s).unwrap();
        }
        drop(tx);
        p.await.unwrap();
        let e = f.emits();
        let mh = |i: usize| img(&e[i], "media-now-playing").unwrap();
        assert_eq!((mh(0).len(), mh(1)), (64, mh(2)));
        assert_ne!(mh(2), mh(3));
        assert_eq!(assets.get(&mh(0)).unwrap(), b"c0");
        assert_eq!(assets.get(&mh(1)).unwrap(), b"c1");
        assert_eq!(assets.get(&mh(3)).unwrap(), b"c2");
        let mk = [ART_KEY_KEY, ART_DATA_KEY, ART_EXT_KEY];
        assert!(e
            .iter()
            .all(|x| mk.iter().all(|k| x["data"].get(k).is_none())));
        let f = FakeFeed::new();
        forward_media_disabled(f.clone()).await;
        assert_eq!(f.val("ext.media-playing"), Some(json!("OFF")));

        // spotify: take_art_url, attach_image, memo cache, missing store, disabled
        let (url, snp) = ("https://i.scdn.co/image/300", "spotify-now-playing");
        let mut s = sp(Some(url), "");
        assert_eq!(take_art_url(&mut s).as_deref(), Some(url));
        assert_eq!(take_art_url(&mut s), None);
        attach_image(&mut s, snp, Some("ab12"));
        assert_eq!(s[snp]["image"], "ab12");
        attach_image(&mut s, snp, None);
        assert!(s[snp].get("image").is_none());

        let (calls, f, (tx, rx)) = (Arc::new(AtomicUsize::new(0)), FakeFeed::new(), chan());
        let c = calls.clone();
        let fetch: ArtFetch = Arc::new(move |u| {
            c.fetch_add(1, Relaxed);
            Some((format!("bytes-{u}").into_bytes(), "jpg"))
        });
        let p = tokio::spawn(forward_spotify_with(
            f.clone(),
            rx,
            Some(assets.clone()),
            fetch,
            Arc::new(SharedArtLru::new()),
        ));
        for x in [sp(Some(url), "1"), sp(Some(url), "2"), sp(None, "3")] {
            tx.send(x).unwrap();
        }
        drop(tx);
        p.await.unwrap();
        assert_eq!(calls.load(Relaxed), 1);
        assert!(f.val("ext.spotify-art-url").is_none());
        let e = f.emits();
        let h0 = img(&e[0], snp).unwrap();
        assert_eq!(
            (h0.len(), img(&e[1], snp).as_deref()),
            (64, Some(h0.as_str()))
        );
        assert!(
            img(&e[2], snp).is_none()
                && assets.get(&h0).unwrap() == format!("bytes-{url}").as_bytes()
        );

        let (f, (tx, rx), art) = (FakeFeed::new(), chan(), Arc::new(SharedArtLru::new()));
        let p = tokio::spawn(forward_spotify_with(
            f.clone(),
            rx,
            None,
            Arc::new(|_| panic!("no")),
            art,
        ));
        tx.send(sp(Some(url), "x")).unwrap();
        drop(tx);
        p.await.unwrap();
        assert!(
            img(&f.emits()[0], snp).is_none() && f.emits()[0]["data"].get(ART_URL_KEY).is_none()
        );

        let f = FakeFeed::new();
        forward_spotify_disabled(f.clone()).await;
        assert_eq!(
            (f.engine.snapshot().values.len(), f.val("ext.spotify-auth")),
            (1, Some(json!("off")))
        );

        // cross-lane churn: SMTC churns past cap while Spotify keeps re-touching one album
        let (art, spf, mdf) = (
            Arc::new(SharedArtLru::new()),
            FakeFeed::new(),
            FakeFeed::new(),
        );
        let ((btx, brx), (atx, arx)) = (chan(), chan());
        let f: ArtFetch = Arc::new(|u| Some((format!("art-{u}").into_bytes(), "jpg")));
        let a = Some(assets.clone());
        let pb = tokio::spawn(forward_spotify_with(
            spf.clone(),
            brx,
            a.clone(),
            f,
            art.clone(),
        ));
        let pa = tokio::spawn(forward_media(mdf.clone(), arx, a, art));
        let su = Some("https://i.scdn.co/s");
        btx.send(sp(su, "init")).unwrap();
        let n = SHARED_ART_LRU_CAP + 1;
        for i in 0..n {
            let b = b64(format!("smtc-{i}").as_bytes());
            let m = json!({"media-playing":"ON","media-now-playing":np(&format!("T{i}")),"media-art-data":b,"media-art-ext":"jpg"});
            atx.send(m).unwrap();
            btx.send(sp(su, &i.to_string())).unwrap();
        }
        drop((atx, btx));
        pa.await.unwrap();
        pb.await.unwrap();
        let (be, ae) = (spf.emits(), mdf.emits());
        let album = img(&be[0], snp).unwrap();
        assert!(be
            .iter()
            .all(|x| img(x, snp).as_deref() == Some(album.as_str())));
        assert!(has(&album) && has(&board));
        let ah = |i: usize| img(&ae[i], "media-now-playing").unwrap();
        assert!(!has(&ah(0)) && has(&ah(n - 1)));
    }
}
