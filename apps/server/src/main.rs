//! pulpit-server: headless legacy + v2 server binary (read-only DB).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use pulpit_backend::SqlBackend;
use pulpit_legacy::{AppState, Hub};
use serde_json::Value;
use tracing_subscriber::EnvFilter;

const SHUTDOWN_FLUSH_GRACE: Duration = Duration::from_millis(500);

struct HeadlessFeed {
    engine: Arc<pulpit_v2::StateEngine>,
    hub: Arc<Hub>,
}

impl pulpit_host::ClientFeed for HeadlessFeed {
    fn engine_set(&self, key: &str, value: Value) {
        self.engine.set(&pulpit_v2::ext_channel(key), value);
    }
    async fn broadcast_status(&self, payload: &str) {
        self.hub.broadcast("app_status_update", Some(payload)).await;
    }
    fn emit_status(&self, _payload: &Value) -> bool {
        true
    }
    fn has_legacy_clients(&self) -> bool {
        self.hub.try_len().unwrap_or(1) > 0
    }
    fn legacy_connect_count(&self) -> u64 {
        self.hub.connect_count()
    }
    /// Nothing on a headless server listens for host events.
    fn has_host_ui(&self) -> bool {
        false
    }
}

fn env_path(var: &str, default: PathBuf) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).unwrap_or(default)
}

fn read_json(path: PathBuf) -> Value {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let db_path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(pulpit_db::default_db_path);
    let db = pulpit_db::Db::open_read_only(Some(&db_path))
        .with_context(|| format!("opening {}", db_path.display()))?;

    let data_dir = pulpit_db::data_dir();
    let settings = read_json(data_dir.join("settings.json"));
    if let Some(lang @ ("pl" | "en")) = settings.get("lang").and_then(Value::as_str) {
        pulpit_i18n::set_locale(lang);
    }

    let ext_dir = env_path("PULPIT_EXT_DIR", data_dir.join("extensions"));
    let (ext_manager, ext_events) =
        pulpit_ext::ExtManager::load(&ext_dir, &settings, &pulpit_host::native_replaced());
    for (package, name, error) in ext_manager.summary() {
        match error {
            Some(e) => tracing::warn!(package, name, error = e, "extension disabled"),
            None => tracing::info!(package, name, "extension ready"),
        }
    }
    pulpit_host::register_inputs(&ext_manager);

    let spotify_path = env_path("PULPIT_SPOTIFY_CONFIG", data_dir.join("spotify.json"));
    let spotify = match pulpit_spotify::SpotifyConfig::load(&spotify_path) {
        Ok(cfg) if cfg.has_login() => Some(pulpit_spotify::Spotify::new(cfg, spotify_path)),
        Ok(_) => {
            tracing::info!("no Spotify login in spotify.json - Spotify disabled");
            None
        }
        Err(e) => {
            tracing::error!("spotify.json exists but cannot be read: {e} - Spotify disabled");
            None
        }
    };

    let hub = Arc::new(Hub::new());
    let (tools, tools_rx) = pulpit_tools::spawn_tools(data_dir.join("tools.json"), hub.clone());
    let (tools_board_tx, mut tools_board_rx) = tokio::sync::mpsc::unbounded_channel::<i64>();
    tools.set_board_sink(tools_board_tx);
    let (pet, pet_rx) = pulpit_tools::spawn_pet(data_dir.join("pet.json"));

    let obs_path = env_path("PULPIT_OBS_CONFIG", data_dir.join("obs.json"));
    let obs_config = pulpit_obs::ObsConfig::load(&obs_path).unwrap_or_else(|e| {
        tracing::error!("obs.json exists but cannot be read: {e} - OBS disabled");
        pulpit_obs::ObsConfig::default()
    });
    let (obs_push_tx, obs_push_rx) = tokio::sync::mpsc::unbounded_channel();
    let obs = pulpit_obs::Obs::new(obs_config, Some(obs_path), obs_push_tx);
    if !obs.status().await.enabled {
        tracing::info!("OBS not enabled in obs.json - OBS integration idle");
    }

    let (discord_push_tx, discord_push_rx) = tokio::sync::mpsc::unbounded_channel();
    let (vm_push_tx, vm_push_rx) = tokio::sync::mpsc::unbounded_channel();
    let pet_on_exit = pet.clone();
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
            .with_pet(Some(pet))
            .with_obs(Some(obs)),
    );
    backend.warm_discord();

    let concrete_backend = backend.clone();
    let state = Arc::new(AppState {
        hub,
        backend: backend as Arc<dyn pulpit_legacy::Backend>,
    });

    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(600));
        loop {
            interval.tick().await;
            let b = concrete_backend.clone();
            let ids = tokio::task::spawn_blocking(move || b.all_button_ids())
                .await
                .unwrap_or_default();
            tools.clean_deleted(&ids);
        }
    });

    let port: u16 = std::env::var("PULPIT_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(8500);
    let v2 = Arc::new(pulpit_v2::V2State {
        hub: Arc::new(pulpit_v2::V2Hub::new()),
        backend: state.backend.clone(),
        devices: Arc::new(pulpit_v2::DeviceStore::load(env_path(
            "PULPIT_DEVICES",
            data_dir.join("devices.json"),
        ))?),
        pairing: Arc::new(pulpit_v2::Pairing::new()),
        assets: Arc::new(pulpit_v2::AssetStore::open(env_path(
            "PULPIT_ASSETS",
            data_dir.join("assets"),
        ))?),
        engine: Arc::new(pulpit_v2::StateEngine::new(pulpit_proto::SERIES_CAP)),
        generation: pulpit_v2::Generation::starting_at(1),
        boards_cache: Default::default(),
        pair_requests: Default::default(),
        config: Default::default(),
    });
    let art_lru = Arc::new(pulpit_host::art::SharedArtLru::new());

    if std::env::var_os("PULPIT_NO_DISCOVERY").is_none() {
        match pulpit_v2::discovery::advertise(port, env!("CARGO_PKG_VERSION")) {
            Ok(d) => std::mem::forget(d),
            Err(e) => tracing::warn!("mDNS advertisement failed: {e}"),
        }
    }

    let feed = Arc::new(HeadlessFeed {
        engine: v2.engine.clone(),
        hub: state.hub.clone(),
    });
    tokio::spawn(pulpit_host::forward_ext_events(feed.clone(), ext_events));
    let consumers = || pulpit_host::consumer_reader(state.hub.clone(), Some(v2.hub.clone()), None);
    tokio::spawn(pulpit_host::speaker_watch(
        feed.clone(),
        state.backend.clone(),
        consumers(),
    ));
    tokio::spawn(pulpit_host::voicemeeter_watch(
        feed.clone(),
        state.backend.clone(),
        consumers(),
        Arc::new(|| 0),
        vm_push_rx,
        None,
        true,
    ));
    let aidev_config = env_path("PULPIT_AIDEV_CONFIG", data_dir.join("aidev.json"));
    let season_mode =
        pulpit_season::Mode::from_editor_json(&read_json(data_dir.join("editor.json")));
    for rx in [
        pulpit_sysinfo::spawn_push(consumers()),
        pulpit_aidev::spawn_push(pulpit_host::aidev_paths(aidev_config)),
        tools_rx,
        pet_rx,
        pulpit_season::spawn_push_fixed(season_mode),
        obs_push_rx,
        discord_push_rx,
    ] {
        tokio::spawn(pulpit_host::forward_producer(feed.clone(), rx));
    }

    let (legacy_hub, v2_hub_b) = (state.hub.clone(), v2.hub.clone());
    tokio::spawn(async move {
        use pulpit_proto::{BoardOpen, Frame, TYPE_BOARD_OPEN};
        while let Some(board) = tools_board_rx.recv().await {
            legacy_hub
                .broadcast("change_board", Some(&format!(r#"{{"boardId":{board}}}"#)))
                .await;
            v2_hub_b.broadcast_frame(&Frame::push_typed(TYPE_BOARD_OPEN, &BoardOpen { board }));
        }
    });

    match &spotify {
        Some(sp) => tokio::spawn(pulpit_host::spotify::forward_spotify(
            feed.clone(),
            pulpit_spotify::spawn_push(sp.clone(), consumers()),
            Some(v2.assets.clone()),
            art_lru.clone(),
        )),
        None => tokio::spawn(pulpit_host::spotify::forward_spotify_disabled(feed.clone())),
    };
    tokio::spawn(pulpit_host::media::forward_media(
        feed,
        pulpit_os::media::spawn_push(consumers()),
        Some(v2.assets.clone()),
        art_lru,
    ));
    tokio::spawn(pulpit_host::activity_loop(
        ext_manager,
        state.hub.clone(),
        Some(v2.hub.clone()),
    ));
    tokio::spawn(pulpit_v2::run_flusher(
        v2.engine.clone(),
        v2.hub.clone(),
        v2.config.patch_interval,
    ));

    let addr = SocketAddr::from(([0, 0, 0, 0], port));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!("pulpit server listening on {addr} (legacy /socket.io/ + v2 /v2/ws)");

    let hub_reaper = state.hub.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(30));
        loop {
            interval.tick().await;
            hub_reaper.reap(75).await;
        }
    });
    tokio::spawn(pulpit_v2::run_reaper(
        v2.hub.clone(),
        v2.config.ping_interval,
    ));

    let app = pulpit_legacy::router(state).merge(pulpit_v2::router(v2.clone()));
    let v2_hub = v2.hub.clone();
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .tcp_nodelay(true)
    .with_graceful_shutdown(async move {
        wait_for_terminate().await;
        pet_on_exit.flush();
        tracing::info!("shutdown requested - saying goodbye to v2 tablets");
        v2_hub.shutdown();
        tokio::time::sleep(SHUTDOWN_FLUSH_GRACE).await;
    })
    .await?;
    Ok(())
}

async fn wait_for_terminate() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm = signal(SignalKind::terminate()).expect("install SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = sigterm.recv() => {}
        }
    }
    #[cfg(windows)]
    {
        use tokio::signal::windows::{ctrl_break, ctrl_close, ctrl_shutdown};
        let mut close = ctrl_close().expect("install console close handler");
        let mut shutdown = ctrl_shutdown().expect("install system shutdown handler");
        let mut brk = ctrl_break().expect("install Ctrl+Break handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = close.recv() => {}
            _ = shutdown.recv() => {}
            _ = brk.recv() => {}
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
