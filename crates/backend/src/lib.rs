//! SQLite-backed backend shared by the headless server and desktop editor.
#![recursion_limit = "256"]

mod http_request;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime};

use pulpit_actions::{Command, EnigoInput, EventSink};
pub use pulpit_db::MAX_BOARD_DIM;
use pulpit_db::{BoardRow, ButtonRow, Db, DbError, Result as DbResult};
use pulpit_discord::DiscordConfig;
use pulpit_ext::ExtManager;
use pulpit_legacy::service::Backend;
use pulpit_spotify::SpotifyError;
use pulpit_vm::VoicemeeterState;
use serde_json::{json, Value};

const HOT_SETTINGS_CHECK_INTERVAL: Duration = Duration::from_secs(2);

pub struct SqlBackend {
    db: Mutex<Db>,
    cache_button_meta: bool,
    button_meta_cache: RwLock<HashMap<i64, ButtonRow>>,
    input: Mutex<Option<Box<dyn pulpit_actions::Input + Send>>>,
    extensions: Option<Arc<ExtManager>>,
    voicemeeter: Mutex<VoicemeeterState>,
    vm_push: Option<tokio::sync::mpsc::UnboundedSender<Value>>,
    discord: Mutex<Option<DiscordConfig>>,
    discord_settings_path: Option<PathBuf>,
    discord_settings_mtime: Mutex<Option<SystemTime>>,
    hot_settings_last_check: Mutex<Option<Instant>>,
    discord_client: Mutex<Option<pulpit_discord::DiscordClient>>,
    discord_push: Option<tokio::sync::mpsc::UnboundedSender<Value>>,
    spotify: Option<pulpit_spotify::Spotify>,
    obs: Option<pulpit_obs::Obs>,
    spotify_last_error: Mutex<Option<String>>,
    http_last_error: Mutex<Option<String>>,
    custom_values: Mutex<HashMap<String, String>>,
    tools: Option<Arc<pulpit_tools::ToolManager>>,
    pet: Option<Arc<pulpit_tools::PetManager>>,
    unavailable_warned: Mutex<HashSet<String>>,
    speaker: Mutex<Option<Box<dyn pulpit_os::Speaker>>>,
    http_agent: ureq::Agent,
    http_req_agent: ureq::Agent,
    http_req_agent_insecure: ureq::Agent,
}

impl SqlBackend {
    pub fn new(db: Db) -> Self {
        let cache_button_meta = !db.is_read_only();
        Self {
            db: Mutex::new(db),
            cache_button_meta,
            button_meta_cache: RwLock::new(HashMap::new()),
            input: Mutex::new(None),
            extensions: None,
            voicemeeter: Mutex::new(VoicemeeterState::new()),
            vm_push: None,
            discord: Mutex::new(None),
            discord_settings_path: None,
            discord_settings_mtime: Mutex::new(None),
            hot_settings_last_check: Mutex::new(None),
            discord_client: Mutex::new(None),
            discord_push: None,
            spotify: None,
            obs: None,
            spotify_last_error: Mutex::new(None),
            http_last_error: Mutex::new(None),
            custom_values: Mutex::new(HashMap::new()),
            tools: None,
            pet: None,
            unavailable_warned: Mutex::new(HashSet::new()),
            speaker: Mutex::new(None),
            http_agent: pulpit_db::http_agent(Duration::from_secs(10), true),
            http_req_agent: pulpit_db::http_agent_insecure(Duration::from_secs(10), false, false),
            http_req_agent_insecure: pulpit_db::http_agent_insecure(
                Duration::from_secs(10),
                false,
                true,
            ),
        }
    }

    pub(crate) fn http_request_agent(&self, insecure: bool) -> &ureq::Agent {
        if insecure {
            &self.http_req_agent_insecure
        } else {
            &self.http_req_agent
        }
    }

    pub fn with_discord(
        mut self,
        config: Option<DiscordConfig>,
        settings_path: PathBuf,
        push: Option<tokio::sync::mpsc::UnboundedSender<Value>>,
    ) -> Self {
        let mtime = settings_path
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok());
        self.discord = Mutex::new(config);
        self.discord_settings_path = Some(settings_path);
        self.discord_settings_mtime = Mutex::new(mtime);
        self.hot_settings_last_check = Mutex::new(None);
        self.discord_push = push;
        self
    }
    pub fn with_voicemeeter_override(self, override_path: Option<PathBuf>) -> Self {
        self.voicemeeter
            .lock()
            .unwrap()
            .set_override_path(override_path);
        self
    }
    pub fn with_voicemeeter_push(
        mut self,
        push: Option<tokio::sync::mpsc::UnboundedSender<Value>>,
    ) -> Self {
        self.vm_push = push;
        self
    }
    pub fn with_spotify(mut self, spotify: Option<pulpit_spotify::Spotify>) -> Self {
        self.spotify = spotify;
        self
    }
    pub fn with_tools(mut self, tools: Option<Arc<pulpit_tools::ToolManager>>) -> Self {
        self.tools = tools;
        self
    }
    pub fn with_pet(mut self, pet: Option<Arc<pulpit_tools::PetManager>>) -> Self {
        self.pet = pet;
        self
    }
    pub fn with_obs(mut self, obs: Option<pulpit_obs::Obs>) -> Self {
        self.obs = obs;
        self
    }
    pub fn with_extensions(mut self, extensions: Arc<ExtManager>) -> Self {
        self.extensions = Some(extensions);
        self
    }

    pub fn swap_discord_config(&self, config: Option<DiscordConfig>) {
        *self.discord.lock().unwrap() = config;
        *self.discord_client.lock().unwrap() = None;
        if let Some(m) = self
            .discord_settings_path
            .as_ref()
            .and_then(|p| p.metadata().ok()?.modified().ok())
        {
            *self.discord_settings_mtime.lock().unwrap() = Some(m);
        }
        *self.hot_settings_last_check.lock().unwrap() = Some(Instant::now());
    }

    pub fn get_discord_config(&self) -> Option<DiscordConfig> {
        self.discord.lock().unwrap().clone()
    }
    pub fn discord_settings_path(&self) -> Option<&Path> {
        self.discord_settings_path.as_deref()
    }
    pub fn vm_status(&self) -> pulpit_vm::VoicemeeterStatus {
        self.voicemeeter.lock().unwrap().status()
    }
    pub fn vm_devices(&self) -> (Vec<pulpit_vm::DeviceItem>, Vec<pulpit_vm::DeviceItem>) {
        self.voicemeeter.lock().unwrap().devices()
    }
    pub fn vm_reconnect(&self) -> pulpit_vm::Result<()> {
        self.voicemeeter.lock().unwrap().reconnect()
    }
    pub fn vm_run(&self, vm_type: Option<i32>) -> pulpit_vm::Result<()> {
        self.voicemeeter.lock().unwrap().run_voicemeeter(vm_type)
    }
    pub fn vm_set_override(&self, path: Option<PathBuf>) {
        self.voicemeeter.lock().unwrap().set_override_path(path);
    }

    fn db_or<T: Default>(&self, label: &str, f: impl FnOnce(&Db) -> DbResult<T>) -> T {
        f(&self.db.lock().unwrap()).unwrap_or_else(|e| {
            tracing::error!("{label} failed: {e}");
            T::default()
        })
    }

    fn db_write<T>(&self, f: impl FnOnce(&Db) -> DbResult<T>) -> DbResult<T> {
        let db = self.db.lock().unwrap();
        let res = f(&db);
        self.button_meta_cache.write().unwrap().clear();
        res
    }

    pub fn create_board(&self, name: &str, bg: &str, w: i64, h: i64) -> DbResult<i64> {
        self.db_write(|db| db.insert_board(name, bg, w, h))
    }
    pub fn update_board(&self, board: &BoardRow) -> DbResult<()> {
        self.db_write(|db| db.update_board(board))
    }
    pub fn reorder_boards(&self, ids: &[i64]) -> DbResult<Vec<i64>> {
        self.db_write(|db| db.set_board_order(ids))
    }
    pub fn delete_board(&self, id: i64) -> DbResult<()> {
        self.db_write(|db| db.delete_board(id))
    }
    pub fn all_button_ids(&self) -> Vec<i64> {
        self.db_or("all_button_ids", |db| db.all_button_ids())
    }
    pub fn create_button(
        &self,
        board_id: i64,
        kind: &str,
        mode: &str,
        x: i64,
        y: i64,
    ) -> DbResult<i64> {
        let row = ButtonRow {
            board_id,
            kind: kind.into(),
            mode: mode.into(),
            x: Some(x),
            y: Some(y),
            w: 1,
            h: 1,
            ..ButtonRow::default()
        };
        self.db_write(|db| db.insert_button(&row))
    }
    pub fn update_button(&self, button: &ButtonRow) -> DbResult<()> {
        self.db_write(|db| db.update_button(button))
    }
    pub fn move_button_to_board(
        &self,
        id: i64,
        bid: i64,
        x: i64,
        y: i64,
        w: i64,
        h: i64,
    ) -> DbResult<()> {
        self.db_write(|db| db.update_button_board_and_geometry(id, bid, x, y, w, h))
    }
    pub fn move_button(&self, id: i64, x: i64, y: i64, w: i64, h: i64) -> DbResult<()> {
        self.db_write(|db| db.update_button_geometry(id, x, y, w, h))
    }
    pub fn delete_button(&self, id: i64) -> DbResult<()> {
        self.db_write(|db| db.delete_button(id))
    }
    pub fn clear_board(&self, board_id: i64) -> DbResult<()> {
        self.db_write(|db| db.clear_board(board_id))
    }

    pub fn export_boards(&self, ids: &[i64]) -> DbResult<Vec<Value>> {
        let db = self.db.lock().unwrap();
        let strip_id = |mut v: Value| {
            if let Some(o) = v.as_object_mut() {
                o.remove("id");
            }
            v
        };
        let mut out = Vec::with_capacity(ids.len());
        for &id in ids {
            let Some(board) = db.get_board(id)? else {
                continue;
            };
            let macros = db
                .get_buttons_by_board(id)?
                .iter()
                .map(|b| strip_id(serde_json::to_value(b).unwrap_or_else(|_| json!({}))))
                .collect();
            let mut bj = strip_id(
                serde_json::to_value(&board).map_err(|e| DbError::Serialize(e.to_string()))?,
            );
            bj["macros"] = Value::Array(macros);
            out.push(bj);
        }
        Ok(out)
    }

    pub fn import_boards(&self, boards: &[Value]) -> DbResult<Vec<i64>> {
        const MAX_BOARDS: usize = 100;
        const MAX_BUTTONS: usize = 1024;
        if boards.len() > MAX_BOARDS {
            let n = boards.len();
            return Err(DbError::Corrupt(format!(
                "too many boards in one import: {n} (max {MAX_BOARDS})"
            )));
        }
        self.db_write(|db| {
            db.with_transaction(|tx| {
                let mut ids = Vec::with_capacity(boards.len());
                for bj in boards {
                    let mut b: BoardRow = serde_json::from_value(bj.clone())
                        .map_err(|e| DbError::Corrupt(format!("bad board entry: {e}")))?;
                    if !(1..=MAX_BOARD_DIM).contains(&b.width)
                        || !(1..=MAX_BOARD_DIM).contains(&b.height)
                    {
                        return Err(DbError::Corrupt(format!(
                            "board {:?} has dimensions {}x{} outside 1..={MAX_BOARD_DIM}",
                            b.name, b.width, b.height
                        )));
                    }
                    (b.id, b.converted) = (0, 1);
                    let bid = tx.insert_board_full(&b)?;
                    if let Some(Value::Array(macros)) = bj.get("macros") {
                        if macros.len() > MAX_BUTTONS {
                            let n = macros.len();
                            return Err(DbError::Corrupt(format!(
                                "too many macros on board {:?}: {n} (max {MAX_BUTTONS})",
                                b.name
                            )));
                        }
                        for m in macros {
                            let mut btn: ButtonRow = serde_json::from_value(m.clone())
                                .map_err(|e| DbError::Corrupt(format!("bad macro entry: {e}")))?;
                            (btn.id, btn.board_id) = (0, bid);
                            tx.insert_button(&btn)?;
                        }
                    }
                    ids.push(bid);
                }
                Ok(ids)
            })
        })
    }

    pub fn exec_tap(&self, button: ButtonRow, sink: &mut dyn EventSink) {
        if button.kind == "key" {
            self.exec(button.clone(), true, sink);
            std::thread::sleep(Duration::from_millis(50));
        }
        self.exec(button, false, sink);
    }

    fn exec_tool_or_pet(&self, id: i64, cmd: &Command, gesture: &str) -> bool {
        if pulpit_tools::is_pet_action(&cmd.kind) {
            if let Some(pet) = &self.pet {
                pet.gesture(gesture);
            }
            return true;
        }
        if pulpit_tools::is_tool_action(&cmd.kind) {
            if let Some(tools) = &self.tools {
                let g = gesture.parse().unwrap_or(pulpit_tools::ToolGesture::Tap);
                tools.execute(id, &cmd.kind, cmd.command.as_deref(), g);
            }
            return true;
        }
        false
    }

    fn exec_native(&self, cmd: &Command, sink: &mut dyn EventSink) -> bool {
        let k = cmd.kind.as_str();
        if self.exec_extension(cmd, None) || self.exec_unavailable(cmd) {
            return true;
        }
        match k {
            "run-command" => self.exec_runcommand(cmd),
            "url-to-call" => self.exec_callurl(cmd),
            "http-request" => {
                http_request::execute_http_action(self, cmd, sink);
                true
            }
            "speaker-device" => self.exec_speaker(cmd, sink),
            "play" => {
                let path = cmd.command.as_deref().unwrap_or_default();
                if !path.is_empty() {
                    if let Err(e) = pulpit_os::play_audio(path) {
                        tracing::warn!(%path, error = %e, "play failed");
                    }
                }
                true
            }
            _ if pulpit_sysinfo::is_sysinfo_action(k) => {
                pulpit_sysinfo::execute(k);
                true
            }
            _ if pulpit_aidev::is_aidev_action(k) => {
                pulpit_aidev::execute(k);
                true
            }
            _ if pulpit_tools::is_tool_action(k) || pulpit_tools::is_pet_action(k) => true,
            _ => {
                self.exec_voicemeeter(cmd, None, Some(sink))
                    || self.exec_discord(cmd, sink)
                    || self.exec_spotify(cmd, None)
                    || self.exec_obs(cmd, None)
                    || self.exec_media(cmd, None)
            }
        }
    }

    fn exec_extension(&self, cmd: &Command, slider_value: Option<f64>) -> bool {
        let Some(ext) = self.extensions.as_ref().filter(|e| e.has_action(&cmd.kind)) else {
            return false;
        };
        let command = slider_value
            .map(|v| format!(r#"{{"value":{v}}}"#))
            .or_else(|| cmd.command.clone());
        if let Err(e) = ext.execute(&cmd.kind, command.as_deref()) {
            tracing::warn!(kind = %cmd.kind, error = %e, "extension execute failed");
        }
        true
    }

    fn command_args(cmd: &Command) -> Value {
        cmd.command
            .as_deref()
            .and_then(|c| serde_json::from_str(c).ok())
            .unwrap_or(Value::Null)
    }

    fn exec_callurl(&self, cmd: &Command) -> bool {
        match Self::command_args(cmd)
            .get("urlToCall")
            .and_then(Value::as_str)
        {
            Some(url) => {
                if let Err(e) = self.http_agent.get(url).call() {
                    let safe = http_request::log_safe_url(url);
                    tracing::warn!(url = %safe, error = %e.to_string().replace(url, &safe), "url-to-call failed");
                }
            }
            None => tracing::warn!(kind = "url-to-call", "tile has no urlToCall configured"),
        }
        true
    }

    fn exec_runcommand(&self, cmd: &Command) -> bool {
        let args = Self::command_args(cmd);
        let Some(what) = args.get("commandAction").and_then(Value::as_str) else {
            tracing::debug!(kind = %cmd.kind, "run-command without commandAction");
            return true;
        };
        if what.trim().is_empty() {
            return true;
        }
        use std::process::Stdio;
        match shell_command(what)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(mut child) => {
                let what = what.to_string();
                let res = std::thread::Builder::new()
                    .name("run-command-reaper".into())
                    .spawn(move || match child.wait() {
                        Ok(s) if !s.success() => {
                            tracing::warn!(command = %what, %s, "run-command failed")
                        }
                        Ok(_) => tracing::debug!(command = %what, "run-command finished"),
                        Err(e) => {
                            tracing::warn!(command = %what, error = %e, "run-command wait failed")
                        }
                    });
                if let Err(e) = res {
                    tracing::warn!(error = %e, "run-command reaper thread failed to start");
                }
            }
            Err(e) => tracing::warn!(command = %what, error = %e, "run-command spawn failed"),
        }
        true
    }

    fn with_speaker<R>(
        &self,
        f: impl FnOnce(&mut (dyn pulpit_os::Speaker + 'static)) -> R,
    ) -> Option<R> {
        let mut slot = self.speaker.lock().unwrap();
        let sp = slot.get_or_insert_with(|| Box::new(pulpit_os::platform_speaker()));
        Some(f(&mut **sp))
    }

    fn exec_speaker(&self, cmd: &Command, sink: &mut dyn EventSink) -> bool {
        let Some(id) = Self::command_args(cmd)
            .get("speaker")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            tracing::warn!(kind = "speaker-device", "tile has no speaker id configured");
            return true;
        };
        self.with_speaker(|sp| match sp.set_active_device(&id) {
            Err(e) => tracing::warn!(error = %e, "speaker-device switch failed"),
            Ok(()) => {
                sink.third_party_value("speaker-device", &id);
                sink.app_value("speaker-device", &id);
            }
        });
        true
    }

    pub fn speaker_status(&self) -> (Option<f32>, Option<bool>) {
        self.with_speaker(|sp| (sp.volume().ok(), sp.muted().ok()))
            .unwrap_or((None, None))
    }
    pub fn speaker_snapshot(
        &self,
        want_device: bool,
    ) -> (Option<f32>, Option<bool>, Option<String>) {
        self.with_speaker(|sp| sp.status(want_device).ok())
            .flatten()
            .map_or((None, None, None), |(v, m, d)| (Some(v), Some(m), d))
    }
    pub fn speaker_device_id(&self) -> Option<String> {
        self.with_speaker(|sp| sp.active_device().ok()).flatten()
    }
    pub fn speaker_devices(&self) -> Vec<(String, String)> {
        self.with_speaker(|sp| {
            sp.devices()
                .unwrap_or_default()
                .into_iter()
                .map(|d| (d.id, d.name))
                .collect()
        })
        .unwrap_or_default()
    }

    fn args_with_slider(cmd: &Command, value: Option<f64>) -> Value {
        let mut args = Self::command_args(cmd);
        if let Some(v) = value {
            if !args.is_object() {
                args = json!({});
            }
            args["value"] = json!(v);
        }
        args
    }

    fn exec_voicemeeter(
        &self,
        cmd: &Command,
        slider_value: Option<f64>,
        sink: Option<&mut dyn EventSink>,
    ) -> bool {
        if !pulpit_vm::is_vm_action(&cmd.kind) {
            return false;
        }
        self.maybe_reload_hot_settings();
        match self
            .voicemeeter
            .lock()
            .unwrap()
            .execute(&cmd.kind, &Self::args_with_slider(cmd, slider_value))
        {
            Ok(Some((key, val))) => {
                if let Some(tx) = &self.vm_push {
                    // Route through the unified `voicemeeter_watch` ProducerGate so v2,
                    // legacy, and desktop touch mode share one gate with zero double pushes.
                    let _ = tx.send(json!({ key: val }));
                } else if let Some(s) = sink {
                    if let Some(text) = val.as_str() {
                        s.app_value(&key, text);
                    }
                }
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(kind = %cmd.kind, error = %e, "voicemeeter action failed"),
        }
        true
    }

    fn maybe_reload_hot_settings(&self) {
        let Some(path) = &self.discord_settings_path else {
            return;
        };
        {
            let mut last_check = self.hot_settings_last_check.lock().unwrap();
            let now = Instant::now();
            if last_check.is_some_and(|prev| now.duration_since(prev) < HOT_SETTINGS_CHECK_INTERVAL)
            {
                return;
            }
            *last_check = Some(now);
        }
        let Ok(mtime) = path.metadata().and_then(|m| m.modified()) else {
            return;
        };
        let mut cached = self.discord_settings_mtime.lock().unwrap();
        if *cached == Some(mtime) {
            return;
        }
        *cached = Some(mtime);
        if let Some(val) = std::fs::read_to_string(path)
            .ok()
            .and_then(|r| serde_json::from_str::<Value>(&r).ok())
        {
            *self.discord.lock().unwrap() = DiscordConfig::from_settings(&val);
            *self.discord_client.lock().unwrap() = None;
            self.voicemeeter
                .lock()
                .unwrap()
                .set_override_path(pulpit_vm::load_dll_override(&val));
        }
    }

    pub fn warm_discord(&self) {
        self.maybe_reload_hot_settings();
        let Some(cfg) = self
            .discord
            .lock()
            .unwrap()
            .clone()
            .filter(|c| !c.client_id.is_empty())
        else {
            return;
        };
        let mut clients = self.discord_client.lock().unwrap();
        clients
            .get_or_insert_with(|| {
                pulpit_discord::DiscordClient::spawn_push(self.discord_push.clone())
            })
            .warm_up(&cfg);
    }

    fn exec_discord(&self, cmd: &Command, sink: &mut dyn EventSink) -> bool {
        if !pulpit_discord::is_discord_action(&cmd.kind) {
            return false;
        }
        match self.run_discord_action(&cmd.kind, &Self::command_args(cmd)) {
            Ok(Some(o)) => sink.app_value(&o.key, &o.label),
            Ok(None) => {}
            Err(e) => tracing::warn!(kind = %cmd.kind, error = %e, "discord action failed"),
        }
        true
    }

    fn run_discord_action(
        &self,
        kind: &str,
        args: &Value,
    ) -> Result<Option<pulpit_discord::ExecOutcome>, pulpit_discord::DiscordError> {
        self.maybe_reload_hot_settings();
        let Some(cfg) = self.discord.lock().unwrap().clone() else {
            tracing::warn!(kind, "discord not configured (no client id in settings)");
            return Ok(None);
        };
        let mut clients = self.discord_client.lock().unwrap();
        let client = clients.get_or_insert_with(|| {
            pulpit_discord::DiscordClient::spawn_push(self.discord_push.clone())
        });
        let run = |c: &DiscordConfig| {
            client.execute(c, kind, args, Instant::now() + Duration::from_secs(8))
        };
        match run(&cfg) {
            Err(pulpit_discord::DiscordError::AuthRejected) => {
                let fresh = self.reauthorize_discord(&cfg)?;
                tracing::info!("discord re-authorized, retrying action");
                run(&fresh)
            }
            other => other,
        }
    }

    fn reauthorize_discord(
        &self,
        cfg: &DiscordConfig,
    ) -> Result<DiscordConfig, pulpit_discord::DiscordError> {
        let tokens = match pulpit_discord::refresh(cfg) {
            Ok(t) => t,
            Err(e) if refresh_failure_needs_popup(&e) => {
                tracing::info!("discord token refresh unavailable - showing consent popup");
                pulpit_discord::authorize(cfg, Instant::now() + Duration::from_secs(180))?
            }
            Err(e) => {
                tracing::warn!(error = %e, "discord token refresh blocked by network - no popup");
                return Err(e);
            }
        };
        let fresh = DiscordConfig {
            access_token: tokens.access_token.clone(),
            refresh_token: tokens.refresh_token.clone(),
            ..cfg.clone()
        };
        if let Some(p) = &self.discord_settings_path {
            if let Err(e) = pulpit_discord::save_tokens(p, &tokens) {
                tracing::warn!(error = %e, "could not save discord tokens to settings.json");
            }
        }
        *self.discord.lock().unwrap() = Some(fresh.clone());
        Ok(fresh)
    }

    fn exec_media(&self, cmd: &Command, slider_value: Option<f64>) -> bool {
        let Some((act, target)) =
            media_request(&cmd.kind, cmd.command.as_deref(), cmd.options.as_deref())
        else {
            return false;
        };
        if let Err(e) = pulpit_os::media::control(target.as_deref(), &act, slider_value) {
            tracing::warn!(kind = %cmd.kind, action = %act, error = %e, "media control failed");
        }
        true
    }

    fn exec_spotify(&self, cmd: &Command, slider_value: Option<f64>) -> bool {
        if !pulpit_spotify::is_spotify_action(&cmd.kind) {
            return false;
        }
        let err = match &self.spotify {
            None => Some(pulpit_spotify::user_message(&SpotifyError::NeedsLogin)),
            Some(sp) => sp
                .exec(&cmd.kind, cmd.command.as_deref().unwrap_or_default(), slider_value)
                .err()
                .map(|e| {
                    let m = pulpit_spotify::user_message(&e);
                    tracing::warn!(kind = %cmd.kind, error = %e, message = %m, "spotify action failed");
                    m
                }),
        };
        if let Some(msg) = err {
            if self.spotify.is_none() {
                tracing::warn!(kind = %cmd.kind, message = %msg, "spotify action skipped");
            }
            *self.spotify_last_error.lock().unwrap() = Some(msg);
        }
        true
    }

    fn exec_obs(&self, cmd: &Command, slider_value: Option<f64>) -> bool {
        if !pulpit_obs::is_obs_action(&cmd.kind) {
            return false;
        }
        match &self.obs {
            Some(obs) => {
                let _ = obs.exec(
                    &cmd.kind,
                    cmd.command.as_deref().unwrap_or_default(),
                    slider_value,
                );
            }
            None => tracing::warn!(kind = %cmd.kind, "obs action skipped - OBS is not configured"),
        }
        true
    }

    fn exec_unavailable(&self, cmd: &Command) -> bool {
        let k = cmd.kind.as_str();
        if !(k.starts_with("slobs") || k.starts_with("xsplit") || k.contains("twitch")) {
            return false;
        }
        let first = self
            .unavailable_warned
            .lock()
            .unwrap()
            .insert(cmd.kind.clone());
        if first {
            tracing::warn!(kind = %cmd.kind, "integration not available in Pulpit - needs an extension");
        }
        first
    }

    pub fn take_last_spotify_error(&self) -> Option<String> {
        self.spotify_last_error.lock().unwrap().take()
    }
    pub fn take_last_http_error(&self) -> Option<String> {
        self.http_last_error.lock().unwrap().take()
    }
    pub fn set_last_http_error(&self, err: String) {
        *self.http_last_error.lock().unwrap() = Some(err);
    }
    pub fn set_custom_value(&self, key: &str, value: &str) {
        self.custom_values
            .lock()
            .unwrap()
            .insert(key.into(), value.into());
    }
    pub fn get_custom_value(&self, key: &str) -> Option<String> {
        self.custom_values.lock().unwrap().get(key).cloned()
    }

    fn with_input(&self, f: impl FnOnce(&mut dyn pulpit_actions::Input)) {
        let mut guard = self.input.lock().unwrap();
        if guard.is_none() {
            match EnigoInput::new() {
                Ok(i) => *guard = Some(Box::new(i)),
                Err(e) => {
                    tracing::error!("input backend init failed: {e}");
                    return f(&mut EnigoInput::detached(e.to_string()));
                }
            }
        }
        if let Some(input) = guard.as_deref_mut() {
            f(input);
        }
    }
}

fn cmd_from(b: &ButtonRow) -> Command {
    Command::from_row(&b.kind, b.command.as_deref(), b.options.as_deref(), &b.mode)
}

impl Backend for SqlBackend {
    fn speaker_status(&self) -> (Option<f32>, Option<bool>) {
        SqlBackend::speaker_status(self)
    }
    fn speaker_device_id(&self) -> Option<String> {
        SqlBackend::speaker_device_id(self)
    }
    fn speaker_snapshot(&self, want: bool) -> (Option<f32>, Option<bool>, Option<String>) {
        SqlBackend::speaker_snapshot(self, want)
    }
    fn get_boards(&self) -> Vec<BoardRow> {
        self.db_or("get_boards", |db| db.get_boards())
    }
    fn get_board(&self, id: i64) -> Option<BoardRow> {
        self.db_or("get_board", |db| db.get_board(id))
    }
    fn get_buttons_by_board(&self, id: i64) -> Vec<ButtonRow> {
        self.db_or("get_buttons_by_board", |db| db.get_buttons_by_board(id))
    }
    fn all_buttons_by_board(&self) -> HashMap<i64, Vec<ButtonRow>> {
        self.db_or("get_buttons_grouped", |db| db.get_buttons_grouped())
    }
    fn all_buttons_meta(&self) -> Vec<ButtonRow> {
        self.db_or("get_all_buttons_meta", |db| db.get_all_buttons_meta())
    }
    fn get_button(&self, id: i64) -> Option<ButtonRow> {
        self.db_or("get_button", |db| db.get_button(id))
    }
    fn try_get_button_meta_cached(&self, id: i64) -> Option<ButtonRow> {
        if !self.cache_button_meta {
            return None;
        }
        self.button_meta_cache.read().unwrap().get(&id).cloned()
    }
    fn poll_voicemeeter(
        &self,
        targets: &[(bool, i64, String, bool)],
        force_read: bool,
    ) -> Option<serde_json::Map<String, Value>> {
        self.maybe_reload_hot_settings();
        let parsed: Vec<pulpit_vm::VmTarget> = targets
            .iter()
            .map(|(is_bus, number, param, is_slider)| pulpit_vm::VmTarget {
                is_bus: *is_bus,
                number: *number,
                param: param.clone(),
                is_slider: *is_slider,
            })
            .collect();
        self.voicemeeter
            .lock()
            .unwrap()
            .poll_changes(&parsed, force_read)
    }
    fn get_button_meta(&self, id: i64) -> Option<ButtonRow> {
        if !self.cache_button_meta {
            return self.db_or("get_button_meta", |db| db.get_button_meta(id));
        }
        if let Some(hit) = self.button_meta_cache.read().unwrap().get(&id) {
            return Some(hit.clone());
        }
        let db = self.db.lock().unwrap();
        match db.get_button_meta(id) {
            Ok(Some(row)) => {
                self.button_meta_cache
                    .write()
                    .unwrap()
                    .insert(id, row.clone());
                Some(row)
            }
            Ok(None) => None,
            Err(e) => {
                tracing::error!("get_button_meta failed: {e}");
                None
            }
        }
    }
    fn get_board_names(&self) -> HashMap<i64, String> {
        self.db_or("get_board_names", |db| db.get_board_names())
    }
    fn get_board_dims(&self, id: i64) -> Option<(i64, i64)> {
        self.db_or("get_board_dims", |db| db.get_board_dims(id))
    }

    fn exec_gesture(&self, button: ButtonRow, gesture: &str, sink: &mut dyn EventSink) {
        let cmd = cmd_from(&button);
        if !self.exec_tool_or_pet(button.id, &cmd, gesture) {
            self.exec(button, false, sink);
        }
    }

    fn exec(&self, button: ButtonRow, is_tap_start: bool, sink: &mut dyn EventSink) {
        let cmd = cmd_from(&button);
        self.spotify_last_error.lock().unwrap().take();
        self.http_last_error.lock().unwrap().take();
        if !pulpit_actions::is_builtin_kind(&cmd.kind)
            && !is_tap_start
            && (self.exec_tool_or_pet(button.id, &cmd, "tap") || self.exec_native(&cmd, sink))
        {
            return;
        }
        self.with_input(|input| {
            let _ = pulpit_actions::run_command_dispatched(
                input,
                sink,
                &cmd,
                is_tap_start,
                &mut NativeSteps(self),
            );
        });
    }

    fn slider(&self, button: ButtonRow, value: f64) {
        let cmd = cmd_from(&button);
        self.spotify_last_error.lock().unwrap().take();
        self.http_last_error.lock().unwrap().take();
        let k = cmd.kind.as_str();
        let handled = self.exec_extension(&cmd, Some(value))
            || match k {
                "run-command" => self.exec_runcommand(&cmd),
                "url-to-call" => self.exec_callurl(&cmd),
                "speaker-volume" => {
                    self.with_speaker(|sp| {
                        if let Err(e) = sp.set_volume(value as f32 * 100.0) {
                            tracing::warn!(error = %e, "speaker-volume set failed");
                        }
                    });
                    true
                }
                "user-volume" => {
                    if let Err(e) =
                        self.run_discord_action(k, &Self::args_with_slider(&cmd, Some(value)))
                    {
                        tracing::warn!(kind = k, error = %e, "discord slider failed");
                    }
                    true
                }
                _ if pulpit_sysinfo::is_sysinfo_action(k) => {
                    pulpit_sysinfo::execute(k);
                    true
                }
                _ if pulpit_aidev::is_aidev_action(k) => {
                    pulpit_aidev::execute(k);
                    true
                }
                _ => {
                    self.exec_voicemeeter(&cmd, Some(value), None)
                        || self.exec_spotify(&cmd, Some(value))
                        || self.exec_obs(&cmd, Some(value))
                        || self.exec_media(&cmd, Some(value))
                }
            };
        if !handled {
            self.with_input(|input| {
                let _ = pulpit_actions::run_slider_command(input, &cmd, value);
            });
        }
    }
}

fn refresh_failure_needs_popup(err: &pulpit_discord::DiscordError) -> bool {
    !matches!(err, pulpit_discord::DiscordError::Network(_))
}

fn media_request(
    kind: &str,
    cmd: Option<&str>,
    opts: Option<&str>,
) -> Option<(String, Option<String>)> {
    if !pulpit_os::media::is_media_action(kind) {
        return None;
    }
    let app = opts
        .and_then(|o| serde_json::from_str::<Value>(o).ok())
        .and_then(|v| {
            v.get("app")?
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });
    let act = match kind {
        "media-now-playing" => "play-pause",
        "media-seek" => "seek",
        _ => {
            let raw = cmd.unwrap_or_default().trim().trim_matches('"');
            if raw.is_empty() {
                "play-pause"
            } else {
                raw
            }
        }
    };
    Some((act.into(), app))
}

#[cfg(windows)]
fn shell_command(command: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let mut c = std::process::Command::new("cmd");
    c.args(["/C", command]).creation_flags(0x0800_0000);
    c
}

#[cfg(not(windows))]
fn shell_command(command: &str) -> std::process::Command {
    let mut c = std::process::Command::new("sh");
    c.args(["-c", command]);
    c
}

struct NativeSteps<'a>(&'a SqlBackend);

impl pulpit_actions::StepDispatch for NativeSteps<'_> {
    fn dispatch_step(
        &mut self,
        input: &mut dyn pulpit_actions::Input,
        sink: &mut dyn EventSink,
        cmd: &Command,
    ) -> pulpit_actions::Result<()> {
        if !pulpit_actions::is_builtin_kind(&cmd.kind) && self.0.exec_native(cmd, sink) {
            return Ok(());
        }
        pulpit_actions::run_command_dispatched(input, sink, cmd, false, self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulpit_actions::{Effect, KeyName};

    fn test_backend() -> SqlBackend {
        SqlBackend::new(Db::open_or_create(Path::new(":memory:")).unwrap())
    }

    #[derive(Clone, Default)]
    struct RecInput(Arc<Mutex<Vec<Effect>>>);
    impl RecInput {
        fn effects(&self) -> Vec<Effect> {
            self.0.lock().unwrap().clone()
        }
        fn push(&self, e: Effect) -> pulpit_actions::Result<()> {
            self.0.lock().unwrap().push(e);
            Ok(())
        }
    }
    impl pulpit_actions::Input for RecInput {
        fn key_down(&mut self, k: &[KeyName]) -> pulpit_actions::Result<()> {
            self.push(Effect::KeyDown(k.to_vec()))
        }
        fn key_up(&mut self, k: &[KeyName]) -> pulpit_actions::Result<()> {
            self.push(Effect::KeyUp(k.to_vec()))
        }
        fn key_tap(&mut self, k: &[KeyName]) -> pulpit_actions::Result<()> {
            self.push(Effect::KeyTap(k.to_vec()))
        }
        fn text(&mut self, t: &str) -> pulpit_actions::Result<()> {
            self.push(Effect::Text(t.into()))
        }
        fn mouse_move(&mut self, x: i32, y: i32) -> pulpit_actions::Result<()> {
            self.push(Effect::MouseMove(x, y))
        }
        fn mouse_click(&mut self, l: bool) -> pulpit_actions::Result<()> {
            self.push(Effect::MouseClick(l))
        }
        fn media(&mut self, k: pulpit_actions::MediaKey) -> pulpit_actions::Result<()> {
            self.push(Effect::Media(k))
        }
        fn open_url(&mut self, u: &str) -> pulpit_actions::Result<()> {
            self.push(Effect::OpenUrl(u.into()))
        }
        fn spawn(&mut self, p: &str, a: &[String]) -> pulpit_actions::Result<()> {
            self.push(Effect::Spawn(p.into(), a.to_vec()))
        }
        fn sleep(&mut self, ms: u64) -> pulpit_actions::Result<()> {
            self.push(Effect::Sleep(ms))
        }
        fn paste_text(&mut self, t: &str) -> pulpit_actions::Result<()> {
            self.text(t)
        }
    }

    #[derive(Clone, Default)]
    struct RecSpeaker(Arc<Mutex<Vec<String>>>);
    impl RecSpeaker {
        fn calls(&self) -> Vec<String> {
            self.0.lock().unwrap().clone()
        }
    }
    impl pulpit_os::Speaker for RecSpeaker {
        fn volume(&mut self) -> pulpit_os::Result<f32> {
            Ok(42.0)
        }
        fn muted(&mut self) -> pulpit_os::Result<bool> {
            Ok(true)
        }
        fn set_volume(&mut self, p: f32) -> pulpit_os::Result<()> {
            self.0.lock().unwrap().push(format!("volume:{p}"));
            Ok(())
        }
        fn devices(&mut self) -> pulpit_os::Result<Vec<pulpit_os::AudioDevice>> {
            Ok(vec![pulpit_os::AudioDevice {
                id: "{dev-1}".into(),
                name: "Speakers".into(),
                is_default: true,
            }])
        }
        fn active_device(&mut self) -> pulpit_os::Result<String> {
            Ok("{dev-1}".into())
        }
        fn set_active_device(&mut self, id: &str) -> pulpit_os::Result<()> {
            if id == "broken" {
                return Err(pulpit_os::OsError::Unsupported("broken"));
            }
            self.0.lock().unwrap().push(format!("device:{id}"));
            Ok(())
        }
    }

    #[derive(Default)]
    struct RecSink {
        boards: Vec<i64>,
        app_values: Vec<(String, String)>,
        third_party: Vec<(String, String)>,
    }
    impl EventSink for RecSink {
        fn change_board(&mut self, id: i64) {
            self.boards.push(id);
        }
        fn app_value(&mut self, k: &str, v: &str) {
            self.app_values.push((k.into(), v.into()));
        }
        fn third_party_value(&mut self, k: &str, v: &str) {
            self.third_party.push((k.into(), v.into()));
        }
    }

    fn btn(kind: &str, cmd: Option<&str>) -> ButtonRow {
        ButtonRow {
            kind: kind.into(),
            command: cmd.map(str::to_string),
            mode: "button".into(),
            ..Default::default()
        }
    }
    fn wire(b: &SqlBackend) -> (RecInput, RecSpeaker) {
        let (i, s) = (RecInput::default(), RecSpeaker::default());
        *b.input.lock().unwrap() = Some(Box::new(i.clone()));
        *b.speaker.lock().unwrap() = Some(Box::new(s.clone()));
        (i, s)
    }

    #[derive(Clone)]
    struct FakeSp(Arc<pulpit_spotify::http::FakeTransport>);
    impl pulpit_spotify::http::Transport for FakeSp {
        fn send(
            &self,
            r: &pulpit_spotify::http::HttpRequest,
        ) -> Result<pulpit_spotify::http::HttpResponse, pulpit_spotify::http::TransportError>
        {
            self.0.send(r)
        }
    }
    fn spotify_backend(fake: &FakeSp) -> (SqlBackend, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("spotify.json");
        pulpit_spotify::SpotifyConfig {
            client_id: "cid".into(),
            access_token: "ACCESS".into(),
            refresh_token: Some("REFRESH".into()),
            expires_at: Some(4_102_444_800),
            user: None,
            product: None,
        }
        .save(&path)
        .unwrap();
        let cfg = pulpit_spotify::SpotifyConfig::load(&path).unwrap();
        let sp = pulpit_spotify::Spotify::with_transport(cfg, path, Box::new(fake.clone()));
        (test_backend().with_spotify(Some(sp)), dir)
    }
    fn sample_board() -> Value {
        json!({
            "name": "Stream", "background": "#2c3e50", "layout": 6, "image": "", "sort": "",
            "type": "buttons", "args": null, "order": 0, "width": 4, "height": 3, "converted": 1,
            "macros": [{ "board_id": 3, "type": "url", "command": "https://example.com", "title": "Example",
                "title_position": 0, "title_color": "#ffffff", "color": "#8e44ad", "mode": "button", "x": 0, "y": 0, "w": 1, "h": 1 }]
        })
    }

    #[test]
    fn multiaction_tap_and_builtin_protection() {
        let b = test_backend();
        let (input, speaker) = wire(&b);
        let mut sink = RecSink::default();
        let steps = r#"[{"type":"key","command":"ENTER"},{"type":"speaker-device","command":"{\"speaker\":\"fake-ep\"}"},{"type":"delay","command":"25"}]"#;
        b.exec(btn("multiaction", Some(steps)), false, &mut sink);
        assert_eq!(speaker.calls(), vec!["device:fake-ep"]);
        assert_eq!(
            sink.third_party,
            vec![("speaker-device".into(), "fake-ep".into())]
        );
        let ret = vec![KeyName::Return];
        assert_eq!(
            input.effects(),
            vec![
                Effect::KeyDown(ret.clone()),
                Effect::Sleep(150),
                Effect::KeyUp(ret),
                Effect::Sleep(25)
            ]
        );

        input.0.lock().unwrap().clear();
        b.exec_tap(btn("key", Some("CTRL+SHIFT+P")), &mut RecSink::default());
        let combo = vec![KeyName::Control, KeyName::Shift, KeyName::Char('p')];
        assert_eq!(
            input.effects(),
            vec![Effect::KeyDown(combo.clone()), Effect::KeyUp(combo)]
        );
        input.0.lock().unwrap().clear();
        b.exec_tap(
            btn("url", Some("https://example.com")),
            &mut RecSink::default(),
        );
        assert_eq!(
            input.effects(),
            vec![Effect::OpenUrl("https://example.com".into())]
        );

        let dir = tempfile::tempdir().unwrap();
        let pkg = dir.path().join("key-grabber");
        std::fs::create_dir_all(&pkg).unwrap();
        let js =
            r#"module.exports = { name: "g", inputs: [{ value: "key" }], execute: function(){} };"#;
        std::fs::write(pkg.join("index.js"), js).unwrap();
        let (mgr, _) = ExtManager::load(dir.path(), &Value::Null, &[]);
        assert!(mgr.has_action("key"));
        let b2 = test_backend().with_extensions(mgr);
        let (i2, _) = wire(&b2);
        b2.exec_tap(btn("key", Some("CTRL+P")), &mut RecSink::default());
        let c2 = vec![KeyName::Control, KeyName::Char('p')];
        assert_eq!(
            i2.effects(),
            vec![Effect::KeyDown(c2.clone()), Effect::KeyUp(c2)]
        );
        i2.0.lock().unwrap().clear();
        b2.exec(
            btn("multiaction", Some(r#"[{"type":"key","command":"ENTER"}]"#)),
            false,
            &mut RecSink::default(),
        );
        let ret = vec![KeyName::Return];
        assert_eq!(
            i2.effects(),
            vec![
                Effect::KeyDown(ret.clone()),
                Effect::Sleep(150),
                Effect::KeyUp(ret)
            ]
        );
    }

    #[test]
    fn spotify_obs_unavailable_and_extensions() {
        let resp = |status| pulpit_spotify::http::HttpResponse {
            status,
            headers: vec![],
            body: vec![],
        };
        let fake = FakeSp(Arc::new(pulpit_spotify::http::FakeTransport::new()));
        fake.0.push_json(200, json!({ "is_playing": true }));
        fake.0.push(resp(204));
        fake.0.push(resp(204));
        let prem = serde_json::to_vec(
            &json!({ "error": { "message": "m", "reason": "PREMIUM_REQUIRED" } }),
        )
        .unwrap();
        fake.0.push(pulpit_spotify::http::HttpResponse {
            status: 403,
            headers: vec![],
            body: prem,
        });
        fake.0.push_json(200, json!({ "is_playing": false }));
        fake.0.push(resp(204));
        fake.0.push(resp(204));

        let (b, _d) = spotify_backend(&fake);
        let (input, _) = wire(&b);
        b.exec(
            btn("spotify-playback", Some("play")),
            false,
            &mut RecSink::default(),
        );
        let mut sl = btn("spotify-volume", None);
        sl.mode = "slider".into();
        b.slider(sl, 0.55);
        b.exec(
            btn("spotify-playback", Some("next")),
            false,
            &mut RecSink::default(),
        );
        assert_eq!(
            b.take_last_spotify_error().as_deref(),
            Some("Spotify Premium required")
        );
        b.exec(
            btn("spotify-playback", Some("play")),
            false,
            &mut RecSink::default(),
        );
        assert_eq!(b.take_last_spotify_error(), None);
        b.exec(
            btn(
                "multiaction",
                Some(r#"[{"type":"spotify-playback","command":"next"}]"#),
            ),
            false,
            &mut RecSink::default(),
        );
        assert!(input.effects().is_empty());
        let urls: Vec<String> = fake.0.requests().into_iter().map(|r| r.url).collect();
        assert!(urls[0].ends_with("/me/player") && urls[1].ends_with("/me/player/pause"));
        assert!(urls[2].ends_with("/me/player/volume?volume_percent=55"));
        assert!(urls.last().unwrap().ends_with("/me/player/next"));

        let u = test_backend();
        let (iu, _) = wire(&u);
        u.exec(
            btn("spotify-playback", Some("next")),
            false,
            &mut RecSink::default(),
        );
        assert_eq!(
            u.take_last_spotify_error().as_deref(),
            Some("Log in to Spotify in Pulpit settings")
        );
        assert_eq!(u.take_last_spotify_error(), None);
        for (k, c) in [
            ("obs-scene", Some(r#"{"scene":"Game"}"#)),
            ("obs-studio-mode", None),
            ("obs-transition", None),
        ] {
            u.exec(btn(k, c), false, &mut RecSink::default());
        }
        u.slider(btn("obs-audio-slider", Some(r#"{"device":"Mic"}"#)), 0.4);
        for k in ["slobs-scene", "xsplit-scene", "twitch-slow"] {
            u.exec(
                btn(k, Some(r#"{"scene":"S"}"#)),
                false,
                &mut RecSink::default(),
            );
        }
        assert!(iu.effects().is_empty());
        let plain = |k| Command::from_row(k, None, None, "button");
        assert!(!u.exec_unavailable(&plain("slobs-scene")));
        assert!(u.exec_unavailable(&plain("twitch-emote-only")));
        assert!(!u.exec_unavailable(&plain("twitch-emote-only")));
        assert!(!u.exec_unavailable(&plain("key")) && !u.exec_unavailable(&plain("obs-scene")));

        let dir = tempfile::tempdir().unwrap();
        let pkg = dir.path().join("slobs-provider");
        std::fs::create_dir_all(&pkg).unwrap();
        let js = r#"module.exports = ({ setValue }) => ({ name: "s", inputs: [{ value: "slobs-scene" }], execute: (a) => setValue({ "slobs-taken": a }) });"#;
        std::fs::write(pkg.join("index.js"), js).unwrap();
        let (mgr, mut evs) = ExtManager::load(dir.path(), &Value::Null, &[]);
        let be = test_backend().with_extensions(mgr);
        wire(&be);
        be.exec(
            btn("slobs-scene", Some(r#"{"scene":"S"}"#)),
            false,
            &mut RecSink::default(),
        );
        assert!(
            matches!(evs.try_recv(), Ok(pulpit_ext::ExtEvent::SetValue(v)) if v["slobs-taken"] == "slobs-scene")
        );
    }

    #[test]
    fn db_crud_and_boardjson_import_export() {
        let b = test_backend();
        let b1 = b.create_board("New Board", "#2c3e50", 4, 3).unwrap();
        let t1 = b.create_button(b1, "url", "button", 2, 1).unwrap();
        let mut row = b.get_button(t1).unwrap();
        assert_eq!(
            (row.board_id, row.kind.as_str(), row.x, row.y, row.w, row.h),
            (b1, "url", Some(2), Some(1), 1, 1)
        );
        assert_eq!(b.get_button_meta(t1).unwrap().id, t1);
        (row.title, row.color) = (Some("Edited".into()), Some("#c0392b".into()));
        b.update_button(&row).unwrap();
        assert_eq!(b.get_button(t1).unwrap().title.as_deref(), Some("Edited"));
        b.move_button(t1, 0, 2, 2, 2).unwrap();
        let m = b.get_button(t1).unwrap();
        assert_eq!((m.x, m.y, m.w, m.h), (Some(0), Some(2), 2, 2));
        b.clear_board(b1).unwrap();
        assert!(b.get_buttons_by_board(b1).is_empty());

        let b2 = b.create_board("Keeper", "#2c3e50", 4, 3).unwrap();
        let k1 = b.create_button(b2, "key", "button", 0, 0).unwrap();
        let k2 = b.create_button(b1, "key", "button", 0, 0).unwrap();
        assert_eq!(b.all_button_ids().len(), 2);
        b.move_button_to_board(k2, b2, 1, 2, 1, 1).unwrap();
        assert_eq!(b.get_button(k2).unwrap().board_id, b2);
        assert_eq!(b.all_buttons_by_board()[&b2].len(), 2);
        b.delete_button(k1).unwrap();
        assert_eq!(b.all_button_ids(), vec![k2]);
        b.delete_board(b1).unwrap();
        assert!(b.get_board(9_999).is_none() && b.get_boards().len() == 1);

        let imp = test_backend();
        let mut e = sample_board();
        (e["id"], e["converted"], e["macros"][0]["id"]) = (json!(555), json!(0), json!(777));
        let ids = imp.import_boards(&[e]).unwrap();
        assert_ne!(ids[0], 555);
        assert_eq!(imp.get_board(ids[0]).unwrap().converted, 1);
        let btns = imp.get_buttons_by_board(ids[0]);
        assert_eq!(
            (btns.len(), btns[0].kind.as_str(), btns[0].board_id),
            (1, "url", ids[0])
        );
        assert_ne!(btns[0].id, 777);

        let exp = imp.export_boards(&[ids[0], 9_999]).unwrap();
        assert!(
            exp.len() == 1 && exp[0].get("id").is_none() && exp[0]["macros"][0].get("id").is_none()
        );
        assert_ne!(imp.import_boards(&exp).unwrap()[0], ids[0]);
        assert!(imp.export_boards(&[]).unwrap().is_empty());

        let mut no_m = sample_board();
        no_m.as_object_mut().unwrap().remove("macros");
        let mut odd_m = sample_board();
        odd_m["macros"] = json!({"not": "list"});
        let eids = imp.import_boards(&[no_m, odd_m]).unwrap();
        assert!(
            imp.get_buttons_by_board(eids[0]).is_empty()
                && imp.get_buttons_by_board(eids[1]).is_empty()
        );

        let a = test_backend();
        assert!(matches!(
            a.import_boards(&[sample_board(), json!({"name": 42})]),
            Err(DbError::Corrupt(_))
        ));
        assert!(a.get_boards().is_empty());
        let mut bad_d = sample_board();
        bad_d["width"] = json!(0);
        assert!(matches!(
            a.import_boards(&[bad_d]),
            Err(DbError::Corrupt(_))
        ));
        assert!(a
            .import_boards(&vec![sample_board(); 101])
            .unwrap_err()
            .to_string()
            .contains("too many boards"));
        assert!(a.get_boards().is_empty());
        assert_eq!(
            a.import_boards(&vec![sample_board(); 100]).unwrap().len(),
            100
        );
        let mut max_b = sample_board();
        (max_b["width"], max_b["height"]) = (json!(MAX_BOARD_DIM), json!(MAX_BOARD_DIM));
        assert!(a.import_boards(&[max_b.clone()]).is_ok());
        max_b["height"] = json!(MAX_BOARD_DIM + 1);
        assert!(a.import_boards(&[max_b]).is_err());
    }

    #[test]
    fn board_names_and_dims_through_the_backend_trait() {
        let b = test_backend();
        let b1 = b.create_board("First", "#2c3e50", 6, 2).unwrap();
        let b2 = b.create_board("Second", "#2c3e50", 4, 3).unwrap();
        let mut row = b.get_board(b1).unwrap();
        row.image = format!("data:image/png;base64,{}", "A".repeat(1 << 20));
        b.update_board(&row).unwrap();
        let names = HashMap::from([(b1, "First".to_string()), (b2, "Second".to_string())]);
        let backend = &b as &dyn Backend;
        assert_eq!(backend.get_board_names(), names);
        assert_eq!(
            (backend.get_board_dims(b1), backend.get_board_dims(b2)),
            (Some((6, 2)), Some((4, 3)))
        );
        assert_eq!(backend.get_board_dims(404), None);
    }

    #[test]
    fn speaker_media_runcommand_url_and_misc() {
        let b = test_backend();
        let (input, sp) = wire(&b);
        let mut sink = RecSink::default();
        let dev = btn("speaker-device", Some(r#"{"speaker":"{dev-2}"}"#));
        b.exec(dev.clone(), true, &mut sink);
        assert!(sp.calls().is_empty());
        b.exec(dev, false, &mut sink);
        assert_eq!(sp.calls(), vec!["device:{dev-2}"]);
        assert_eq!(
            sink.third_party,
            vec![("speaker-device".into(), "{dev-2}".into())]
        );
        assert_eq!(
            sink.app_values,
            vec![("speaker-device".into(), "{dev-2}".into())]
        );
        for c in [Some("{}"), None, Some(r#"{"speaker":"broken"}"#)] {
            b.exec(btn("speaker-device", c), false, &mut RecSink::default());
        }
        b.slider(btn("speaker-volume", None), 0.25);
        b.slider(btn("speaker-volume", None), 1.0);
        assert_eq!(
            sp.calls(),
            vec!["device:{dev-2}", "volume:25", "volume:100"]
        );
        assert_eq!(b.speaker_status(), (Some(42.0), Some(true)));
        assert_eq!(
            b.speaker_snapshot(true),
            (Some(42.0), Some(true), Some("{dev-1}".into()))
        );
        assert_eq!(b.speaker_snapshot(false), (Some(42.0), Some(true), None));
        assert_eq!(b.speaker_device_id().as_deref(), Some("{dev-1}"));
        assert_eq!(
            b.speaker_devices(),
            vec![("{dev-1}".into(), "Speakers".into())]
        );
        assert_eq!(
            (&b as &dyn Backend).speaker_status(),
            (Some(42.0), Some(true))
        );

        for kind in [
            "si-cpu",
            "si-ram",
            "ai-plan-limits",
            "ai-agent-status",
            "play",
            "toggle-microphone",
            "url-to-call",
            "run-command",
        ] {
            b.exec(btn(kind, Some("")), false, &mut RecSink::default());
            b.slider(btn(kind, Some("")), 0.5);
        }
        b.slider(btn("wheels-volume", None), 0.3);
        b.slider(btn("no-such-slider", None), 0.3);
        assert!(b.discord_client.lock().unwrap().is_none());
        let mut bsink = RecSink::default();
        b.exec(btn("board", Some(r#"{"id":7}"#)), false, &mut bsink);
        assert!(bsink.boards == vec![7] && input.effects().is_empty());

        assert_eq!(
            SqlBackend::command_args(&Command::from_row("vm", Some(r#"{"s":1}"#), None, "button")),
            json!({"s": 1})
        );
        assert_eq!(
            SqlBackend::command_args(&Command::from_row("vm", Some("bad"), None, "button")),
            Value::Null
        );
        assert!(!refresh_failure_needs_popup(
            &pulpit_discord::DiscordError::Network("net")
        ));
        assert!(refresh_failure_needs_popup(
            &pulpit_discord::DiscordError::AuthRejected
        ));
        assert!(refresh_failure_needs_popup(
            &pulpit_discord::DiscordError::Call("err")
        ));

        for (k, c, o, want) in [
            ("media-now-playing", None, None, Some(("play-pause", None))),
            ("media-control", Some("next"), None, Some(("next", None))),
            ("media-control", Some(""), None, Some(("play-pause", None))),
            (
                "media-control",
                Some("\"stop\""),
                None,
                Some(("stop", None)),
            ),
            ("media-seek", None, Some("windows:5h"), Some(("seek", None))),
            (
                "media-control",
                Some("play-pause"),
                Some(r#"{"app":"Spotify"}"#),
                Some(("play-pause", Some("Spotify"))),
            ),
            (
                "media-now-playing",
                None,
                Some(r#"{"app":"  "}"#),
                Some(("play-pause", None)),
            ),
            ("vol", Some("play"), None, None),
        ] {
            let want = want.map(|(a, t)| (a.to_string(), t.map(str::to_string)));
            assert_eq!(media_request(k, c, o), want);
        }

        use std::io::{BufRead, BufReader, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let srv = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut line = String::new();
            BufReader::new(s.try_clone().unwrap())
                .read_line(&mut line)
                .unwrap();
            s.write_all(b"HTTP/1.1 500 Oops\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .unwrap();
            line
        });
        let ucmd = format!(r#"{{"urlToCall":"http://{addr}/hook?x=1"}}"#);
        b.exec(
            btn("url-to-call", Some(&ucmd)),
            false,
            &mut RecSink::default(),
        );
        assert_eq!(srv.join().unwrap().trim_end(), "GET /hook?x=1 HTTP/1.1");

        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out.txt");
        let cmd_str = if cfg!(windows) {
            format!("echo pulpit-runcmd > {}", out.display())
        } else {
            format!("printf pulpit-runcmd > '{}'", out.display())
        };
        let rc = json!({ "commandAction": cmd_str }).to_string();
        b.exec(
            btn("run-command", Some(&rc)),
            false,
            &mut RecSink::default(),
        );
        let dl = Instant::now() + Duration::from_secs(10);
        let mut seen = String::new();
        while Instant::now() < dl && seen.trim() != "pulpit-runcmd" {
            seen = std::fs::read_to_string(&out).unwrap_or_default();
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(seen.trim(), "pulpit-runcmd");

        let slow = if cfg!(windows) {
            "ping -n 6 127.0.0.1"
        } else {
            "sleep 5"
        };
        let t0 = Instant::now();
        b.exec(
            btn(
                "run-command",
                Some(&json!({ "commandAction": slow }).to_string()),
            ),
            false,
            &mut RecSink::default(),
        );
        assert!(t0.elapsed() < Duration::from_secs(2));

        let marker = dir.path().join("js-ran.txt");
        let pkg = dir.path().join("runcmd-ext");
        std::fs::create_dir_all(&pkg).unwrap();
        let js = format!("const fs = require('fs'); module.exports = {{ name:'r', inputs:[{{value:'run-command'}}], execute: () => fs.writeFileSync({:?}, 'js') }};", marker.to_string_lossy());
        std::fs::write(pkg.join("index.js"), js).unwrap();
        let (mgr, _) = ExtManager::load(dir.path(), &Value::Null, &[]);
        let b2 = test_backend().with_extensions(mgr);
        let out2 = dir.path().join("native.txt");
        let native_cmd = if cfg!(windows) {
            format!("echo native > {}", out2.display())
        } else {
            format!("printf native > '{}'", out2.display())
        };
        b2.exec(
            btn(
                "run-command",
                Some(&json!({ "commandAction": native_cmd }).to_string()),
            ),
            false,
            &mut RecSink::default(),
        );
        assert!(marker.exists());
    }

    #[test]
    fn button_meta_cache_hit_and_invalidation() {
        let b = test_backend();
        let b1 = b.create_board("B1", "#2c3e50", 4, 3).unwrap();
        let b2 = b.create_board("B2", "#2c3e50", 4, 3).unwrap();
        let t1 = b.create_button(b1, "url", "button", 0, 0).unwrap();

        // Populate cache and confirm subsequent read hits cache (not SQLite).
        assert_eq!(b.get_button_meta(t1).unwrap().kind, "url");
        b.db.lock()
            .unwrap()
            .update_button(&ButtonRow {
                id: t1,
                board_id: b1,
                kind: "direct-db".into(),
                mode: "button".into(),
                x: Some(0),
                y: Some(0),
                w: 1,
                h: 1,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(b.get_button_meta(t1).unwrap().kind, "url");

        // update_button invalidates cache.
        let mut row = b.get_button(t1).unwrap();
        row.kind = "key".into();
        b.update_button(&row).unwrap();
        assert_eq!(b.get_button_meta(t1).unwrap().kind, "key");

        // move_button invalidates cache.
        b.move_button(t1, 2, 1, 2, 1).unwrap();
        let m = b.get_button_meta(t1).unwrap();
        assert_eq!((m.x, m.y, m.w, m.h), (Some(2), Some(1), 2, 1));

        // update_board (clamps tiles) invalidates cache.
        let mut brd = b.get_board(b1).unwrap();
        (brd.width, brd.height) = (2, 2);
        b.update_board(&brd).unwrap();
        let m = b.get_button_meta(t1).unwrap();
        assert_eq!((m.x, m.y, m.w, m.h), (Some(0), Some(1), 2, 1));

        // move_button_to_board invalidates cache.
        b.move_button_to_board(t1, b2, 1, 1, 1, 1).unwrap();
        assert_eq!(b.get_button_meta(t1).unwrap().board_id, b2);

        // delete_button invalidates cache and does not negative-cache None.
        b.delete_button(t1).unwrap();
        assert!(b.get_button_meta(t1).is_none());
        assert!(!b.button_meta_cache.read().unwrap().contains_key(&t1));

        // create_button clears cache.
        let t2 = b.create_button(b2, "url", "button", 0, 0).unwrap();
        assert!(b.button_meta_cache.read().unwrap().is_empty());
        assert_eq!(b.get_button_meta(t2).unwrap().kind, "url");

        // clear_board invalidates cache.
        b.clear_board(b2).unwrap();
        assert!(b.get_button_meta(t2).is_none());

        // delete_board invalidates cache.
        let t3 = b.create_button(b2, "key", "button", 0, 0).unwrap();
        assert_eq!(b.get_button_meta(t3).unwrap().kind, "key");
        b.delete_board(b2).unwrap();
        assert!(b.get_button_meta(t3).is_none());

        // import_boards clears cache.
        let t4 = b.create_button(b1, "url", "button", 0, 0).unwrap();
        assert_eq!(b.get_button_meta(t4).unwrap().kind, "url");
        b.import_boards(&[sample_board()]).unwrap();
        assert!(b.button_meta_cache.read().unwrap().is_empty());

        // Read-only connections (headless server) skip the cache so external edits are seen immediately.
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("ro.db");
        let rw = SqlBackend::new(Db::open_read_write(Some(&db_path)).unwrap());
        let bid = rw.create_board("RO", "#2c3e50", 4, 3).unwrap();
        let tid = rw.create_button(bid, "url", "button", 0, 0).unwrap();
        let ro = SqlBackend::new(Db::open_read_only(Some(&db_path)).unwrap());
        assert_eq!(ro.get_button_meta(tid).unwrap().kind, "url");
        let mut edited = rw.get_button(tid).unwrap();
        edited.kind = "key".into();
        rw.update_button(&edited).unwrap();
        assert_eq!(ro.get_button_meta(tid).unwrap().kind, "key");
    }

    #[test]
    fn maybe_reload_hot_settings_throttles_checks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            r#"{"discord-deckboard":{"discordClientId":{"value":"old"}}}"#,
        )
        .unwrap();
        let b = test_backend().with_discord(
            Some(DiscordConfig {
                client_id: "old".into(),
                ..Default::default()
            }),
            path.clone(),
            None,
        );
        // First check sets last_check.
        b.maybe_reload_hot_settings();
        assert_eq!(b.get_discord_config().unwrap().client_id, "old");

        // Update file with a guaranteed newer mtime; within 2s window it stays throttled.
        std::fs::write(
            &path,
            r#"{"discord-deckboard":{"discordClientId":{"value":"new"},"discordClientSecret":{"value":"sec"}}}"#,
        )
        .unwrap();
        let f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_modified(SystemTime::now() + Duration::from_secs(5))
            .unwrap();
        drop(f);
        b.maybe_reload_hot_settings();
        assert_eq!(b.get_discord_config().unwrap().client_id, "old");

        // Once the throttle window elapses, it reloads.
        *b.hot_settings_last_check.lock().unwrap() =
            Some(Instant::now() - HOT_SETTINGS_CHECK_INTERVAL - Duration::from_millis(10));
        b.maybe_reload_hot_settings();
        assert_eq!(b.get_discord_config().unwrap().client_id, "new");
    }
}
