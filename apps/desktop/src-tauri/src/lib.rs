//! Pulpit desktop editor: Tauri 2 shell embedding the legacy + v2 servers and board editor.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine as _;
use pulpit_backend::SqlBackend;
use pulpit_db::{BoardRow, ButtonRow};
use pulpit_ext::ExtManager;
use pulpit_i18n::{tr, trf};
use pulpit_legacy::{AppState, Backend, EditorBroadcaster, Hub};
use pulpit_proto::BoardOp;
use serde::Serialize;
use serde_json::{json, Value};
use tauri::async_runtime::spawn;
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};

const DEFAULT_HOTKEY: &str = "Ctrl+Alt+D";
const SHUTDOWN_FLUSH_GRACE: Duration = Duration::from_millis(200);
const IMAGE_READ_CAP_BYTES: u64 = 10 * 1024 * 1024;
const IMPORT_READ_CAP_BYTES: u64 = 64 * 1024 * 1024;
const UPDATE_MAX_BYTES: u64 = 256 * 1024 * 1024;
const OPERATOR_ASK_TIMEOUT: Duration = Duration::from_secs(360);
const SPOTIFY_PLAYLISTS_CACHE: Duration = Duration::from_secs(60);
const TABLET_PACKAGE: &str = "app.pulpit.mobile";
const TABLET_ACTIVITY: &str = "app.pulpit.mobile/.MainActivity";
const DEFAULT_UPDATE_URL: &str =
    "https://raw.githubusercontent.com/TymekTM/Pulpit/main/latest.json";

static HIDDEN_SINCE: AtomicU64 = AtomicU64::new(0);
static PENDING_TOUCH_TOGGLE: AtomicBool = AtomicBool::new(false);

struct DesktopState {
    backend: Option<Arc<SqlBackend>>,
    broadcaster: Option<EditorBroadcaster>,
    hub: Option<Arc<Hub>>,
    port: u16,
    ext: Option<Arc<ExtManager>>,
    v2: Option<Arc<pulpit_v2::V2State>>,
    hotkey: Mutex<String>,
    start_minimized: bool,
    settings_path: Option<PathBuf>,
    aidev_config: Option<PathBuf>,
    spotify: Option<pulpit_spotify::Spotify>,
    spotify_path: Option<PathBuf>,
    obs: Option<pulpit_obs::Obs>,
    spotify_playlists: Mutex<Option<(Instant, Vec<pulpit_spotify::Playlist>)>>,
    #[allow(dead_code)]
    tools: Option<Arc<pulpit_tools::ToolManager>>,
    pet: Option<Arc<pulpit_tools::PetManager>>,
    vm_cache: pulpit_host::VmStateCache,
    season: tokio::sync::watch::Sender<pulpit_season::Mode>,
}

impl DesktopState {
    fn backend(&self) -> Result<Arc<SqlBackend>, String> {
        self.backend.clone().ok_or_else(|| {
            "database unavailable - is the original Deckboard app still running?".into()
        })
    }
    fn broadcaster(&self) -> Result<&EditorBroadcaster, String> {
        self.broadcaster
            .as_ref()
            .ok_or_else(|| "database unavailable".into())
    }
    fn v2(&self) -> Result<&Arc<pulpit_v2::V2State>, String> {
        self.v2.as_ref().ok_or_else(|| {
            "protocol v2 unavailable (devices.json or asset store failed to load)".into()
        })
    }
    fn settings_path(&self) -> Result<&PathBuf, String> {
        self.settings_path.as_ref().ok_or_else(|| {
            tr(
                "No settings path (fallback launch).",
                "Brak ścieżki ustawień (uruchomienie awaryjne).",
            )
            .into()
        })
    }
    fn obs(&self) -> Result<&pulpit_obs::Obs, String> {
        self.obs
            .as_ref()
            .ok_or_else(|| tr("OBS is disabled.", "OBS wyłączony.").into())
    }
    fn spotify_path(&self) -> Result<PathBuf, String> {
        self.spotify_path
            .clone()
            .ok_or_else(|| tr("No spotify.json path.", "Brak ścieżki spotify.json.").into())
    }
    fn aidev_path(&self) -> Result<PathBuf, String> {
        self.aidev_config
            .clone()
            .ok_or_else(|| tr("No aidev config path.", "Brak ścieżki konfiguracji aidev.").into())
    }
    fn publish_v2(&self, ops: Vec<BoardOp>) {
        if let Some(v2) = &self.v2 {
            v2.publish_delta(ops);
        }
    }
    /// Publishes the ops `build` maps out for one editor write. Every write
    /// calls this, tablet attached or not: with none attached nothing is
    /// read, mapped or serialized - only the generation moves, which retires
    /// the cached snapshot so the next client syncs boards from after the
    /// write. With a tablet attached the mapping and the delta frame are
    /// built on the blocking pool, off the async runtime.
    async fn publish_v2_built(
        &self,
        build: impl FnOnce(&pulpit_v2::V2State) -> Vec<BoardOp> + Send + 'static,
    ) {
        let Some(v2) = self.v2.clone() else {
            return;
        };
        if v2.hub.count() == 0 {
            v2.invalidate_snapshot();
            return;
        }
        if let Err(e) = blocking(move || v2.publish_delta(build(&v2))).await {
            tracing::error!(error = %e, "v2 delta publish panicked");
        }
    }
    async fn publish_tile_set(&self, board_id: i64, tile_id: i64) {
        self.publish_v2_built(move |v2| v2.tile_set_op(board_id, tile_id).into_iter().collect())
            .await;
    }
    async fn publish_board_set(&self, board_id: i64) {
        self.publish_v2_built(move |v2| v2.board_set_op(board_id).into_iter().collect())
            .await;
    }
    async fn publish_board_set_many(&self, board_ids: &[i64]) {
        let board_ids = board_ids.to_vec();
        self.publish_v2_built(move |v2| {
            board_ids
                .iter()
                .filter_map(|&id| v2.board_set_op(id))
                .collect()
        })
        .await;
    }
}

#[derive(Serialize)]
struct BoardWithButtons {
    #[serde(flatten)]
    board: BoardRow,
    buttons: Vec<ButtonRow>,
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())
}

async fn blocking_try<T: Send + 'static, E: std::fmt::Display + Send + 'static>(
    f: impl FnOnce() -> Result<T, E> + Send + 'static,
) -> Result<T, String> {
    blocking(move || f().map_err(|e| e.to_string())).await?
}

fn read_json_file(path: &Path) -> Value {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null)
}

fn env_path(var: &str, default: PathBuf) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).unwrap_or(default)
}

fn encode_data_url(mime: &str, bytes: &[u8]) -> String {
    format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

fn mark_hidden_now() {
    HIDDEN_SINCE.store(pulpit_v2::unix_millis(), Ordering::Relaxed);
}

fn main_window_visible(app: &AppHandle) -> bool {
    app.get_webview_window("main")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false)
}

pub fn run() {
    let filter =
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    if dirs::home_dir().is_some() {
        let log_dir = pulpit_db::data_dir().join("logs");
        let _ = std::fs::create_dir_all(&log_dir);
        prune_old_logs(&log_dir, "pulpit-desktop.log", 14);
        let (writer, guard) = tracing_appender::non_blocking(tracing_appender::rolling::daily(
            log_dir,
            "pulpit-desktop.log",
        ));
        std::mem::forget(guard);
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_ansi(false)
            .with_writer(writer)
            .init();
    } else {
        tracing_subscriber::fmt().with_env_filter(filter).init();
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .expect("build tokio runtime");
    tauri::async_runtime::set(runtime.handle().clone());
    std::mem::forget(runtime);

    let builder = tauri::Builder::default();
    let builder = if std::env::var_os("PULPIT_NO_SINGLE_INSTANCE").is_none() {
        builder.plugin(tauri_plugin_single_instance::init(|app, _, _| {
            show_main_window(app)
        }))
    } else {
        builder
    };
    builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                mark_hidden_now();
                let _ = window.hide();
            }
        })
        .setup(|app| {
            let state = setup_core(app.handle().clone());
            let start_minimized = state.start_minimized;
            app.manage(state);
            build_tray(app.handle())?;
            if start_minimized {
                tracing::info!("start minimized - the main window is built on first show");
            } else {
                create_main_window(app.handle())?;
            }
            spawn_webview_teardown(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            server_status,
            list_boards,
            create_board,
            update_board,
            delete_board,
            reorder_boards,
            create_button,
            update_button,
            move_button,
            delete_button,
            clear_board,
            exec_button,
            list_audio_devices,
            exec_slider,
            get_settings,
            open_data_dir,
            set_lang,
            set_touch_mode_hotkey,
            set_server_port,
            set_start_minimized,
            get_season,
            set_season,
            get_pet,
            adopt_pet,
            get_vm_state,
            get_autostart,
            set_autostart,
            read_image_data,
            list_known_inputs,
            list_lan_addresses,
            create_pairing_code,
            list_devices,
            revoke_device,
            resolve_operator_ask,
            pending_operator_ask,
            take_pending_touch_toggle,
            adb_devices,
            adb_install_apk,
            install_tablet_update,
            check_for_updates,
            export_boards,
            import_boards,
            aidev_status_config,
            set_aidev_status_config,
            install_update,
            spotify_status,
            spotify_set_client_id,
            spotify_login,
            spotify_logout,
            spotify_playlists,
            spotify_devices,
            media_sessions,
            obs_status,
            obs_apply_config,
            obs_test_connection,
            obs_choices,
            asset_data_url,
            discord_status,
            discord_save_config,
            discord_authorize,
            discord_disconnect,
            vm_supported,
            vm_status,
            vm_set_dll_override,
            vm_reconnect,
            vm_run,
            vm_devices,
            exec_button_gesture,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| match event {
            tauri::RunEvent::ExitRequested {
                code: None, api, ..
            } => api.prevent_exit(),
            tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit => say_goodbye(app),
            _ => {}
        });
}

fn prune_old_logs(log_dir: &Path, prefix: &str, keep_days: u64) {
    let (Ok(entries), Some(cutoff)) = (
        std::fs::read_dir(log_dir),
        std::time::SystemTime::now().checked_sub(Duration::from_secs(keep_days * 86_400)),
    ) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(prefix)
            && name != prefix
            && entry
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|m| m < cutoff)
        {
            if let Err(e) = std::fs::remove_file(entry.path()) {
                tracing::debug!(file = %name, error = %e, "could not prune old log");
            }
        }
    }
}

fn emit_if_visible(app: &AppHandle, event: &str, payload: &Value) -> bool {
    let visible = main_window_visible(app);
    if visible {
        let _ = app.emit(event, payload);
    }
    visible
}

struct DesktopFeed {
    app: AppHandle,
    engine: Option<Arc<pulpit_v2::StateEngine>>,
    hub: Arc<Hub>,
}

impl pulpit_host::ClientFeed for DesktopFeed {
    fn engine_set(&self, key: &str, value: Value) {
        if let Some(engine) = &self.engine {
            engine.set(&pulpit_v2::ext_channel(key), value);
        }
    }
    async fn broadcast_status(&self, payload: &str) {
        self.hub.broadcast("app_status_update", Some(payload)).await;
    }
    fn emit_status(&self, payload: &Value) -> bool {
        emit_if_visible(&self.app, "app-status-update", payload)
    }
    fn has_legacy_clients(&self) -> bool {
        self.hub.try_len().unwrap_or(1) > 0
    }
    fn legacy_connect_count(&self) -> u64 {
        self.hub.connect_count()
    }
}

fn setup_core(app: AppHandle) -> DesktopState {
    let _runtime = tauri::async_runtime::handle().inner().enter();
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(exe.with_extension("exe.old"));
    }
    let data_dir = pulpit_db::data_dir();
    let settings_path = data_dir.join("editor.json");
    let aidev_config = env_path("PULPIT_AIDEV_CONFIG", data_dir.join("aidev.json"));
    let stored_editor = read_json_file(&settings_path);
    let port = effective_port(
        std::env::var("PULPIT_PORT").ok().as_deref(),
        stored_editor.get("port"),
    );
    let start_minimized = stored_flag(&stored_editor, "start_minimized");
    let (season, season_rx) =
        tokio::sync::watch::channel(pulpit_season::Mode::from_editor_json(&stored_editor));

    let db_path = std::env::var_os("PULPIT_DB").map(PathBuf::from);
    let db = match pulpit_db::Db::open_read_write(db_path.as_deref()) {
        Ok(db) => db,
        Err(e) => {
            tracing::error!("cannot open database read-write: {e}");
            return DesktopState {
                backend: None,
                broadcaster: None,
                hub: None,
                ext: None,
                port,
                v2: None,
                hotkey: Mutex::new(DEFAULT_HOTKEY.into()),
                start_minimized,
                settings_path: None,
                aidev_config: Some(aidev_config),
                spotify: None,
                spotify_path: None,
                obs: None,
                spotify_playlists: Mutex::new(None),
                tools: None,
                pet: None,
                vm_cache: Arc::new(Mutex::new(serde_json::Map::new())),
                season,
            };
        }
    };

    let spotify_path = env_path("PULPIT_SPOTIFY_CONFIG", data_dir.join("spotify.json"));
    let spotify = pulpit_spotify::SpotifyConfig::load(&spotify_path)
        .map_err(|e| {
            tracing::error!("spotify.json exists but cannot be read: {e} - Spotify disabled")
        })
        .ok()
        .map(|cfg| pulpit_spotify::Spotify::new(cfg, spotify_path.clone()));

    let obs_path = env_path("PULPIT_OBS_CONFIG", data_dir.join("obs.json"));
    let obs_config = pulpit_obs::ObsConfig::load(&obs_path).unwrap_or_else(|e| {
        tracing::error!("obs.json exists but cannot be read: {e} - starting from defaults");
        pulpit_obs::ObsConfig::default()
    });
    let (obs_push_tx, obs_push_rx) = tokio::sync::mpsc::unbounded_channel();
    let obs_handle = pulpit_obs::Obs::new(obs_config, Some(obs_path), obs_push_tx);

    let settings = read_json_file(&data_dir.join("settings.json"));
    let ext_dir = env_path("PULPIT_EXT_DIR", data_dir.join("extensions"));
    let (ext_manager, ext_events) =
        ExtManager::load(&ext_dir, &settings, &pulpit_host::native_replaced());
    for (package, name, error) in ext_manager.summary() {
        match error {
            Some(e) => tracing::warn!(package, name, error = e, "extension disabled"),
            None => tracing::info!(package, name, "extension ready"),
        }
    }
    pulpit_host::register_inputs(&ext_manager);

    let hub = Arc::new(Hub::new());
    let (tools, tools_rx) = pulpit_tools::spawn_tools(data_dir.join("tools.json"), hub.clone());
    let (tools_board_tx, mut tools_board_rx) = tokio::sync::mpsc::unbounded_channel::<i64>();
    tools.set_board_sink(tools_board_tx);
    let app_for_tools = app.clone();
    spawn(async move {
        while let Some(board) = tools_board_rx.recv().await {
            let _ = app_for_tools.emit("change-board", board);
        }
    });

    let (pet, pet_rx) = pulpit_tools::spawn_pet(data_dir.join("pet.json"));
    let (discord_push_tx, discord_push_rx) = tokio::sync::mpsc::unbounded_channel();
    let (vm_push_tx, vm_push_rx) = tokio::sync::mpsc::unbounded_channel();
    let backend = Arc::new(
        SqlBackend::new(db)
            .with_extensions(ext_manager.clone())
            .with_discord(
                pulpit_discord::DiscordConfig::from_settings(&settings),
                data_dir.join("settings.json"),
                Some(discord_push_tx),
            )
            .with_voicemeeter_override(pulpit_vm::load_dll_override(&settings))
            .with_voicemeeter_push(Some(vm_push_tx))
            .with_spotify(spotify.clone())
            .with_tools(Some(tools.clone()))
            .with_pet(Some(pet.clone()))
            .with_obs(Some(obs_handle.clone())),
    );
    let broadcaster = EditorBroadcaster::new(hub.clone(), backend.clone());
    backend.warm_discord();

    let (tools_c, backend_c) = (tools.clone(), backend.clone());
    spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(600));
        loop {
            interval.tick().await;
            let b = backend_c.clone();
            tools_c.clean_deleted(
                &blocking(move || b.all_button_ids())
                    .await
                    .unwrap_or_default(),
            );
        }
    });

    let v2 = match (
        pulpit_v2::DeviceStore::load(data_dir.join("devices.json")),
        pulpit_v2::AssetStore::open(data_dir.join("assets")),
    ) {
        (Ok(devices), Ok(assets)) => {
            tracing::info!("protocol v2 ready on the shared port");
            Some(Arc::new(pulpit_v2::V2State {
                hub: Arc::new(pulpit_v2::V2Hub::new()),
                backend: backend.clone() as Arc<dyn Backend>,
                devices: Arc::new(devices),
                pairing: Arc::new(pulpit_v2::Pairing::new()),
                assets: Arc::new(assets),
                engine: Arc::new(pulpit_v2::StateEngine::new(pulpit_proto::SERIES_CAP)),
                generation: pulpit_v2::Generation::starting_at(1),
                boards_cache: Default::default(),
                pair_requests: Default::default(),
                config: Default::default(),
            }))
        }
        (Err(e), _) | (_, Err(e)) => {
            tracing::error!("protocol v2 disabled: {e}");
            None
        }
    };
    let art_lru = Arc::new(pulpit_host::art::SharedArtLru::new());
    if let Some(v2) = &v2 {
        let (a1, a2) = (app.clone(), app.clone());
        v2.pairing
            .set_trust_gate(move |name| ask_operator(&a1, "trust", name, None));
        v2.pairing.set_pair_request_gate(move |name, code| {
            ask_operator(&a2, "pair-request", name, Some(code.to_string()))
        });
        spawn(pulpit_v2::run_flusher(
            v2.engine.clone(),
            v2.hub.clone(),
            v2.config.patch_interval,
        ));
    }
    if std::env::var_os("PULPIT_NO_DISCOVERY").is_none() {
        match pulpit_v2::discovery::advertise(port, env!("CARGO_PKG_VERSION")) {
            Ok(d) => std::mem::forget(d),
            Err(e) => tracing::warn!("mDNS advertisement failed: {e}"),
        }
    }

    spawn(pulpit_host::activity_loop(
        ext_manager.clone(),
        hub.clone(),
        v2.as_ref().map(|v2| v2.hub.clone()),
    ));

    let feed = Arc::new(DesktopFeed {
        app: app.clone(),
        engine: v2.as_ref().map(|v2| v2.engine.clone()),
        hub: hub.clone(),
    });
    spawn(pulpit_host::forward_ext_events(feed.clone(), ext_events));
    let make_consumers = || {
        let app_c = app.clone();
        let extra: Arc<dyn Fn() -> usize + Send + Sync> =
            Arc::new(move || main_window_visible(&app_c) as usize);
        pulpit_host::consumer_reader(hub.clone(), v2.as_ref().map(|v| v.hub.clone()), Some(extra))
    };
    spawn(pulpit_host::speaker_watch(
        feed.clone(),
        backend.clone() as Arc<dyn Backend>,
        make_consumers(),
    ));
    let vm_board_gen: Arc<dyn Fn() -> u64 + Send + Sync> = {
        let v2_gen = v2.clone();
        Arc::new(move || v2_gen.as_ref().map_or(0, |s| s.generation.get()))
    };
    let vm_cache: pulpit_host::VmStateCache = Arc::new(Mutex::new(serde_json::Map::new()));
    spawn(pulpit_host::voicemeeter_watch(
        feed.clone(),
        backend.clone() as Arc<dyn Backend>,
        make_consumers(),
        vm_board_gen,
        vm_push_rx,
        Some(vm_cache.clone()),
        v2.is_none(),
    ));
    for rx in [
        pulpit_sysinfo::spawn_push(make_consumers()),
        pulpit_aidev::spawn_push(pulpit_host::aidev_paths(aidev_config.clone())),
        tools_rx,
        pet_rx,
        discord_push_rx,
        pulpit_season::spawn_push(season_rx),
        obs_push_rx,
    ] {
        spawn(pulpit_host::forward_producer(feed.clone(), rx));
    }

    let assets = v2.as_ref().map(|v2| v2.assets.clone());
    match &spotify {
        Some(sp) => spawn(pulpit_host::spotify::forward_spotify(
            feed.clone(),
            pulpit_spotify::spawn_push(sp.clone(), make_consumers()),
            assets.clone(),
            art_lru.clone(),
        )),
        None => spawn(pulpit_host::spotify::forward_spotify_disabled(feed.clone())),
    };
    spawn(pulpit_host::media::forward_media(
        feed,
        pulpit_os::media::spawn_push(make_consumers()),
        assets,
        art_lru,
    ));

    let state = Arc::new(AppState {
        hub: hub.clone(),
        backend: backend.clone() as Arc<dyn Backend>,
    });
    let app_router = match &v2 {
        Some(v2) => pulpit_legacy::router(state.clone()).merge(pulpit_v2::router(v2.clone())),
        None => pulpit_legacy::router(state.clone()),
    };
    let v2_reaper = v2
        .as_ref()
        .map(|v2| (v2.hub.clone(), v2.config.ping_interval));
    spawn(async move {
        let addr = std::net::SocketAddr::from(([0, 0, 0, 0], port));
        let listener = loop {
            match tokio::net::TcpListener::bind(addr).await {
                Ok(l) => break l,
                Err(e) => {
                    tracing::error!("cannot bind {addr}: {e} - retrying in 5 s");
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
        };
        tracing::info!("legacy server listening on {addr} (legacy /socket.io/ + v2 /v2/ws)");
        let hub_reaper = state.hub.clone();
        spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(30));
            loop {
                interval.tick().await;
                hub_reaper.reap(75).await;
            }
        });
        if let Some((v2_hub, ping_interval)) = v2_reaper {
            spawn(pulpit_v2::run_reaper(v2_hub, ping_interval));
        }
        if let Err(e) = axum::serve(
            listener,
            app_router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .tcp_nodelay(true)
        .await
        {
            tracing::error!("legacy server stopped: {e}");
        }
    });

    let mut hotkey = stored_editor
        .get("hotkey")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_HOTKEY)
        .to_string();
    if let Err(e) = register_touch_mode_hotkey(&app, &hotkey) {
        tracing::warn!("stored hotkey unusable ({e}) - falling back to {DEFAULT_HOTKEY}");
        hotkey = if register_touch_mode_hotkey(&app, DEFAULT_HOTKEY).is_ok() {
            DEFAULT_HOTKEY.to_string()
        } else {
            tracing::error!("default hotkey also unusable - no hotkey registered");
            String::new()
        };
    }

    DesktopState {
        backend: Some(backend),
        broadcaster: Some(broadcaster),
        hub: Some(hub),
        ext: Some(ext_manager),
        port,
        v2,
        hotkey: Mutex::new(hotkey),
        start_minimized,
        settings_path: Some(settings_path),
        aidev_config: Some(aidev_config),
        spotify,
        spotify_path: Some(spotify_path),
        obs: Some(obs_handle),
        spotify_playlists: Mutex::new(None),
        tools: Some(tools),
        pet: Some(pet),
        vm_cache,
        season,
    }
}

// ---- tray, window & hotkey -------------------------------------------------

fn webview_teardown_after() -> Duration {
    std::env::var("PULPIT_WEBVIEW_TEARDOWN_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(10 * 60))
}

fn spawn_webview_teardown(app: AppHandle) {
    spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(30));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            let hidden_at = HIDDEN_SINCE.load(Ordering::Relaxed);
            if hidden_at == 0 {
                continue;
            }
            let hidden_for = pulpit_v2::unix_millis().saturating_sub(hidden_at);
            if hidden_for < webview_teardown_after().as_millis() as u64 {
                continue;
            }
            match app.get_webview_window("main") {
                Some(w) => match w.is_visible() {
                    Ok(false) => {
                        tracing::info!(
                            hidden_for_secs = hidden_for / 1000,
                            "window hidden too long - tearing the WebView down"
                        );
                        HIDDEN_SINCE.store(0, Ordering::Relaxed);
                        let _ = w.destroy();
                    }
                    Ok(true) => HIDDEN_SINCE.store(0, Ordering::Relaxed),
                    Err(_) => {}
                },
                None => HIDDEN_SINCE.store(0, Ordering::Relaxed),
            }
        }
    });
}

fn show_main_window(app: &AppHandle) {
    HIDDEN_SINCE.store(0, Ordering::Relaxed);
    match app.get_webview_window("main") {
        Some(w) => {
            let _ = w.unminimize();
            let _ = w.show();
            let _ = w.set_focus();
            // Push the current pet snapshot on restore: events emitted while the window was
            // hidden were dropped by `emit_if_visible`, and a settled/dead pet will not push
            // again on its own.
            if let Some(snap) = app
                .try_state::<DesktopState>()
                .and_then(|s| s.pet.as_ref().and_then(|p| p.get()))
            {
                let _ = w.emit(
                    "app-status-update",
                    json!({ "app": "APP_CUSTOM_VALUE", "data": { "pet": snap } }),
                );
            }
        }
        None => {
            tracing::info!("rebuilding the main window WebView");
            if let Err(e) = create_main_window(app) {
                tracing::error!("could not rebuild the main window: {e}");
            }
        }
    }
}

fn say_goodbye(app: &AppHandle) {
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::Relaxed) {
        return;
    }
    if let Some(pet) = app.try_state::<DesktopState>().and_then(|s| s.pet.clone()) {
        pet.flush();
    }
    let Some(hub) = app
        .try_state::<DesktopState>()
        .and_then(|s| s.v2.as_ref().map(|v| v.hub.clone()))
    else {
        return;
    };
    tracing::info!(
        sessions = hub.count(),
        "exiting - saying goodbye to v2 tablets"
    );
    hub.shutdown();
    std::thread::sleep(SHUTDOWN_FLUSH_GRACE);
}

fn create_main_window(app: &AppHandle) -> tauri::Result<()> {
    tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::default())
        .title("Pulpit")
        .inner_size(1280.0, 800.0)
        .min_inner_size(900.0, 600.0)
        .theme(Some(tauri::Theme::Dark))
        .disable_drag_drop_handler()
        .additional_browser_args(
            "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection \
             --disable-background-networking --disable-component-update \
             --disk-cache-size=33554432",
        )
        .build()?;
    Ok(())
}

fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    use tauri::menu::{CheckMenuItem, Menu, MenuItem};
    use tauri_plugin_autostart::ManagerExt;

    let show_hide = MenuItem::with_id(app, "show-hide", "Show / Hide", true, None::<&str>)?;
    let touch = MenuItem::with_id(app, "touch-mode", "Toggle Touch Mode", true, None::<&str>)?;
    let launch = CheckMenuItem::with_id(
        app,
        "autostart",
        "Launch at startup",
        true,
        app.autolaunch().is_enabled().unwrap_or(false),
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, "quit", "Quit Pulpit", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show_hide, &touch, &launch, &quit])?;
    let launch_item = launch.clone();
    tauri::tray::TrayIconBuilder::with_id("main-tray")
        .icon(app.default_window_icon().expect("app icon").clone())
        .tooltip("Pulpit")
        .menu(&menu)
        .on_menu_event(move |app, event| match event.id().as_ref() {
            "show-hide" => toggle_main_window(app),
            "touch-mode" => toggle_touch_mode(app),
            "autostart" => {
                let al = app.autolaunch();
                let enabled = al.is_enabled().unwrap_or(false);
                match if enabled { al.disable() } else { al.enable() } {
                    Ok(()) => {
                        let _ = launch_item.set_checked(!enabled);
                    }
                    Err(e) => tracing::warn!(error = %e, "could not toggle autostart"),
                }
            }
            "quit" => {
                say_goodbye(app);
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let tauri::tray::TrayIconEvent::Click {
                button: tauri::tray::MouseButton::Left,
                button_state: tauri::tray::MouseButtonState::Up,
                ..
            } = event
            {
                toggle_main_window(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

fn is_window_shown_state(visible: bool, minimized: bool) -> bool {
    visible && !minimized
}

fn is_window_shown(window: &WebviewWindow) -> bool {
    is_window_shown_state(
        window.is_visible().unwrap_or(false),
        window.is_minimized().unwrap_or(false),
    )
}

fn toggle_main_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        if is_window_shown(&w) && w.is_focused().unwrap_or(false) {
            mark_hidden_now();
            let _ = w.hide();
            return;
        }
    }
    show_main_window(app);
}

fn toggle_touch_mode(app: &AppHandle) {
    match app.get_webview_window("main") {
        Some(w) => {
            let _ = w.show();
            let _ = app.emit("toggle-touch-mode", ());
        }
        None => {
            tracing::info!("rebuilding the main window WebView for the touch toggle");
            if let Err(e) = create_main_window(app) {
                tracing::error!("could not rebuild the main window: {e}");
                return;
            }
            PENDING_TOUCH_TOGGLE.store(true, Ordering::Relaxed);
        }
    }
}

fn register_touch_mode_hotkey(app: &AppHandle, combo: &str) -> Result<(), String> {
    use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};
    let shortcut = combo.parse::<Shortcut>().map_err(|_| {
        let msg = format!("invalid hotkey \"{combo}\" - use e.g. Ctrl+Alt+D");
        tracing::warn!("{msg}");
        msg
    })?;
    app.global_shortcut()
        .on_shortcut(shortcut, |app, _, event| {
            if event.state() == ShortcutState::Pressed
                && app
                    .get_webview_window("main")
                    .as_ref()
                    .is_some_and(is_window_shown)
            {
                toggle_touch_mode(app);
            }
        })
        .map_err(|e| {
            let msg = format!("could not register hotkey \"{combo}\": {e}");
            tracing::warn!("{msg}");
            msg
        })
}

enum HotkeyPlan {
    Noop,
    Register,
}

fn hotkey_plan(old: &str, new: &str) -> Result<HotkeyPlan, String> {
    let new_sc: tauri_plugin_global_shortcut::Shortcut = new
        .parse()
        .map_err(|_| format!("invalid shortcut \"{new}\" - use e.g. Ctrl+Alt+D"))?;
    Ok(
        match old.parse::<tauri_plugin_global_shortcut::Shortcut>() {
            Ok(old_sc) if old_sc == new_sc => HotkeyPlan::Noop,
            _ => HotkeyPlan::Register,
        },
    )
}

// ---- status, inputs, images, pairing, operator asks ------------------------

#[tauri::command]
async fn server_status(app: AppHandle, state: State<'_, DesktopState>) -> Result<Value, String> {
    let clients = match &state.hub {
        Some(h) => h.len().await,
        None => 0,
    };
    Ok(json!({
        "dbOk": state.backend.is_some(), "port": state.port,
        "clients": clients, "version": app.package_info().version.to_string(),
    }))
}

#[tauri::command]
fn get_autostart(app: AppHandle) -> bool {
    use tauri_plugin_autostart::ManagerExt;
    app.autolaunch().is_enabled().unwrap_or(false)
}

#[tauri::command]
fn set_autostart(app: AppHandle, enable: bool) -> Result<(), String> {
    use tauri_plugin_autostart::ManagerExt;
    let al = app.autolaunch();
    (if enable { al.enable() } else { al.disable() }).map_err(|e| e.to_string())
}

#[tauri::command]
fn list_known_inputs(state: State<'_, DesktopState>) -> Vec<Value> {
    let mut out = Vec::new();
    if let Some(ext) = &state.ext {
        for i in ext.inputs() {
            out.push(json!({
                "value": i.value, "label": i.label, "icon": i.icon, "color": i.color,
                "mode": i.mode, "command": i.command, "source": "extension", "extension": i.extension,
                "fields": i.fields.iter().map(|f| json!({
                    "kind": f.kind, "label": f.label, "key": f.key,
                    "items": f.items.iter().map(|(v, l)| json!({ "value": v, "label": l })).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
            }));
        }
    }
    let mut push_dev = |value: &str, icon: Option<&str>, color: &str, mode: Option<&str>| {
        out.push(json!({ "value": value, "icon": icon, "color": color, "mode": mode, "command": Value::Null, "source": "device" }));
    };
    for (v, i, _, c) in pulpit_vm::input_declarations() {
        push_dev(v, i, c, None);
    }
    for decls in [
        pulpit_discord::input_declarations(),
        pulpit_spotify::input_declarations(),
        pulpit_os::media::input_declarations(),
    ] {
        for (v, i, c, m) in decls {
            push_dev(v, Some(i), c, m);
        }
    }
    out
}

#[tauri::command]
async fn read_image_data(path: String) -> Result<String, String> {
    blocking_try(move || read_image_data_blocking(&path)).await
}

fn read_image_data_blocking(path: &str) -> Result<String, String> {
    use std::io::Read as _;
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        _ => return Err(format!("unsupported image type \".{ext}\"")),
    };
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(IMAGE_READ_CAP_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > IMAGE_READ_CAP_BYTES {
        return Err(format!(
            "image \".{ext}\" is larger than 10 MiB - pick a smaller file"
        ));
    }
    Ok(encode_data_url(mime, &bytes))
}

#[derive(Serialize)]
struct LanAddress {
    name: String,
    ipv4: String,
    qr: String,
}

fn qr_data_url(text: &str) -> Option<String> {
    use qrcode::render::svg::Color;
    let svg = qrcode::QrCode::new(text.as_bytes())
        .ok()?
        .render::<Color>()
        .dark_color(Color("#242424"))
        .light_color(Color("#ffffff"))
        .build();
    Some(encode_data_url("image/svg+xml", svg.as_bytes()))
}

fn lan_ipv4s() -> Vec<(String, String)> {
    let Ok(ifaces) = if_addrs::get_if_addrs()
        .map_err(|e| tracing::warn!("cannot enumerate network interfaces: {e}"))
    else {
        return Vec::new();
    };
    let mut out: Vec<(String, String)> = Vec::new();
    for iface in &ifaces {
        if let if_addrs::IfAddr::V4(ref v4) = iface.addr {
            let ipv4 = v4.ip.to_string();
            if !iface.is_loopback() && iface.is_oper_up() && !out.iter().any(|(_, s)| s == &ipv4) {
                out.push((iface.name.clone(), ipv4));
            }
        }
    }
    out
}

#[tauri::command]
fn list_lan_addresses() -> Vec<LanAddress> {
    lan_ipv4s()
        .into_iter()
        .filter_map(|(name, ipv4)| {
            Some(LanAddress {
                name,
                qr: qr_data_url(&ipv4)?,
                ipv4,
            })
        })
        .collect()
}

#[derive(Serialize)]
struct PairingOffer {
    code: String,
    expires_in_secs: u64,
    addresses: Vec<LanAddress>,
}

fn pairing_shape(ip: &str, port: u16, code: &str) -> String {
    format!("pulpit://{ip}:{port}?pair={code}")
}

#[tauri::command]
fn create_pairing_code(state: State<'_, DesktopState>) -> Result<PairingOffer, String> {
    let code = state.v2()?.pairing.new_code();
    let addresses = lan_ipv4s()
        .into_iter()
        .map(|(name, ipv4)| LanAddress {
            qr: qr_data_url(&pairing_shape(&ipv4, state.port, &code)).unwrap_or_default(),
            name,
            ipv4,
        })
        .collect();
    tracing::info!("{}", pulpit_v2::pair_minted_message());
    Ok(PairingOffer {
        code,
        expires_in_secs: pulpit_v2::PAIR_CODE_TTL.as_secs(),
        addresses,
    })
}

fn pending_asks() -> &'static Mutex<PendingAsks> {
    static PENDING: OnceLock<Mutex<PendingAsks>> = OnceLock::new();
    PENDING.get_or_init(Default::default)
}

#[derive(Default)]
struct PendingAsks {
    senders: HashMap<String, std::sync::mpsc::Sender<bool>>,
    latest: Option<(String, Value)>,
}

impl PendingAsks {
    fn park(&mut self, id: &str, tx: std::sync::mpsc::Sender<bool>, payload: Value) {
        self.senders.insert(id.to_string(), tx);
        self.latest = Some((id.to_string(), payload));
    }
    fn take(&mut self, id: &str) -> Option<std::sync::mpsc::Sender<bool>> {
        if self.latest.as_ref().is_some_and(|(lid, _)| lid == id) {
            self.latest = None;
        }
        self.senders.remove(id)
    }
    fn latest(&self) -> Option<Value> {
        self.latest.as_ref().map(|(_, p)| p.clone())
    }
}

fn ask_operator(app: &AppHandle, kind: &str, name: &str, code: Option<String>) -> bool {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let id = format!(
        "ask-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let (tx, rx) = std::sync::mpsc::channel();
    let payload = json!({ "id": id, "kind": kind, "name": name, "code": code });
    pending_asks()
        .lock()
        .expect("asks poisoned")
        .park(&id, tx, payload.clone());
    if let Err(e) = app.emit("operator-ask", payload) {
        tracing::warn!(error = %e, "operator ask: webview emit failed - denying");
        pending_asks().lock().expect("asks poisoned").take(&id);
        return false;
    }
    tracing::info!(kind, name, "operator ask shown in the editor");
    let answer = rx.recv_timeout(OPERATOR_ASK_TIMEOUT).unwrap_or_else(|_| {
        tracing::warn!(kind, name, "operator ask unanswered - denying");
        false
    });
    pending_asks().lock().expect("asks poisoned").take(&id);
    answer
}

#[tauri::command]
fn resolve_operator_ask(id: String, approved: bool) -> Result<(), String> {
    pending_asks()
        .lock()
        .expect("asks poisoned")
        .take(&id)
        .ok_or_else(|| "no such ask (already resolved or expired)".to_string())?
        .send(approved)
        .map_err(|_| "ask already gone".to_string())
}

#[tauri::command]
fn take_pending_touch_toggle() -> bool {
    PENDING_TOUCH_TOGGLE.swap(false, Ordering::Relaxed)
}

#[tauri::command]
fn pending_operator_ask() -> Option<Value> {
    pending_asks().lock().expect("asks poisoned").latest()
}

#[derive(Serialize)]
struct DeviceInfo {
    id: String,
    name: String,
    created: u64,
    last_seen: u64,
}

fn device_infos(devices: &pulpit_v2::DeviceStore) -> Vec<DeviceInfo> {
    devices
        .list()
        .into_iter()
        .map(|d| DeviceInfo {
            id: d.id,
            name: d.name,
            created: d.created,
            last_seen: d.last_seen,
        })
        .collect()
}

fn revoke_and_teardown(devices: &pulpit_v2::DeviceStore, hub: &pulpit_v2::V2Hub, id: &str) -> bool {
    let removed = devices.revoke(id);
    if removed {
        let closed = hub.close_device_sessions(id);
        tracing::info!(device = id, closed, "device revoked: live sessions closed");
    }
    removed
}

#[tauri::command]
async fn list_devices(state: State<'_, DesktopState>) -> Result<Vec<DeviceInfo>, String> {
    let v2 = state.v2()?.clone();
    blocking(move || device_infos(&v2.devices)).await
}

#[tauri::command]
async fn revoke_device(id: String, state: State<'_, DesktopState>) -> Result<bool, String> {
    let v2 = state.v2()?.clone();
    blocking(move || revoke_and_teardown(&v2.devices, &v2.hub, &id)).await
}

// ---- ADB sideload + updates ------------------------------------------------

type ChildOutput = (std::process::ExitStatus, Vec<u8>, Vec<u8>);

fn output_with_timeout(
    mut cmd: std::process::Command,
    timeout: Duration,
) -> std::io::Result<Option<ChildOutput>> {
    use std::io::Read;
    use std::process::Stdio;
    use std::sync::mpsc;

    fn spawn_reader<R: Read + Send + 'static>(mut pipe: R) -> mpsc::Receiver<Vec<u8>> {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            let _ = tx.send(buf);
        });
        rx
    }

    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let (out_rx, err_rx) = (
        child.stdout.take().map(spawn_reader),
        child.stderr.take().map(spawn_reader),
    );
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            let take = |rx: Option<mpsc::Receiver<Vec<u8>>>| {
                rx.and_then(|r| r.recv_timeout(Duration::from_secs(1)).ok())
                    .unwrap_or_default()
            };
            return Ok(Some((status, take(out_rx), take(err_rx))));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn run_adb(args: &[&str]) -> Result<(bool, String), String> {
    let mut cmd = std::process::Command::new("adb");
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let timeout = Duration::from_secs(if args.contains(&"install") { 180 } else { 20 });
    let Some((status, stdout, stderr)) = output_with_timeout(cmd, timeout).map_err(|e| {
        trf!(
            "adb not found in PATH: {e}",
            "adb nie znaleziony w PATH: {e}"
        )
    })?
    else {
        return Err(trf!(
            "adb did not answer within {} s",
            "adb nie odpowiedział w ciągu {} s",
            timeout.as_secs()
        ));
    };
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&stdout),
        String::from_utf8_lossy(&stderr)
    )
    .trim()
    .to_string();
    Ok((status.success(), text))
}

fn parse_adb_devices(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter(|l| !l.starts_with('*'))
        .filter_map(|l| {
            let p: Vec<&str> = l.split_whitespace().collect();
            (p.len() == 2 && p[1] != "devices").then(|| (p[0].to_string(), p[1].to_string()))
        })
        .collect()
}

#[tauri::command]
async fn adb_devices() -> Result<Vec<String>, String> {
    blocking_try(|| {
        let (_, text) = run_adb(&["devices"])?;
        Ok::<_, String>(
            parse_adb_devices(&text)
                .into_iter()
                .map(|(s, st)| format!("{s} ({st})"))
                .collect(),
        )
    })
    .await
}

fn explain_adb_install_failure(output: &str) -> Option<&'static str> {
    [
        (
            "INSTALL_FAILED_UPDATE_INCOMPATIBLE",
            tr(
                "The tablet has a Pulpit build signed with a different key (e.g. a developer build). Uninstall the app on the tablet, install again and pair the tablet again.",
                "Na tablecie jest Pulpit podpisany innym kluczem (np. wersja deweloperska). Odinstaluj aplikację na tablecie, zainstaluj ponownie i sparuj tablet od nowa.",
            ),
        ),
        (
            "INSTALL_FAILED_VERSION_DOWNGRADE",
            tr(
                "A newer version than the one being installed is already on the tablet. Uninstall the app on the tablet if you want to go back to an older one.",
                "Na tablecie jest nowsza wersja niż instalowana. Odinstaluj aplikację na tablecie, jeśli chcesz wrócić do starszej.",
            ),
        ),
        (
            "INSTALL_FAILED_INSUFFICIENT_STORAGE",
            tr(
                "There is not enough storage on the tablet to install.",
                "Na tablecie brakuje miejsca na instalację.",
            ),
        ),
    ]
    .into_iter()
    .find(|(code, _)| output.contains(code))
    .map(|(_, msg)| msg)
}

fn adb_install(serial: Option<&str>, path: &str) -> Result<String, String> {
    let mut args = Vec::new();
    if let Some(s) = serial {
        args.extend(["-s", s]);
    }
    args.extend(["install", "-r", path]);
    let (ok, text) = run_adb(&args)?;
    if ok && text.contains("Success") {
        Ok(text)
    } else if text.is_empty() {
        Err(tr(
            "adb install failed (no output)",
            "adb install nie powiodł się (brak wyjścia)",
        )
        .into())
    } else if let Some(msg) = explain_adb_install_failure(&text) {
        Err(format!("{msg}\n\n{text}"))
    } else {
        Err(text)
    }
}

#[tauri::command]
async fn adb_install_apk(path: String) -> Result<String, String> {
    if !path.to_lowercase().ends_with(".apk") {
        return Err(tr("Choose a .apk file.", "Wybierz plik .apk.").into());
    }
    if !Path::new(&path).exists() {
        return Err(trf!(
            "The file does not exist: {path}",
            "Plik nie istnieje: {path}"
        ));
    }
    blocking_try(move || adb_install(None, &path)).await
}

fn parse_version_name(dumpsys: &str) -> Option<String> {
    dumpsys
        .lines()
        .find_map(|l| l.trim().strip_prefix("versionName="))
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn resolve_update_url(stored: Option<&str>) -> Option<String> {
    match stored.map(str::trim) {
        Some("off") => None,
        Some(s) if !s.is_empty() => Some(s.to_string()),
        _ => Some(DEFAULT_UPDATE_URL.to_string()),
    }
}

fn update_feed_and_dir(state: &DesktopState) -> Result<(String, PathBuf), String> {
    let path = state.settings_path()?;
    let feed = resolve_update_url(
        read_json_file(path)
            .get("update_url")
            .and_then(Value::as_str),
    )
    .ok_or_else(|| {
        tr(
            "Update checking is disabled (update_url: \"off\").",
            "Sprawdzanie aktualizacji jest wyłączone (update_url: \"off\").",
        )
        .to_string()
    })?;
    Ok((
        feed,
        path.parent()
            .unwrap_or_else(|| Path::new("."))
            .join("updates"),
    ))
}

struct UpdateManifest {
    version: String,
    url: String,
    sha256: String,
    apk: Option<ApkAsset>,
}

struct ApkAsset {
    url: String,
    sha256: String,
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn parse_signed_asset(
    m: &Value,
    url: &str,
    sha_key: &str,
    https_err: &'static str,
    missing_sha_err: &'static str,
    bad_sha_err: &'static str,
) -> Result<(String, String), String> {
    if !url.starts_with("https://") {
        return Err(https_err.into());
    }
    let sha = m
        .get(sha_key)
        .and_then(Value::as_str)
        .ok_or(missing_sha_err)?;
    if !is_sha256_hex(sha) {
        return Err(bad_sha_err.into());
    }
    Ok((url.to_string(), sha.to_string()))
}

fn parse_update_manifest(text: &str) -> Result<UpdateManifest, String> {
    let m: Value = serde_json::from_str(text).map_err(|e| {
        trf!(
            "The manifest is not valid JSON: {e}",
            "Manifest nie jest JSON-em: {e}"
        )
    })?;
    let version = m
        .get("version")
        .and_then(Value::as_str)
        .ok_or(tr(
            "The manifest has no \"version\" field.",
            "Manifest nie ma pola \"version\".",
        ))?
        .to_string();
    let raw_url = m.get("url").and_then(Value::as_str).unwrap_or("");
    if raw_url.is_empty() {
        return Err(tr(
            "The manifest has no \"url\" field.",
            "Manifest nie ma pola \"url\".",
        )
        .into());
    }
    let (url, sha256) = parse_signed_asset(
        &m,
        raw_url,
        "sha256",
        tr(
            "The update file URL must be HTTPS.",
            "Adres pliku aktualizacji musi być HTTPS.",
        ),
        tr(
            "The manifest has no \"sha256\" field - without a checksum the install is refused.",
            "Manifest nie ma pola \"sha256\" - bez sumy kontrolnej odmowa instalacji.",
        ),
        tr(
            "The manifest's \"sha256\" field is not a checksum (64 hex characters).",
            "Pole \"sha256\" manifestu nie jest sumą kontrolną (64 znaki hex).",
        ),
    )?;
    let apk = match m.get("apk_url").and_then(Value::as_str) {
        None => None,
        Some(u) => {
            let (url, sha256) = parse_signed_asset(
                &m,
                u,
                "apk_sha256",
                tr("The APK URL must be HTTPS.", "Adres APK musi być HTTPS."),
                tr(
                    "The manifest has \"apk_url\" without \"apk_sha256\" - the install is refused.",
                    "Manifest ma \"apk_url\" bez \"apk_sha256\" - odmowa instalacji.",
                ),
                tr(
                    "The manifest's \"apk_sha256\" field is not a checksum (64 hex characters).",
                    "Pole \"apk_sha256\" manifestu nie jest sumą kontrolną (64 znaki hex).",
                ),
            )?;
            Some(ApkAsset { url, sha256 })
        }
    };
    Ok(UpdateManifest {
        version,
        url,
        sha256,
        apk,
    })
}

fn fetch_manifest(url: &str) -> Result<UpdateManifest, String> {
    let mut resp = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .new_agent()
        .get(url)
        .call()
        .map_err(|e| {
            trf!(
                "Could not download the manifest: {e}",
                "Nie udało się pobrać manifestu: {e}"
            )
        })?;
    let text = resp.body_mut().read_to_string().map_err(|e| {
        trf!(
            "Could not read the manifest: {e}",
            "Nie udało się odczytać manifestu: {e}"
        )
    })?;
    parse_update_manifest(&text)
}

fn version_newer(latest: &str, current: &str) -> bool {
    let parse = |s: &str| -> Vec<u64> {
        s.trim()
            .trim_start_matches('v')
            .split('.')
            .map(|p| p.trim().parse().unwrap_or(0))
            .collect()
    };
    let (l, c) = (parse(latest), parse(current));
    (0..l.len().max(c.len()))
        .find_map(|i| {
            let (a, b) = (
                l.get(i).copied().unwrap_or(0),
                c.get(i).copied().unwrap_or(0),
            );
            (a != b).then_some(a > b)
        })
        .unwrap_or(false)
}

#[tauri::command]
async fn check_for_updates(state: State<'_, DesktopState>) -> Result<Value, String> {
    let (url, _) = update_feed_and_dir(&state)?;
    let current = env!("CARGO_PKG_VERSION").to_string();
    let m = blocking_try(move || fetch_manifest(url.trim())).await?;
    Ok(json!({
        "current": current, "latest": m.version,
        "update_available": version_newer(&m.version, &current),
        "url": m.url, "apk_available": m.apk.is_some(),
    }))
}

fn download_update(url: &str, dest: &Path) -> Result<(), String> {
    use std::io::Read;
    let resp = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(600)))
        .build()
        .new_agent()
        .get(url)
        .call()
        .map_err(|e| {
            trf!(
                "Could not download the update: {e}",
                "Nie udało się pobrać aktualizacji: {e}"
            )
        })?;
    let mut body = resp.into_body().into_reader().take(UPDATE_MAX_BYTES + 1);
    let mut file = std::fs::File::create(dest).map_err(|e| e.to_string())?;
    let written = std::io::copy(&mut body, &mut file)
        .map_err(|e| trf!("Download interrupted: {e}", "Pobieranie przerwane: {e}"))?;
    if written > UPDATE_MAX_BYTES {
        let _ = std::fs::remove_file(dest);
        return Err(trf!(
            "The update file is {written} B - above the limit of {UPDATE_MAX_BYTES} B.",
            "Plik aktualizacji ma {written} B - powyżej limitu {UPDATE_MAX_BYTES} B."
        ));
    }
    Ok(())
}

fn sha256_matches(path: &Path, expected: &str) -> Result<bool, String> {
    use sha2::{Digest, Sha256};
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    Ok(hex::encode(Sha256::digest(&bytes)).eq_ignore_ascii_case(expected.trim()))
}

fn download_verified(
    url: &str,
    sha256: &str,
    dest: &Path,
    bad_sha_msg: &'static str,
) -> Result<(), String> {
    let _ = std::fs::remove_file(dest);
    download_update(url, dest)?;
    if !sha256_matches(dest, sha256)? {
        let _ = std::fs::remove_file(dest);
        return Err(bad_sha_msg.into());
    }
    Ok(())
}

fn apply_update(exe: &Path, downloaded: &Path) -> Result<(), String> {
    let old = exe.with_extension("exe.old");
    let _ = std::fs::remove_file(&old);
    std::fs::rename(exe, &old).map_err(|e| {
        trf!(
            "Could not set the old exe aside: {e}",
            "Nie udało się odłożyć starego exe: {e}"
        )
    })?;
    if let Err(e) = std::fs::rename(downloaded, exe) {
        let _ = std::fs::rename(&old, exe);
        return Err(trf!(
            "Could not swap the file: {e}",
            "Nie udało się podmienić pliku: {e}"
        ));
    }
    Ok(())
}

#[cfg_attr(not(windows), allow(dead_code))]
fn relaunch_script(exe: &Path, staged: &Path, old: &Path) -> String {
    let (exe, staged, old) = (
        exe.to_string_lossy(),
        staged.to_string_lossy(),
        old.to_string_lossy(),
    );
    format!(
        "/C timeout /t 2 /nobreak >nul & \
         if exist \"{exe}\" (start \"\" \"{exe}\") \
         else if exist \"{staged}\" (move /y \"{staged}\" \"{exe}\" >nul & start \"\" \"{exe}\") \
         else if exist \"{old}\" (move /y \"{old}\" \"{exe}\" >nul & start \"\" \"{exe}\")"
    )
}

#[cfg(not(windows))]
fn spawn_update_guard(_exe: &Path, _staged: &Path) -> Result<std::process::Child, String> {
    Err(tr(
        "Automatic updates work on Windows only",
        "Automatyczna aktualizacja działa tylko w systemie Windows",
    )
    .into())
}

#[cfg(windows)]
fn spawn_update_guard(exe: &Path, staged: &Path) -> Result<std::process::Child, String> {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("cmd")
        .raw_arg(relaunch_script(exe, staged, &exe.with_extension("exe.old")))
        .creation_flags(0x0000_0008 | 0x0800_0000)
        .spawn()
        .map_err(|e| {
            trf!(
                "Could not schedule the restart: {e}",
                "Nie udało się zaplanować restartu: {e}"
            )
        })
}

#[tauri::command]
async fn install_update(app: AppHandle, state: State<'_, DesktopState>) -> Result<String, String> {
    let (url, staging_dir) = update_feed_and_dir(&state)?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let msg = blocking_try(move || -> Result<String, String> {
        let manifest = fetch_manifest(&url)?;
        let current = env!("CARGO_PKG_VERSION");
        if !version_newer(&manifest.version, current) {
            return Err(trf!(
                "The installed version {current} is up to date (feed: {}).",
                "Zainstalowana wersja {current} jest aktualna (feed: {}).",
                manifest.version
            ));
        }
        std::fs::create_dir_all(&staging_dir).map_err(|e| e.to_string())?;
        let staged = staging_dir.join("pulpit-desktop.new");
        download_verified(
            &manifest.url,
            &manifest.sha256,
            &staged,
            tr(
                "The downloaded file's checksum does not match - the install was aborted.",
                "Suma kontrolna pobranego pliku się nie zgadza - instalacja przerwana.",
            ),
        )?;
        let mut guard = spawn_update_guard(&exe, &staged)?;
        match apply_update(&exe, &staged) {
            Ok(()) => std::mem::forget(guard),
            Err(e) => {
                let _ = guard.kill();
                return Err(e);
            }
        }
        Ok(trf!(
            "Installed v{}. The app will restart.",
            "Zainstalowano v{}. Aplikacja uruchomi się ponownie.",
            manifest.version
        ))
    })
    .await?;
    spawn(async move {
        tokio::time::sleep(Duration::from_millis(1200)).await;
        app.exit(0);
    });
    Ok(msg)
}

#[tauri::command]
async fn install_tablet_update(state: State<'_, DesktopState>) -> Result<String, String> {
    let (url, staging_dir) = update_feed_and_dir(&state)?;
    blocking_try(move || -> Result<String, String> {
        let manifest = fetch_manifest(&url)?;
        let apk = manifest.apk.as_ref().ok_or(tr(
            "This release has no APK for the tablet.",
            "Ten release nie zawiera APK dla tabletu.",
        ))?;
        let (_, listing) = run_adb(&["devices"])?;
        let ready: Vec<String> = parse_adb_devices(&listing)
            .into_iter()
            .filter(|(_, st)| st == "device")
            .map(|(s, _)| s)
            .collect();
        if ready.is_empty() {
            return Err(tr(
                "No tablet in adb (connect it over USB and accept debugging).",
                "Brak tabletu w adb (podłącz po USB i zaakceptuj debugowanie).",
            )
            .into());
        }
        let (mut todo, mut lines) = (Vec::new(), Vec::new());
        for serial in ready {
            let (_, dump) =
                run_adb(&["-s", &serial, "shell", "dumpsys", "package", TABLET_PACKAGE])?;
            match parse_version_name(&dump) {
                Some(v) if !version_newer(&manifest.version, &v) => {
                    lines.push(trf!("{serial}: already v{v}", "{serial}: już v{v}"))
                }
                _ => todo.push(serial),
            }
        }
        if !todo.is_empty() {
            std::fs::create_dir_all(&staging_dir).map_err(|e| e.to_string())?;
            let staged = staging_dir.join(format!("pulpit-{}.apk", manifest.version));
            download_verified(
                &apk.url,
                &apk.sha256,
                &staged,
                tr(
                    "The APK checksum does not match - the install was aborted.",
                    "Suma kontrolna APK się nie zgadza - instalacja przerwana.",
                ),
            )?;
            let staged_path = staged.to_string_lossy().to_string();
            for serial in todo {
                match adb_install(Some(&serial), &staged_path) {
                    Ok(_) => {
                        let _ = run_adb(&[
                            "-s",
                            &serial,
                            "shell",
                            "am",
                            "start",
                            "-n",
                            TABLET_ACTIVITY,
                        ]);
                        lines.push(trf!(
                            "{serial}: installed v{}",
                            "{serial}: zainstalowano v{}",
                            manifest.version
                        ));
                    }
                    Err(e) => lines.push(trf!("{serial}: error - {e}", "{serial}: błąd - {e}")),
                }
            }
            let _ = std::fs::remove_file(&staged);
        }
        Ok(lines.join("\n"))
    })
    .await
}

// ---- boards, tiles & execution ---------------------------------------------

#[tauri::command]
async fn list_boards(state: State<'_, DesktopState>) -> Result<Vec<BoardWithButtons>, String> {
    let backend = state.backend()?;
    blocking(move || {
        let buttons = backend.all_buttons_by_board();
        backend
            .get_boards()
            .into_iter()
            .map(|board| BoardWithButtons {
                buttons: buttons.get(&board.id).cloned().unwrap_or_default(),
                board,
            })
            .collect()
    })
    .await
}

#[tauri::command]
async fn create_board(
    state: State<'_, DesktopState>,
    name: String,
    background: String,
    width: i64,
    height: i64,
) -> Result<i64, String> {
    let backend = state.backend()?;
    let id = blocking_try(move || backend.create_board(&name, &background, width, height)).await?;
    state.broadcaster()?.sync_boards().await;
    state.publish_board_set(id).await;
    Ok(id)
}

#[tauri::command]
async fn update_board(state: State<'_, DesktopState>, board: BoardRow) -> Result<(), String> {
    let (backend, board_id) = (state.backend()?, board.id);
    blocking_try(move || backend.update_board(&board)).await?;
    state.broadcaster()?.sync_boards().await;
    state.publish_board_set(board_id).await;
    Ok(())
}

#[tauri::command]
async fn delete_board(state: State<'_, DesktopState>, board_id: i64) -> Result<(), String> {
    let backend = state.backend()?;
    blocking_try(move || backend.delete_board(board_id)).await?;
    state.broadcaster()?.sync_boards().await;
    state.publish_v2(vec![BoardOp::BoardRemove { board: board_id }]);
    Ok(())
}

#[tauri::command]
async fn reorder_boards(
    state: State<'_, DesktopState>,
    ordered_ids: Vec<i64>,
) -> Result<(), String> {
    let backend = state.backend()?;
    let changed = blocking_try(move || backend.reorder_boards(&ordered_ids)).await?;
    state.broadcaster()?.sync_boards().await;
    state.publish_board_set_many(&changed).await;
    Ok(())
}

#[tauri::command]
async fn create_button(
    state: State<'_, DesktopState>,
    board_id: i64,
    kind: String,
    mode: String,
    x: i64,
    y: i64,
) -> Result<i64, String> {
    let backend = state.backend()?;
    let id = blocking_try(move || backend.create_button(board_id, &kind, &mode, x, y)).await?;
    state.broadcaster()?.refresh_board(board_id).await;
    state.publish_tile_set(board_id, id).await;
    Ok(id)
}

#[tauri::command]
async fn update_button(state: State<'_, DesktopState>, button: ButtonRow) -> Result<(), String> {
    let (backend, board_id, tile_id) = (state.backend()?, button.board_id, button.id);
    blocking_try(move || backend.update_button(&button)).await?;
    state.broadcaster()?.refresh_board(board_id).await;
    state.publish_tile_set(board_id, tile_id).await;
    Ok(())
}

#[tauri::command]
async fn move_button(
    state: State<'_, DesktopState>,
    id: i64,
    board_id: i64,
    x: i64,
    y: i64,
    w: i64,
    h: i64,
) -> Result<(), String> {
    let backend = state.backend()?;
    let b1 = backend.clone();
    // Only the owning board is needed; the stripped row skips the images.
    let prev = blocking(move || b1.get_button_meta(id).map(|b| b.board_id)).await?;
    blocking_try(move || backend.move_button_to_board(id, board_id, x, y, w, h)).await?;
    if let Some(prev) = prev.filter(|&p| p != board_id) {
        if let Ok(br) = state.broadcaster() {
            br.refresh_board(prev).await;
        }
        state.publish_v2(vec![BoardOp::TileRemove {
            board: prev,
            tile: id,
        }]);
    }
    state.broadcaster()?.refresh_board(board_id).await;
    state.publish_tile_set(board_id, id).await;
    Ok(())
}

#[tauri::command]
async fn delete_button(
    state: State<'_, DesktopState>,
    id: i64,
    board_id: i64,
) -> Result<(), String> {
    let backend = state.backend()?;
    blocking_try(move || backend.delete_button(id)).await?;
    state.broadcaster()?.refresh_board(board_id).await;
    state.publish_v2(vec![BoardOp::TileRemove {
        board: board_id,
        tile: id,
    }]);
    Ok(())
}

#[tauri::command]
async fn clear_board(state: State<'_, DesktopState>, board_id: i64) -> Result<(), String> {
    let backend = state.backend()?;
    blocking_try(move || backend.clear_board(board_id)).await?;
    state.broadcaster()?.refresh_board(board_id).await;
    state.publish_v2(vec![BoardOp::TileClear { board: board_id }]);
    Ok(())
}

struct UiSink(
    AppHandle,
    tokio::sync::mpsc::UnboundedSender<(pulpit_host::StatusApp, String, String)>,
);

impl pulpit_actions::EventSink for UiSink {
    fn change_board(&mut self, board_id: i64) {
        let _ = self.0.emit("change-board", board_id);
    }
    fn app_value(&mut self, key: &str, value: &str) {
        let _ = self.1.send((
            pulpit_host::StatusApp::CustomValue,
            key.into(),
            value.into(),
        ));
    }
    fn third_party_value(&mut self, key: &str, value: &str) {
        let _ = self
            .1
            .send((pulpit_host::StatusApp::ThirdParty, key.into(), value.into()));
    }
}

fn take_exec_error(backend: &SqlBackend) -> Result<(), String> {
    backend
        .take_last_spotify_error()
        .or_else(|| backend.take_last_http_error())
        .map_or(Ok(()), Err)
}

async fn run_ui_exec(
    app: AppHandle,
    state: State<'_, DesktopState>,
    id: i64,
    gesture: Option<String>,
) -> Result<(), String> {
    let backend = state.backend()?;
    let b_err = backend.clone();
    let feed = DesktopFeed {
        app: app.clone(),
        engine: state.v2.as_ref().map(|v2| v2.engine.clone()),
        hub: state
            .hub
            .clone()
            .ok_or_else(|| "database unavailable".to_string())?,
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let _ = blocking(move || {
        let Some(mut button) = backend.get_button_meta(id) else {
            return;
        };
        let mut sink = UiSink(app, tx);
        if let Some(g) = gesture {
            let params: Value = serde_json::from_str(button.options.as_deref().unwrap_or(""))
                .unwrap_or(Value::Null);
            if let Some((kind, cmd)) = pulpit_v2::boards::gesture_action_override(&params, &g) {
                button.kind = kind;
                if let Some(cmd) = cmd {
                    button.command = Some(cmd);
                }
            }
            if pulpit_tools::is_tool_action(&button.kind) {
                backend.exec_gesture(button, &g, &mut sink);
                return;
            }
        }
        backend.exec_tap(button, &mut sink);
    })
    .await;
    while let Ok((app_kind, key, value)) = rx.try_recv() {
        pulpit_host::push_values(&feed, app_kind, &json!({ key: value })).await;
    }
    take_exec_error(&b_err)
}

#[tauri::command]
async fn exec_button(
    app: AppHandle,
    state: State<'_, DesktopState>,
    id: i64,
) -> Result<(), String> {
    run_ui_exec(app, state, id, None).await
}

#[tauri::command]
async fn exec_button_gesture(
    app: AppHandle,
    state: State<'_, DesktopState>,
    id: i64,
    gesture: String,
) -> Result<(), String> {
    run_ui_exec(app, state, id, Some(gesture)).await
}

#[tauri::command]
async fn exec_slider(state: State<'_, DesktopState>, id: i64, value: f64) -> Result<(), String> {
    let backend = state.backend()?;
    let b_err = backend.clone();
    let _ = blocking(move || {
        if let Some(button) = backend.get_button_meta(id) {
            backend.slider(button, value);
        }
    })
    .await;
    take_exec_error(&b_err)
}

#[tauri::command]
async fn list_audio_devices(state: State<'_, DesktopState>) -> Result<Vec<Value>, String> {
    let backend = state.backend()?;
    Ok(blocking(move || backend.speaker_devices())
        .await?
        .into_iter()
        .map(|(id, name)| json!({ "id": id, "name": name }))
        .collect())
}

// ---- settings, season, pet, aidev, import/export ---------------------------

#[tauri::command]
async fn get_settings(state: State<'_, DesktopState>) -> Result<Value, String> {
    let hotkey = state.hotkey.lock().unwrap().clone();
    let stored = state
        .settings_path
        .as_deref()
        .map(read_json_file)
        .unwrap_or(Value::Null);
    Ok(next_launch_settings(
        &hotkey,
        state.port,
        std::env::var("PULPIT_PORT").ok().as_deref(),
        state.settings_path.is_some().then_some(&stored),
        stored_lang(state.settings_path.as_deref()),
    ))
}

fn next_launch_settings(
    hotkey: &str,
    running_port: u16,
    env_port: Option<&str>,
    stored: Option<&Value>,
    lang: &str,
) -> Value {
    let port = stored.map_or(running_port, |s| effective_port(env_port, s.get("port")));
    json!({
        "hotkey": hotkey, "port": port, "port_locked": env_port.is_some(),
        "start_minimized": stored.is_some_and(|s| stored_flag(s, "start_minimized")), "lang": lang,
    })
}

#[tauri::command]
fn open_data_dir(logs: bool) -> Result<(), String> {
    let mut dir = pulpit_db::data_dir();
    if logs {
        dir.push("logs");
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    open::that(&dir).map_err(|e| e.to_string())
}

fn stored_lang(path: Option<&Path>) -> &'static str {
    match path
        .map(read_json_file)
        .unwrap_or(Value::Null)
        .get("lang")
        .and_then(Value::as_str)
    {
        Some("pl") => "pl",
        Some("en") => "en",
        _ => "auto",
    }
}

#[tauri::command]
async fn set_lang(
    state: State<'_, DesktopState>,
    lang: String,
    locale: Option<String>,
) -> Result<(), String> {
    if !matches!(lang.as_str(), "auto" | "pl" | "en") {
        return Err(format!("Unknown language: {lang}"));
    }
    if let Some(locale) = locale.as_deref() {
        pulpit_i18n::set_locale(locale);
    }
    if stored_lang(state.settings_path.as_deref()) == lang.as_str() {
        return Ok(());
    }
    persist_editor_setting(state.settings_path()?, "lang", json!(lang))
}

#[tauri::command]
async fn set_touch_mode_hotkey(
    app: AppHandle,
    state: State<'_, DesktopState>,
    combo: String,
) -> Result<(), String> {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;
    let old = state.hotkey.lock().unwrap().clone();
    if matches!(hotkey_plan(&old, &combo)?, HotkeyPlan::Noop) {
        return Ok(());
    }
    register_touch_mode_hotkey(&app, &combo)?;
    if let Ok(old_sc) = old.parse::<tauri_plugin_global_shortcut::Shortcut>() {
        let _ = app.global_shortcut().unregister(old_sc);
    }
    *state.hotkey.lock().unwrap() = combo.clone();
    if let Some(path) = &state.settings_path {
        if let Err(e) = persist_editor_setting(path, "hotkey", json!(combo)) {
            tracing::warn!(error = %e, "could not persist hotkey");
        }
    }
    Ok(())
}

fn persist_editor_setting(path: &Path, key: &str, value: Value) -> Result<(), String> {
    let mut editor = read_json_file(path);
    if !editor.is_object() {
        editor = json!({});
    }
    editor[key] = value;
    pulpit_db::write_atomic(path, editor.to_string().as_bytes()).map_err(|e| e.to_string())
}

fn effective_port(env: Option<&str>, stored: Option<&Value>) -> u16 {
    if let Some(p) = env
        .and_then(|p| p.trim().parse::<u16>().ok())
        .filter(|p| (1024..=65535).contains(p))
    {
        return p;
    }
    stored
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
        })
        .filter(|p| (1024..=65535).contains(p))
        .map_or(8500, |p| p as u16)
}

fn stored_flag(stored: &Value, key: &str) -> bool {
    stored.get(key).and_then(Value::as_bool).unwrap_or(false)
}

#[tauri::command]
async fn set_server_port(state: State<'_, DesktopState>, port: u16) -> Result<(), String> {
    if !(1024..=65535).contains(&port) {
        return Err(trf!(
            "Port {port} is outside the allowed range 1024-65535.",
            "Port {port} jest poza dozwolonym zakresem 1024-65535."
        ));
    }
    if std::env::var_os("PULPIT_PORT").is_some() {
        return Err(tr(
            "The PULPIT_PORT environment variable overrides the port and takes precedence.",
            "Port nadpisuje zmienna środowiskowa PULPIT_PORT — ma ona pierwszeństwo.",
        )
        .into());
    }
    persist_editor_setting(state.settings_path()?, "port", json!(port))
}

#[tauri::command]
async fn set_start_minimized(state: State<'_, DesktopState>, enable: bool) -> Result<(), String> {
    persist_editor_setting(state.settings_path()?, "start_minimized", json!(enable))
}

#[tauri::command]
fn get_pet(state: State<'_, DesktopState>) -> Option<Value> {
    state.pet.as_ref().and_then(|pet| pet.get())
}

#[tauri::command]
fn adopt_pet(state: State<'_, DesktopState>, saved: Value) -> bool {
    state.pet.as_ref().is_some_and(|pet| pet.adopt(&saved))
}

#[tauri::command]
fn get_vm_state(state: State<'_, DesktopState>) -> serde_json::Map<String, Value> {
    state
        .vm_cache
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
}

#[tauri::command]
fn get_season(state: State<'_, DesktopState>) -> Value {
    let mode = *state.season.borrow();
    json!({ "mode": mode.as_str(), "season": pulpit_season::resolve(mode, pulpit_season::today()).wire_name() })
}

#[tauri::command]
async fn set_season(state: State<'_, DesktopState>, mode: String) -> Result<Value, String> {
    let parsed = pulpit_season::Mode::from_name(&mode)
        .ok_or_else(|| format!("Unknown season mode: {mode}"))?;
    if let Some(path) = &state.settings_path {
        persist_editor_setting(path, pulpit_season::SETTING_KEY, json!(parsed.as_str()))?;
    }
    state.season.send_replace(parsed);
    Ok(get_season(state))
}

struct AidevSelection {
    show: Vec<String>,
    summary: bool,
    row_style: String,
}

fn aidev_status_selection(raw: &Value) -> AidevSelection {
    AidevSelection {
        show: raw
            .pointer("/status/show")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
        summary: raw
            .pointer("/status/summary")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        row_style: match raw.pointer("/status/row_style").and_then(Value::as_str) {
            Some("logo") => "logo".into(),
            _ => "name".into(),
        },
    }
}

#[derive(Serialize)]
struct AidevStatusConfig {
    detected: Vec<pulpit_aidev::DetectedRow>,
    show: Vec<String>,
    summary: bool,
    row_style: String,
}

#[tauri::command]
async fn aidev_status_config(state: State<'_, DesktopState>) -> Result<AidevStatusConfig, String> {
    let path = state.aidev_path()?;
    blocking(move || {
        let sel = aidev_status_selection(&read_json_file(&path));
        AidevStatusConfig {
            detected: pulpit_aidev::detected_rows(),
            show: sel.show,
            summary: sel.summary,
            row_style: sel.row_style,
        }
    })
    .await
}

#[tauri::command]
async fn set_aidev_status_config(
    state: State<'_, DesktopState>,
    show: Vec<String>,
    summary: bool,
    row_style: String,
) -> Result<(), String> {
    persist_editor_setting(
        &state.aidev_path()?,
        "status",
        json!({ "show": show, "summary": summary, "row_style": row_style }),
    )
}

#[tauri::command]
async fn export_boards(
    state: State<'_, DesktopState>,
    ids: Vec<i64>,
    path: String,
) -> Result<(), String> {
    let backend = state.backend()?;
    blocking_try(move || {
        let data = backend.export_boards(&ids).map_err(|e| e.to_string())?;
        let json = serde_json::to_string(&data).map_err(|e| e.to_string())?;
        std::fs::write(&path, json).map_err(|e| e.to_string())
    })
    .await
}

fn import_boards_blocking(backend: Arc<SqlBackend>, path: &str) -> Result<Vec<i64>, String> {
    use std::io::Read as _;
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.len() > IMPORT_READ_CAP_BYTES {
        return Err(trf!(
            "The import file is {} MiB - the limit is {} MiB.",
            "Plik importu ma {} MiB - limit to {} MiB.",
            meta.len() / (1024 * 1024),
            IMPORT_READ_CAP_BYTES / (1024 * 1024)
        ));
    }
    let mut content = String::new();
    std::fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(IMPORT_READ_CAP_BYTES + 1)
        .read_to_string(&mut content)
        .map_err(|e| e.to_string())?;
    if content.len() as u64 > IMPORT_READ_CAP_BYTES {
        return Err(tr(
            "The import file exceeds the 64 MiB limit.",
            "Plik importu przekracza limit 64 MiB.",
        )
        .into());
    }
    let boards: Vec<Value> = serde_json::from_str(&content).map_err(|e| e.to_string())?;
    backend.import_boards(&boards).map_err(|e| e.to_string())
}

#[tauri::command]
async fn import_boards(state: State<'_, DesktopState>, path: String) -> Result<Vec<i64>, String> {
    let backend = state.backend()?;
    let ids = blocking_try(move || import_boards_blocking(backend, &path)).await?;
    state.broadcaster()?.sync_boards().await;
    for &id in &ids {
        state.publish_board_set(id).await;
    }
    Ok(ids)
}

// ---- Spotify, Media, OBS, Assets, Discord, Voicemeeter ---------------------

#[tauri::command]
fn spotify_status(state: State<'_, DesktopState>) -> Value {
    let Some(spotify) = &state.spotify else {
        return json!({ "configured": false, "redirectUri": pulpit_spotify::REDIRECT_URI });
    };
    let c = spotify.config();
    json!({
        "configured": true, "clientId": c.client_id, "loggedIn": c.has_login() && !spotify.needs_login(),
        "user": c.user, "product": c.product, "redirectUri": pulpit_spotify::REDIRECT_URI,
    })
}

#[tauri::command]
async fn spotify_set_client_id(
    state: State<'_, DesktopState>,
    client_id: String,
) -> Result<(), String> {
    let (path, client_id) = (state.spotify_path()?, client_id.trim().to_string());
    blocking_try(move || {
        let mut cfg = pulpit_spotify::SpotifyConfig::load(&path).map_err(|e| e.to_string())?;
        cfg.client_id = client_id;
        cfg.save(&path).map_err(|e| e.to_string())
    })
    .await?;
    if let Some(sp) = &state.spotify {
        sp.reload().map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
async fn spotify_login(state: State<'_, DesktopState>) -> Result<Value, String> {
    let spotify = state.spotify.clone().ok_or_else(|| {
        tr(
            "Spotify is disabled - spotify.json is corrupted.",
            "Spotify wyłączony - spotify.json jest uszkodzony.",
        )
        .to_string()
    })?;
    let path = state.spotify_path()?;
    let client_id = spotify.config().client_id;
    if client_id.trim().is_empty() {
        return Err(tr(
            "Paste your Spotify app's Client ID first.",
            "Wklej najpierw Client ID swojej aplikacji Spotify.",
        )
        .into());
    }
    let config = blocking_try(move || {
        pulpit_spotify::login(&client_id, |url| {
            if let Err(e) = open::that(url) {
                tracing::warn!(error = %e, "could not open the browser for the Spotify login");
            }
        })
    })
    .await?;
    config.save(&path).map_err(|e| e.to_string())?;
    spotify.reload().map_err(|e| e.to_string())?;
    Ok(json!({ "loggedIn": true, "user": config.user, "product": config.product }))
}

#[tauri::command]
async fn spotify_logout(state: State<'_, DesktopState>) -> Result<(), String> {
    let path = state.spotify_path()?;
    blocking_try(move || pulpit_spotify::logout(&path)).await?;
    if let Some(sp) = &state.spotify {
        sp.reload().map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
async fn spotify_playlists(
    state: State<'_, DesktopState>,
) -> Result<Vec<pulpit_spotify::Playlist>, String> {
    let spotify = state
        .spotify
        .clone()
        .ok_or_else(|| tr("Spotify is disabled.", "Spotify wyłączony.").to_string())?;
    if let Some((at, list)) = state.spotify_playlists.lock().unwrap().as_ref() {
        if at.elapsed() < SPOTIFY_PLAYLISTS_CACHE {
            return Ok(list.clone());
        }
    }
    let list = blocking_try(move || spotify.playlists()).await?;
    *state.spotify_playlists.lock().unwrap() = Some((Instant::now(), list.clone()));
    Ok(list)
}

#[tauri::command]
async fn spotify_devices(
    state: State<'_, DesktopState>,
) -> Result<Vec<pulpit_spotify::Device>, String> {
    let spotify = state
        .spotify
        .clone()
        .ok_or_else(|| tr("Spotify is disabled.", "Spotify wyłączony.").to_string())?;
    blocking_try(move || spotify.devices()).await
}

#[tauri::command]
async fn media_sessions() -> Result<Vec<String>, String> {
    blocking_try(pulpit_os::media::list_sessions).await
}

#[tauri::command]
async fn obs_status(state: State<'_, DesktopState>) -> Result<Value, String> {
    let s = state.obs()?.status().await;
    Ok(json!({
        "enabled": s.enabled, "connected": s.connected, "authFailed": s.auth_failed,
        "version": s.version, "host": s.host, "port": s.port, "hasPassword": s.has_password,
    }))
}

fn obs_host_or_default(host: &str) -> String {
    let h = host.trim();
    if h.is_empty() {
        "127.0.0.1".into()
    } else {
        h.into()
    }
}

#[tauri::command]
async fn obs_apply_config(
    state: State<'_, DesktopState>,
    enabled: bool,
    host: String,
    port: u16,
    password: Option<String>,
) -> Result<(), String> {
    let obs = state.obs()?;
    let mut cfg = obs.config_async().await;
    cfg.enabled = enabled;
    cfg.host = obs_host_or_default(&host);
    cfg.port = port;
    if let Some(p) = password {
        cfg.password = (!p.is_empty()).then_some(p);
    }
    obs.apply_config(cfg).await
}

#[tauri::command]
async fn obs_test_connection(
    host: String,
    port: u16,
    password: Option<String>,
) -> Result<String, String> {
    pulpit_obs::Obs::test_connection(&pulpit_obs::ObsConfig {
        enabled: false,
        host: obs_host_or_default(&host),
        port,
        password: password.filter(|p| !p.is_empty()),
    })
    .await
}

#[tauri::command]
async fn obs_choices(state: State<'_, DesktopState>) -> Result<pulpit_obs::ObsChoices, String> {
    Ok(state.obs()?.choices().await)
}

#[tauri::command]
async fn asset_data_url(state: State<'_, DesktopState>, hash: String) -> Result<String, String> {
    if !pulpit_v2::is_valid_hash(&hash) {
        return Err(format!("invalid asset hash {hash:?}"));
    }
    let assets = state
        .v2
        .as_ref()
        .map(|v2| v2.assets.clone())
        .ok_or_else(|| "protocol v2 unavailable".to_string())?;
    blocking_try(move || {
        let bytes = assets
            .get(&hash)
            .ok_or_else(|| "unknown asset".to_string())?;
        Ok::<_, String>(encode_data_url(
            assets
                .content_type(&hash)
                .unwrap_or("application/octet-stream"),
            &bytes,
        ))
    })
    .await
}

fn integ_settings_path(backend: &SqlBackend) -> PathBuf {
    backend
        .discord_settings_path()
        .map(PathBuf::from)
        .unwrap_or_else(|| pulpit_db::data_dir().join("settings.json"))
}

fn reload_discord_config(backend: &SqlBackend, path: &Path) {
    let val = read_json_file(path);
    if !val.is_null() {
        backend.swap_discord_config(pulpit_discord::DiscordConfig::from_settings(&val));
    }
}

#[tauri::command]
async fn discord_status(state: State<'_, DesktopState>) -> Result<Value, String> {
    let config = state.backend()?.get_discord_config().unwrap_or_default();
    let (has_secret, client_id) = (
        !config.client_secret.trim().is_empty(),
        config.client_id.clone(),
    );
    let (status_type, username, error) =
        match blocking(move || pulpit_discord::probe_status(&config)).await? {
            pulpit_discord::DiscordStatus::NotConfigured => ("not_configured", None, None),
            pulpit_discord::DiscordStatus::NotRunning => ("not_running", None, None),
            pulpit_discord::DiscordStatus::NeedsAuth => ("needs_auth", None, None),
            pulpit_discord::DiscordStatus::Connected { username } => {
                ("connected", Some(username), None)
            }
            pulpit_discord::DiscordStatus::Error { message } => ("error", None, Some(message)),
        };
    Ok(json!({
        "configured": !client_id.is_empty(), "clientId": client_id, "hasSecret": has_secret,
        "statusType": status_type, "username": username, "error": error,
    }))
}

#[tauri::command]
async fn discord_save_config(
    state: State<'_, DesktopState>,
    client_id: String,
    client_secret: String,
) -> Result<(), String> {
    let backend = state.backend()?;
    let path = integ_settings_path(&backend);
    let (cid, sec) = (
        client_id.trim().to_string(),
        client_secret.trim().to_string(),
    );
    let has_secret = backend
        .get_discord_config()
        .is_some_and(|c| !c.client_secret.trim().is_empty());
    let secret_arg = (!(sec.is_empty() && has_secret)).then_some(sec);
    let path_c = path.clone();
    blocking_try(move || {
        pulpit_discord::save_config(&path_c, &cid, secret_arg.as_deref()).map_err(|e| {
            trf!(
                "Could not save the Discord config: {e}",
                "Nie udało się zapisać konfiguracji Discorda: {e}"
            )
        })
    })
    .await?;
    reload_discord_config(&backend, &path);
    Ok(())
}

#[tauri::command]
async fn discord_authorize(state: State<'_, DesktopState>) -> Result<Value, String> {
    let backend = state.backend()?;
    let config = backend.get_discord_config().ok_or_else(|| {
        tr(
            "Configure the Client ID and Client Secret first.",
            "Najpierw skonfiguruj Client ID i Client Secret.",
        )
        .to_string()
    })?;
    if config.client_id.trim().is_empty() || config.client_secret.trim().is_empty() {
        return Err(tr(
            "Enter and save the Client ID and Client Secret.",
            "Wprowadź i zapisz Client ID oraz Client Secret.",
        )
        .into());
    }
    let path = integ_settings_path(&backend);
    let deadline = Instant::now() + Duration::from_secs(60);
    let tokens = blocking_try(move || {
        pulpit_discord::authorize(&config, deadline).map_err(|e| match e {
            pulpit_discord::DiscordError::NotRunning => {
                tr("Discord is not running.", "Discord nie działa.").into()
            }
            pulpit_discord::DiscordError::AuthCancelled => tr(
                "Authorization was cancelled in the Discord app.",
                "Anulowano autoryzację w aplikacji Discord.",
            )
            .into(),
            pulpit_discord::DiscordError::AuthRejected => {
                tr("Authorization was rejected.", "Odrzucono autoryzację.").into()
            }
            other => trf!("Authorization error: {other}", "Błąd autoryzacji: {other}"),
        })
    })
    .await?;
    pulpit_discord::save_tokens(&path, &tokens).map_err(|e| {
        trf!(
            "Could not save the tokens: {e}",
            "Nie udało się zapisać tokenów: {e}"
        )
    })?;
    let fresh = pulpit_discord::DiscordConfig::from_settings(
        &serde_json::from_str(&std::fs::read_to_string(&path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?,
    );
    backend.swap_discord_config(fresh.clone());
    let username =
        blocking(
            move || match pulpit_discord::probe_status(&fresh.unwrap_or_default()) {
                pulpit_discord::DiscordStatus::Connected { username } => Some(username),
                _ => None,
            },
        )
        .await?;
    Ok(json!({ "statusType": "connected", "username": username }))
}

#[tauri::command]
async fn discord_disconnect(state: State<'_, DesktopState>) -> Result<(), String> {
    let backend = state.backend()?;
    let path = integ_settings_path(&backend);
    let path_c = path.clone();
    blocking_try(move || {
        pulpit_discord::clear_tokens(&path_c).map_err(|e| {
            trf!(
                "Could not clear the tokens: {e}",
                "Nie udało się wyczyścić tokenów: {e}"
            )
        })
    })
    .await?;
    reload_discord_config(&backend, &path);
    Ok(())
}

#[tauri::command]
fn vm_supported() -> bool {
    pulpit_vm::SUPPORTED
}

#[tauri::command]
async fn vm_status(state: State<'_, DesktopState>) -> Result<pulpit_vm::VoicemeeterStatus, String> {
    let backend = state.backend()?;
    blocking(move || backend.vm_status()).await
}

#[tauri::command]
async fn vm_set_dll_override(
    state: State<'_, DesktopState>,
    path: Option<String>,
) -> Result<(), String> {
    let backend = state.backend()?;
    let settings_path = integ_settings_path(&backend);
    let clean = path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let clean_c = clean.clone();
    blocking_try(move || {
        pulpit_vm::save_dll_override(&settings_path, clean_c.as_deref()).map_err(|e| {
            trf!(
                "Could not save the Voicemeeter override: {e}",
                "Nie udało się zapisać override Voicemeeter: {e}"
            )
        })
    })
    .await?;
    backend.vm_set_override(clean.map(PathBuf::from));
    blocking_try(move || backend.vm_reconnect()).await
}

#[tauri::command]
async fn vm_reconnect(state: State<'_, DesktopState>) -> Result<(), String> {
    let backend = state.backend()?;
    blocking_try(move || backend.vm_reconnect()).await
}

#[tauri::command]
async fn vm_run(state: State<'_, DesktopState>, vm_type: Option<i32>) -> Result<(), String> {
    let backend = state.backend()?;
    blocking_try(move || backend.vm_run(vm_type)).await
}

#[tauri::command]
async fn vm_devices(state: State<'_, DesktopState>) -> Result<Value, String> {
    let backend = state.backend()?;
    let (strips, buses) = blocking(move || backend.vm_devices()).await?;
    Ok(json!({ "strips": strips, "buses": buses }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("pulpit-desktop-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn shell_command(script: &str) -> std::process::Command {
        #[cfg(unix)]
        let (bin, flag) = ("sh", "-c");
        #[cfg(windows)]
        let (bin, flag) = ("cmd", "/C");
        let mut c = std::process::Command::new(bin);
        c.arg(flag).arg(script);
        c
    }

    #[test]
    fn qr_pairing_hotkey_window_and_asks() {
        let url = qr_data_url("192.168.0.97").expect("qr");
        let b64 = url
            .strip_prefix("data:image/svg+xml;base64,")
            .expect("prefix");
        let svg = String::from_utf8(
            base64::engine::general_purpose::STANDARD
                .decode(b64)
                .unwrap(),
        )
        .unwrap();
        assert!(svg.contains("<svg") && svg.contains("viewBox"));
        assert!(qr_data_url(&"x".repeat(4000)).is_none());

        assert_eq!(
            pairing_shape("192.168.0.97", 8500, "ABCD2345"),
            "pulpit://192.168.0.97:8500?pair=ABCD2345"
        );
        let msg = pulpit_v2::pair_minted_message();
        assert!(msg.contains("code suppressed in logs") && !msg.contains("{code}"));
        assert_eq!(pulpit_v2::PAIR_CODE_TTL.as_secs(), 300);

        assert!(hotkey_plan("Ctrl+Alt+D", "Not+A+Combo").is_err());
        assert!(matches!(
            hotkey_plan("Ctrl+Alt+D", "Ctrl+Alt+D"),
            Ok(HotkeyPlan::Noop)
        ));
        for old in ["Ctrl+Alt+D", "hand-edited junk", ""] {
            assert!(matches!(
                hotkey_plan(old, "Ctrl+Alt+P"),
                Ok(HotkeyPlan::Register)
            ));
        }
        assert!(is_window_shown_state(true, false));
        assert!(
            !is_window_shown_state(true, true)
                && !is_window_shown_state(false, false)
                && !is_window_shown_state(false, true)
        );

        let mut asks = PendingAsks::default();
        let (tx_a, _ra) = std::sync::mpsc::channel();
        let (tx_b, _rb) = std::sync::mpsc::channel();
        asks.park("a", tx_a, json!({ "id": "a" }));
        assert!(asks.take("nope").is_none());
        assert_eq!(asks.latest(), Some(json!({ "id": "a" })));
        asks.park("b", tx_b, json!({ "id": "b" }));
        assert_eq!(asks.latest(), Some(json!({ "id": "b" })));
        assert!(asks.take("a").is_some());
        assert_eq!(asks.latest(), Some(json!({ "id": "b" })));
        assert!(asks.take("b").is_some() && asks.latest().is_none());
    }

    #[test]
    fn settings_port_flags_and_aidev_persistence() {
        let stored = json!(8555);
        assert_eq!(effective_port(Some("9000"), Some(&stored)), 9000);
        assert_eq!(effective_port(None, Some(&stored)), 8555);
        assert_eq!(effective_port(None, None), 8500);
        assert_eq!(effective_port(None, Some(&json!("8555"))), 8555);
        for bad in [json!(70000), json!(80), json!("not-a-port")] {
            assert_eq!(effective_port(None, Some(&bad)), 8500);
        }
        assert_eq!(effective_port(Some("nope"), Some(&json!(70000))), 8500);

        assert!(stored_flag(
            &json!({"start_minimized": true}),
            "start_minimized"
        ));
        for v in [json!({"start_minimized": "yes"}), json!({}), Value::Null] {
            assert!(!stored_flag(&v, "start_minimized"));
        }

        let cfg = json!({"port": 9100, "start_minimized": true});
        let v = next_launch_settings("Ctrl+Alt+D", 8500, None, Some(&cfg), "auto");
        assert_eq!(
            (&v["port"], &v["start_minimized"], &v["port_locked"]),
            (&json!(9100), &json!(true), &json!(false))
        );
        let v = next_launch_settings("X", 9000, Some("9000"), Some(&cfg), "pl");
        assert_eq!(
            (&v["port"], &v["port_locked"]),
            (&json!(9000), &json!(true))
        );
        let v = next_launch_settings("X", 8600, None, None, "en");
        assert_eq!(
            (&v["port"], &v["start_minimized"]),
            (&json!(8600), &json!(false))
        );

        let dir = scratch_dir("settings");
        let p = dir.join("editor.json");
        persist_editor_setting(&p, "port", json!(8555)).unwrap();
        persist_editor_setting(&p, "hotkey", json!("Ctrl+Alt+X")).unwrap();
        let saved = read_json_file(&p);
        assert_eq!(
            (&saved["port"], &saved["hotkey"]),
            (&json!(8555), &json!("Ctrl+Alt+X"))
        );
        std::fs::write(&p, b"null").unwrap();
        persist_editor_setting(&p, "port", json!(8600)).unwrap();
        assert_eq!(read_json_file(&p)["port"], 8600);

        let sel = aidev_status_selection(&Value::Null);
        assert!(sel.show.is_empty() && sel.summary && sel.row_style == "name");
        let sel = aidev_status_selection(
            &json!({"status":{"show":["glm:5h","codex:week"],"summary":false,"row_style":"logo"}}),
        );
        assert_eq!(
            (sel.show, sel.summary, sel.row_style),
            (
                vec!["glm:5h".into(), "codex:week".into()],
                false,
                "logo".into()
            )
        );
        let ap = dir.join("aidev.json");
        persist_editor_setting(&ap, "providers", json!({"codex": {}})).unwrap();
        persist_editor_setting(&ap, "status", json!({"show": ["glm:5h"], "summary": false}))
            .unwrap();
        let saved = read_json_file(&ap);
        assert_eq!(
            (&saved["providers"]["codex"], &saved["status"]["show"]),
            (&json!({}), &json!(["glm:5h"]))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn updates_manifests_adb_and_relaunch_script() {
        assert!(DEFAULT_UPDATE_URL.contains("/TymekTM/Pulpit/"));
        assert_eq!(
            resolve_update_url(None).as_deref(),
            Some(DEFAULT_UPDATE_URL)
        );
        assert_eq!(
            resolve_update_url(Some("  ")).as_deref(),
            Some(DEFAULT_UPDATE_URL)
        );
        assert_eq!(resolve_update_url(Some("off")), None);
        assert_eq!(
            resolve_update_url(Some(" https://example.com/feed.json ")).as_deref(),
            Some("https://example.com/feed.json")
        );

        for (a, b, want) in [
            ("0.2.0", "0.1.2", true),
            ("v0.2.0", "0.1.9", true),
            ("0.10.0", "0.9.9", true),
            ("0.1.2", "0.1.2", false),
            ("0.1.1", "0.1.2", false),
            ("garbage", "0.1.2", false),
        ] {
            assert_eq!(version_newer(a, b), want);
        }

        let d = "a".repeat(64);
        let m = parse_update_manifest(&format!(
            r#"{{"version":"1.3.0","url":"https://x/y.exe","sha256":"{d}"}}"#
        ))
        .unwrap();
        assert_eq!(
            (
                m.version.as_str(),
                m.url.as_str(),
                m.sha256.as_str(),
                m.apk.is_none()
            ),
            ("1.3.0", "https://x/y.exe", d.as_str(), true)
        );
        for bad in [
            r#"{"version":"1.3.0"}"#.into(),
            r#"{"version":"1.3.0","url":"http://x/y.exe"}"#.into(),
            r#"{"version":"1.3.0","url":"https://x/y.exe"}"#.into(),
            r#"{"version":"1.3.0","url":"https://x/y.exe","sha256":"abc"}"#.into(),
            format!(
                r#"{{"version":"1.3.0","url":"https://x/y.exe","sha256":"{}"}}"#,
                "z".repeat(64)
            ),
            format!(
                r#"{{"version":"1.3.0","url":"https://x/y.exe","sha256":"{d}","apk_url":"https://x/p.apk"}}"#
            ),
            format!(
                r#"{{"version":"1.3.0","url":"https://x/y.exe","sha256":"{d}","apk_url":"https://x/p.apk","apk_sha256":"abc"}}"#
            ),
            format!(
                r#"{{"version":"1.3.0","url":"https://x/y.exe","sha256":"{d}","apk_url":"http://x/p.apk","apk_sha256":"{d}"}}"#
            ),
        ] {
            assert!(parse_update_manifest(&bad).is_err(), "should fail: {bad}");
        }
        let apk = parse_update_manifest(&format!(
            r#"{{"version":"1.3.0","url":"https://x/y.exe","sha256":"{d}","apk_url":"https://x/p.apk","apk_sha256":"{d}"}}"#
        ))
        .unwrap()
        .apk
        .unwrap();
        assert_eq!(
            (apk.url.as_str(), apk.sha256.as_str()),
            ("https://x/p.apk", d.as_str())
        );

        for code in [
            "INSTALL_FAILED_UPDATE_INCOMPATIBLE",
            "INSTALL_FAILED_VERSION_DOWNGRADE",
            "INSTALL_FAILED_INSUFFICIENT_STORAGE",
        ] {
            assert!(explain_adb_install_failure(&format!("Failure [{code}]"))
                .is_some_and(|s| !s.is_empty()));
        }
        assert!(
            explain_adb_install_failure("Failure [INSTALL_PARSE_FAILED_NO_CERTIFICATES]").is_none()
        );
        assert!(explain_adb_install_failure("").is_none());
        assert_eq!(
            parse_adb_devices("* daemon started\nList of devices attached\nR52T1234ABC\tdevice\n192.168.0.5:5555\toffline\n"),
            vec![("R52T1234ABC".into(), "device".into()), ("192.168.0.5:5555".into(), "offline".into())]
        );
        assert_eq!(
            parse_version_name("  versionName=1.5.2\n").as_deref(),
            Some("1.5.2")
        );
        assert_eq!(parse_version_name("Unable to find package"), None);

        let (exe, staged, old) = (
            Path::new(r"C:\Program Files\Pulpit\pulpit-desktop.exe"),
            Path::new(r"C:\Users\T\AppData\pulpitApp\updates\pulpit-desktop.new"),
            Path::new(r"C:\Program Files\Pulpit\pulpit-desktop.exe.old"),
        );
        let script = relaunch_script(exe, staged, old);
        assert!(script.starts_with("/C timeout /t 2 /nobreak >nul & "));
        assert!(script.contains(r#"if exist "C:\Program Files\Pulpit\pulpit-desktop.exe" (start "" "C:\Program Files\Pulpit\pulpit-desktop.exe")"#));
        assert!(script.contains(&format!(
            r#"else if exist "{}" (move /y "{}" "{}" >nul & start "" "{}")"#,
            staged.display(),
            staged.display(),
            exe.display(),
            exe.display()
        )));
        assert!(script.contains(&format!(
            r#"else if exist "{}" (move /y "{}" "{}" >nul"#,
            old.display(),
            old.display(),
            exe.display()
        )));
    }

    #[test]
    fn output_timeout_update_swap_caps_and_devices() {
        let (st, out, err) = output_with_timeout(shell_command("echo hi"), Duration::from_secs(10))
            .unwrap()
            .unwrap();
        assert!(st.success() && String::from_utf8_lossy(&out).contains("hi") && err.is_empty());

        #[cfg(unix)]
        let slow = "sleep 5";
        #[cfg(windows)]
        let slow = "ping -n 6 127.0.0.1 >NUL";
        let t0 = Instant::now();
        assert!(
            output_with_timeout(shell_command(slow), Duration::from_millis(200))
                .unwrap()
                .is_none()
        );
        assert!(t0.elapsed() < Duration::from_secs(3));

        let dir = scratch_dir("swap-and-caps");
        let (exe, staged) = (
            dir.join("pulpit-desktop.exe"),
            dir.join("updates/pulpit-desktop.new"),
        );
        std::fs::create_dir_all(staged.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"old-build-bytes").unwrap();
        std::fs::write(&staged, b"new-build-bytes").unwrap();
        use sha2::{Digest, Sha256};
        let digest = hex::encode(Sha256::digest(b"new-build-bytes"));
        assert!(
            sha256_matches(&staged, &digest).unwrap()
                && !sha256_matches(&staged, "deadbeef").unwrap()
        );
        apply_update(&exe, &staged).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"new-build-bytes");
        assert_eq!(
            std::fs::read(dir.join("pulpit-desktop.exe.old")).unwrap(),
            b"old-build-bytes"
        );
        assert!(apply_update(&exe, &staged).is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), b"new-build-bytes");

        let big_img = dir.join("big.png");
        std::fs::File::create(&big_img)
            .unwrap()
            .set_len(IMAGE_READ_CAP_BYTES + 1)
            .unwrap();
        assert!(read_image_data_blocking(&big_img.to_string_lossy())
            .unwrap_err()
            .contains("10 MiB"));
        let small_img = dir.join("small.png");
        std::fs::write(&small_img, b"not-really-png").unwrap();
        assert!(read_image_data_blocking(&small_img.to_string_lossy())
            .unwrap()
            .starts_with("data:image/png;base64,"));

        let db = pulpit_db::Db::open_or_create(&dir.join("t.db")).unwrap();
        let big_imp = dir.join("big.boardjson");
        std::fs::File::create(&big_imp)
            .unwrap()
            .set_len(IMPORT_READ_CAP_BYTES + 1)
            .unwrap();
        let err = import_boards_blocking(Arc::new(SqlBackend::new(db)), &big_imp.to_string_lossy())
            .unwrap_err();
        assert_eq!(err.matches("64 MiB").count(), 2);

        let devices = pulpit_v2::DeviceStore::load(dir.join("devices.json")).unwrap();
        let (device, plaintext) = devices.create("Tablet salon");
        let infos = device_infos(&devices);
        let json = serde_json::to_string(&infos).unwrap();
        assert_eq!(
            (infos.len(), &infos[0].id, infos[0].name.as_str()),
            (1, &device.id, "Tablet salon")
        );
        assert!(
            infos[0].created > 0
                && infos[0].last_seen > 0
                && !json.contains("token")
                && !json.contains(&plaintext)
        );

        let hub = pulpit_v2::V2Hub::new();
        let (tx, _rx) = tokio::sync::mpsc::channel(4);
        let session = hub.create(tx);
        hub.attach(&session);
        session.set_device(device.clone());
        assert!(revoke_and_teardown(&devices, &hub, &device.id));
        assert!(devices.list().is_empty() && *session.cancelled().borrow());
        assert!(!revoke_and_teardown(&devices, &hub, &device.id));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn v2_publish_skips_mapping_without_tablets() {
        use pulpit_legacy::Backend;
        use std::sync::atomic::AtomicUsize;

        /// v2 backend that counts tile reads, so "nothing was mapped" is
        /// observable from the publish helpers.
        struct Fake {
            boards: Mutex<Vec<BoardRow>>,
            tile_reads: AtomicUsize,
        }
        impl Backend for Fake {
            fn get_boards(&self) -> Vec<BoardRow> {
                self.boards.lock().unwrap().clone()
            }
            fn get_board_dims(&self, _: i64) -> Option<(i64, i64)> {
                Some((4, 3))
            }
            fn get_button(&self, id: i64) -> Option<ButtonRow> {
                self.tile_reads.fetch_add(1, Ordering::SeqCst);
                Some(ButtonRow {
                    id,
                    board_id: 1,
                    kind: "url".into(),
                    title: Some("T".into()),
                    ..Default::default()
                })
            }
        }
        let board = |id| BoardRow {
            id,
            name: format!("Board {id}"),
            width: 4,
            height: 3,
            ..Default::default()
        };
        let dir = scratch_dir("v2-publish");
        let fake = Arc::new(Fake {
            boards: Mutex::new(vec![board(1)]),
            tile_reads: AtomicUsize::new(0),
        });
        let v2 = Arc::new(pulpit_v2::V2State {
            hub: Arc::new(pulpit_v2::V2Hub::new()),
            backend: fake.clone(),
            devices: Arc::new(pulpit_v2::DeviceStore::load(dir.join("devices.json")).unwrap()),
            pairing: Arc::new(pulpit_v2::Pairing::new()),
            assets: Arc::new(pulpit_v2::AssetStore::open(dir.join("assets")).unwrap()),
            engine: Arc::new(pulpit_v2::StateEngine::new(pulpit_proto::SERIES_CAP)),
            generation: pulpit_v2::Generation::starting_at(1),
            boards_cache: Default::default(),
            pair_requests: Default::default(),
            config: Default::default(),
        });
        let state = DesktopState {
            backend: None,
            broadcaster: None,
            hub: None,
            port: 8500,
            ext: None,
            v2: Some(v2.clone()),
            hotkey: Mutex::new(String::new()),
            start_minimized: false,
            settings_path: None,
            aidev_config: None,
            spotify: None,
            spotify_path: None,
            obs: None,
            spotify_playlists: Mutex::new(None),
            tools: None,
            pet: None,
            vm_cache: Arc::new(Mutex::new(serde_json::Map::new())),
            season: tokio::sync::watch::channel(pulpit_season::Mode::from_editor_json(
                &Value::Null,
            ))
            .0,
        };
        let tile_reads = || fake.tile_reads.load(Ordering::SeqCst);
        tauri::async_runtime::block_on(async {
            v2.boards_snapshot().await;
            fake.boards.lock().unwrap().push(board(2));
            state.publish_tile_set(1, 7).await;
            state.publish_board_set(1).await;
            state.publish_board_set_many(&[1]).await;
            assert_eq!(tile_reads(), 0, "no tablet attached: no tile is mapped");
            assert_eq!(
                v2.generation(),
                4,
                "one generation per write, as a delta would"
            );
            // The next client syncs boards from after the writes, not the
            // snapshot cached before them.
            let (frame, generation) = v2.boards_snapshot().await;
            assert_eq!(generation, 4);
            let sync: pulpit_proto::BoardsSync =
                serde_json::from_value(frame.payload.clone().unwrap()).unwrap();
            assert_eq!(sync.boards.len(), 2);

            let (tx, _rx) = tokio::sync::mpsc::channel(4);
            let session = v2.hub.create(tx);
            v2.hub.attach(&session);
            state.publish_tile_set(1, 7).await;
            assert_eq!(
                tile_reads(),
                1,
                "a tablet attached: the delta is built for it"
            );
            assert_eq!(v2.generation(), 5);
        });
        let _ = std::fs::remove_dir_all(&dir);
    }
}
