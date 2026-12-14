//! OBS WebSocket v5 client: connection worker, action runner, and handles.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{atomic::AtomicU64, atomic::Ordering, Arc};
use std::time::Duration;

use futures_util::{stream::SplitSink, stream::SplitStream, SinkExt, StreamExt};
use pulpit_i18n::{tr, trf};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, Notify, RwLock};
use tokio_tungstenite::{
    connect_async, tungstenite::Message as WsMsg, MaybeTlsStream, WebSocketStream,
};
use tracing::{debug, info, warn};

use crate::auth::compute_auth_response;
use crate::config::ObsConfig;
use crate::protocol::*;
use crate::state::{jbool, ji64, jstr, ObsState, QueryCtx};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;
type WsSink = SplitSink<WsStream, WsMsg>;
type WsSrc = SplitStream<WsStream>;
type ReplyTx = oneshot::Sender<Result<Value, String>>;
type ClientCmd = (String, Option<Value>, ReplyTx);

const ACTIONS: &str = "obs-scene obs-source obs-device-audio obs-filter obs-studio-mode obs-record obs-stream obs-replay-save obs-audio-slider";
const INIT_Q: &str = "GetCurrentProgramScene GetSceneList GetInputList GetStudioModeEnabled GetRecordStatus GetStreamStatus";
const INPUT_Q: [(&str, &str); 3] = [
    ("GetInputMute", "inputName"),
    ("GetInputVolume", "inputName"),
    ("GetSourceFilterList", "sourceName"),
];
static REQ_COUNTER: AtomicU64 = AtomicU64::new(1);

macro_rules! pub_struct {
    ($( $(#[$a:meta])* struct $n:ident { $($f:ident : $t:ty),* } )*) => {
        $( $(#[$a])* pub struct $n { $( pub $f: $t, )* } )*
    };
}
pub_struct! {
    #[derive(Clone, Debug, Serialize, Deserialize)]
    struct ObsStatusInfo { enabled: bool, connected: bool, auth_failed: bool, version: Option<String>, host: String, port: u16, has_password: bool }
    #[derive(Clone, Debug, Default, Serialize, Deserialize)]
    struct ObsChoices { scenes: Vec<String>, sources: Vec<String>, inputs: Vec<String>, filters: Vec<String> }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ObsAction {
    SetScene(String),
    ToggleSceneItem {
        scene: Option<String>,
        source: String,
    },
    ToggleMute(String),
    ToggleFilter {
        source: Option<String>,
        filter: String,
    },
    ToggleStudioMode,
    ToggleRecord,
    ToggleStream,
    SaveReplay,
    SetVolume {
        input: String,
        mul: f64,
    },
}

pub fn is_obs_action(kind: &str) -> bool {
    ACTIONS.split(' ').any(|a| a == kind)
}

pub fn parse_action(k: &str, cmd: &str, sl: Option<f64>) -> Result<Option<ObsAction>, String> {
    if !is_obs_action(k) {
        return Ok(None);
    }
    let a: Value = serde_json::from_str(cmd).unwrap_or(Value::Null);
    let opt = |f| jstr(&a, f).filter(|s| !s.is_empty()).map(str::to_string);
    let req = |f| opt(f).ok_or_else(|| format!("{k}: argument `{f}` is missing or empty"));
    let dev = || {
        opt("device")
            .or_else(|| opt("source"))
            .ok_or_else(|| format!("{k}: argument `device` is missing or empty"))
    };
    use ObsAction::*;
    Ok(Some(match k {
        "obs-scene" => SetScene(req("scene")?),
        "obs-source" => ToggleSceneItem {
            scene: opt("scene"),
            source: req("source")?,
        },
        "obs-device-audio" => ToggleMute(dev()?),
        "obs-filter" => ToggleFilter {
            source: opt("source"),
            filter: req("filter")?,
        },
        "obs-studio-mode" => ToggleStudioMode,
        "obs-record" => ToggleRecord,
        "obs-stream" => ToggleStream,
        "obs-replay-save" => SaveReplay,
        "obs-audio-slider" => {
            let mul = sl
                .ok_or_else(|| format!("{k}: slider value missing"))?
                .clamp(0.0, 1.0);
            SetVolume { input: dev()?, mul }
        }
        _ => return Ok(None),
    }))
}

struct Shared {
    config: RwLock<ObsConfig>,
    state: RwLock<ObsState>,
    notify: Notify,
}

#[derive(Clone)]
pub struct Obs {
    shared: Arc<Shared>,
    config_path: Option<PathBuf>,
    cmd_tx: mpsc::UnboundedSender<ClientCmd>,
    action_tx: mpsc::UnboundedSender<ObsAction>,
}

fn uniq2<'a>(it: impl Iterator<Item = &'a (String, String)>) -> Vec<String> {
    let mut out = Vec::new();
    for (_, v) in it {
        if !out.contains(v) {
            out.push(v.clone());
        }
    }
    out
}

macro_rules! obs_unit {
    ($( $fn:ident ( $($a:ident : $t:ty),* ) => $rt:literal, $d:expr ; )*) => {
        $( pub async fn $fn(&self, $($a: $t),*) -> Result<(), String> { self.unit($rt, $d).await } )*
    };
}

impl Obs {
    pub fn new(
        config: ObsConfig,
        config_path: Option<PathBuf>,
        push_tx: mpsc::UnboundedSender<Value>,
    ) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (action_tx, action_rx) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            config: RwLock::new(config),
            state: RwLock::new(ObsState::default()),
            notify: Notify::new(),
        });
        let client = Self {
            shared: shared.clone(),
            config_path,
            cmd_tx,
            action_tx,
        };
        tokio::spawn(run_worker(shared, cmd_rx, push_tx));
        tokio::spawn(run_actions(client.clone(), action_rx));
        client
    }

    pub async fn config_async(&self) -> ObsConfig {
        self.shared.config.read().await.clone()
    }

    pub async fn apply_config(&self, cfg: ObsConfig) -> Result<(), String> {
        if let Some(p) = &self.config_path {
            cfg.save(p)?;
        }
        *self.shared.config.write().await = cfg;
        self.shared.notify.notify_one();
        Ok(())
    }

    pub async fn status(&self) -> ObsStatusInfo {
        let (c, s) = (
            self.shared.config.read().await,
            self.shared.state.read().await,
        );
        let has_password = c.password.as_deref().is_some_and(|p| !p.is_empty());
        ObsStatusInfo {
            enabled: c.enabled,
            connected: s.connected,
            auth_failed: s.auth_failed,
            version: s.obs_version.clone(),
            host: c.host.clone(),
            port: c.port,
            has_password,
        }
    }

    pub async fn choices(&self) -> ObsChoices {
        let st = self.shared.state.read().await;
        let mut inputs: Vec<String> = st
            .input_mutes
            .keys()
            .chain(st.input_volumes.keys())
            .cloned()
            .collect();
        inputs.sort();
        inputs.dedup();
        ObsChoices {
            scenes: st.scenes.clone(),
            sources: uniq2(st.scene_items.keys()),
            inputs,
            filters: uniq2(st.source_filters.keys()),
        }
    }

    pub fn exec(&self, kind: &str, command: &str, slider: Option<f64>) -> bool {
        match parse_action(kind, command, slider) {
            Ok(Some(a)) => {
                let _ = self.action_tx.send(a);
                true
            }
            Ok(None) => false,
            Err(e) => {
                warn!(kind, error = %e, "obs malformed command");
                true
            }
        }
    }

    async fn req(&self, rt: &str, data: Option<Value>) -> Result<Value, String> {
        if !self.shared.state.read().await.connected {
            return Err(tr("OBS is not connected", "OBS nie jest połączony").into());
        }
        let (reply, rx) = oneshot::channel();
        self.cmd_tx
            .send((rt.into(), data, reply))
            .map_err(|_| "OBS worker task is dead".to_string())?;
        let r = tokio::time::timeout(Duration::from_secs(5), rx).await;
        r.map_err(|_| "OBS request timed out".to_string())?
            .map_err(|_| "OBS request dropped".to_string())?
    }

    async fn unit(&self, t: &str, d: Option<Value>) -> Result<(), String> {
        self.req(t, d).await.map(|_| ())
    }

    async fn flip(&self, ops: (&str, &str, &str), mut d: Value) -> Result<(), String> {
        let (get, set, k) = ops;
        let en =
            jbool(&self.req(get, (!d.is_null()).then(|| d.clone())).await?, k).unwrap_or(false);
        if !d.is_object() {
            d = json!({});
        }
        d[k] = json!(!en);
        self.unit(set, Some(d)).await
    }

    obs_unit! {
        set_current_program_scene(scene: &str) => "SetCurrentProgramScene", Some(json!({"sceneName": scene}));
        toggle_input_mute(input: &str) => "ToggleInputMute", Some(json!({"inputName": input}));
        toggle_record() => "ToggleRecord", None;
        toggle_stream() => "ToggleStream", None;
        save_replay_buffer() => "SaveReplayBuffer", None;
        set_input_volume(input: &str, mul: f64) => "SetInputVolume", Some(json!({"inputName": input, "inputVolumeMul": mul.clamp(0.0, 1.0)}));
    }

    pub async fn toggle_scene_item(&self, scene: Option<&str>, source: &str) -> Result<(), String> {
        let sc = match scene.filter(|s| !s.is_empty()) {
            Some(s) => s.to_string(),
            None => {
                let st = self.shared.state.read().await;
                let e = tr("No active scene in OBS", "Brak aktywnej sceny w OBS");
                st.current_scene.clone().ok_or_else(|| e.to_string())?
            }
        };
        let q = json!({"sceneName": sc, "sourceName": source});
        let Some(id) = ji64(&self.req("GetSceneItemId", Some(q)).await?, "sceneItemId") else {
            return Err(trf!(
                "Source {source} not found on scene {sc}",
                "Nie znaleziono zrodla {source} na scenie {sc}"
            ));
        };
        let d = json!({"sceneName": sc, "sceneItemId": id});
        self.flip(
            (
                "GetSceneItemEnabled",
                "SetSceneItemEnabled",
                "sceneItemEnabled",
            ),
            d,
        )
        .await
    }

    pub async fn toggle_source_filter(
        &self,
        source: Option<&str>,
        filter: &str,
    ) -> Result<(), String> {
        let src = match source.filter(|s| !s.is_empty()) {
            Some(s) => s.to_string(),
            None => {
                let st = self.shared.state.read().await;
                let found = st
                    .source_filters
                    .keys()
                    .find(|(_, f)| f == filter)
                    .map(|(s, _)| s.clone());
                found.ok_or_else(|| {
                    trf!(
                        "Filter {filter} not found",
                        "Nie znaleziono filtra {filter}"
                    )
                })?
            }
        };
        let d = json!({"sourceName": src, "filterName": filter});
        self.flip(
            ("GetSourceFilter", "SetSourceFilterEnabled", "filterEnabled"),
            d,
        )
        .await
    }

    pub async fn toggle_studio_mode(&self) -> Result<(), String> {
        self.flip(
            (
                "GetStudioModeEnabled",
                "SetStudioModeEnabled",
                "studioModeEnabled",
            ),
            Value::Null,
        )
        .await
    }

    pub async fn test_connection(config: &ObsConfig) -> Result<String, String> {
        let t = tokio::time::timeout(Duration::from_secs(3), connect_async(&config.ws_url())).await;
        let (ws, _) = t
            .map_err(|_| tr("Connection to OBS timed out", "Timeout połączenia z OBS").to_string())?
            .map_err(|e| trf!("Connection error: {e}", "Błąd połączenia: {e}"))?;
        let (mut w, mut r) = ws.split();
        let ver = ws_handshake(&mut w, &mut r, config.password.as_deref(), 0).await?;
        Ok(format!("OBS v{ver}"))
    }
}

async fn send_ws(
    w: &mut WsSink,
    msg: &Message,
    en: &'static str,
    pl: &'static str,
) -> Result<(), String> {
    let txt = serde_json::to_string(msg).map_err(|e| e.to_string())?;
    w.send(WsMsg::Text(txt))
        .await
        .map_err(|e| format!("{}: {e}", tr(en, pl)))
}

async fn ws_handshake(
    w: &mut WsSink,
    r: &mut WsSrc,
    pw: Option<&str>,
    subs: u64,
) -> Result<String, String> {
    let Message::Hello(hello) = read_half(r, "Hello").await? else {
        return Err(tr("Expected Hello (op 0)", "Oczekiwano Hello (op 0)").into());
    };
    let auth = match &hello.authentication {
        None => None,
        Some(a) => {
            let Some(p) = pw.filter(|s| !s.is_empty()) else {
                let m = tr(
                    "OBS requires a password and none was provided",
                    "OBS wymaga hasła, a hasło nie zostało podane",
                );
                return Err(m.into());
            };
            Some(compute_auth_response(p, &a.salt, &a.challenge))
        }
    };
    let id = Message::Identify(Identify {
        rpc_version: RPC_VERSION,
        authentication: auth,
        event_subscriptions: Some(subs),
    });
    send_ws(w, &id, "Error sending Identify", "Błąd wysyłania Identify").await?;
    match read_half(r, "Identified").await? {
        Message::Identified(_) => Ok(hello.obs_web_socket_version),
        _ => Err(tr(
            "Authentication rejected by OBS",
            "Uwierzytelnienie odrzucone przez OBS",
        )
        .into()),
    }
}

async fn read_half(r: &mut WsSrc, what: &str) -> Result<Message, String> {
    let fmt = |en, pl| format!("{} {what}", tr(en, pl));
    let t = tokio::time::timeout(Duration::from_secs(3), r.next()).await;
    let msg = t
        .map_err(|_| fmt("Timed out waiting for", "Timeout oczekiwania na"))?
        .ok_or_else(|| fmt("Connection closed before", "Połączenie zamknięte przed"))?
        .map_err(|e| format!("{}: {e}", fmt("Read error for", "Błąd odczytu")))?;
    let WsMsg::Text(txt) = msg else {
        return Err(fmt("Invalid format for", "Nieprawidłowy format"));
    };
    serde_json::from_str(&txt)
        .map_err(|e| format!("{}: {e}", fmt("Invalid frame for", "Nieprawidłowa ramka")))
}

struct ConnCtx<'a> {
    state: &'a RwLock<ObsState>,
    push_tx: &'a mpsc::UnboundedSender<Value>,
    sink: WsSink,
    pending: HashMap<String, (Option<ReplyTx>, QueryCtx)>,
}

impl ConnCtx<'_> {
    async fn send(
        &mut self,
        rt: &str,
        d: Option<Value>,
        ctx: QueryCtx,
        rep: Option<ReplyTx>,
    ) -> Result<(), String> {
        let id = format!("q{}", REQ_COUNTER.fetch_add(1, Ordering::Relaxed));
        let req = Request {
            request_type: rt.into(),
            request_id: id.clone(),
            request_data: d,
        };
        send_ws(
            &mut self.sink,
            &Message::Request(req),
            "Send error",
            "Błąd wysyłania",
        )
        .await?;
        self.pending.insert(id, (rep, ctx));
        Ok(())
    }

    async fn refresh(&mut self, s: &str) {
        let _ = self
            .send(
                "GetSceneItemList",
                Some(json!({"sceneName": s})),
                QueryCtx::Scene(s.into()),
                None,
            )
            .await;
    }

    async fn handle_event(&mut self, ev: Event) {
        let (snap, refresh) = {
            let mut st = self.state.write().await;
            let ch = st.handle_event(&ev.event_type, &ev.event_data);
            let sc = jstr(&ev.event_data, "sceneName");
            let ref_sc = match (ev.event_type.as_str(), sc) {
                ("CurrentProgramSceneChanged", Some(s)) => Some(s.to_string()),
                ("SceneItemEnableStateChanged", Some(s)) => ji64(&ev.event_data, "sceneItemId")
                    .filter(|id| !st.knows_scene_item(s, &id.to_string()))
                    .map(|_| s.to_string()),
                _ => None,
            };
            (ch.then(|| st.to_snapshot()), ref_sc)
        };
        if let Some(s) = refresh {
            self.refresh(&s).await;
        }
        if let Some(v) = snap {
            let _ = self.push_tx.send(v);
        }
    }

    async fn handle_resp(&mut self, r: RequestResponse) {
        let entry = self.pending.remove(&r.request_id);
        let ctx = entry.as_ref().map_or(QueryCtx::None, |(_, c)| c.clone());
        if let Some(d) = &r.response_data {
            if r.request_type == "GetInputList" {
                let it = d
                    .get("inputs")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten();
                for n in it.filter_map(|i| jstr(i, "inputName")) {
                    let c = QueryCtx::Input(n.into());
                    for (rt, k) in INPUT_Q {
                        let _ = self.send(rt, Some(json!({k: n})), c.clone(), None).await;
                    }
                }
            } else if r.request_type == "GetCurrentProgramScene" {
                if let Some(s) = jstr(d, "currentProgramSceneName") {
                    self.refresh(s).await;
                }
            }
            let snap = {
                let mut st = self.state.write().await;
                st.handle_response(&r.request_type, &ctx, d)
                    .then(|| st.to_snapshot())
            };
            if let Some(v) = snap {
                let _ = self.push_tx.send(v);
            }
        }
        if let Some(reply) = entry.and_then(|(rep, _)| rep) {
            let err = || tr("OBS query error", "Błąd zapytania OBS").into();
            let res = if r.request_status.result {
                Ok(r.response_data.unwrap_or(Value::Null))
            } else {
                Err(r.request_status.comment.unwrap_or_else(err))
            };
            let _ = reply.send(res);
        }
    }
}

async fn run_worker(
    shared: Arc<Shared>,
    mut cmd_rx: mpsc::UnboundedReceiver<ClientCmd>,
    push_tx: mpsc::UnboundedSender<Value>,
) {
    let mut backoff = Duration::from_secs(1);
    loop {
        let (en, url, pw) = {
            let c = shared.config.read().await;
            (c.enabled, c.ws_url(), c.password.clone())
        };
        if !en {
            let _ = push_tx.send(shared.state.write().await.take_reset_snapshot());
            shared.notify.notified().await;
            backoff = Duration::from_secs(1);
            continue;
        }
        if let Ok((ws, _)) = connect_async(&url).await {
            backoff = Duration::from_secs(1);
            if let Err(e) = run_connection(&shared, &mut cmd_rx, &push_tx, ws, pw.as_deref()).await
            {
                debug!(error = %e, "OBS connection ended");
            }
        }
        let snap = {
            let mut st = shared.state.write().await;
            st.reset_connection();
            st.take_reset_snapshot()
        };
        let _ = push_tx.send(snap);
        tokio::select! {
            _ = shared.notify.notified() => backoff = Duration::from_secs(1),
            _ = tokio::time::sleep(backoff) => backoff = (backoff * 2).min(Duration::from_secs(16)),
        }
    }
}

async fn run_connection(
    shared: &Shared,
    cmd_rx: &mut mpsc::UnboundedReceiver<ClientCmd>,
    push_tx: &mpsc::UnboundedSender<Value>,
    ws: WsStream,
    pw: Option<&str>,
) -> Result<(), String> {
    let (mut sink, mut src) = ws.split();
    let ver = ws_handshake(&mut sink, &mut src, pw, ALL_SUBSCRIPTIONS).await?;
    info!(version = %ver, "OBS connected and identified");
    shared.state.write().await.set_connected(ver);
    let mut ctx = ConnCtx {
        state: &shared.state,
        push_tx,
        sink,
        pending: HashMap::new(),
    };
    for q in INIT_Q.split(' ') {
        ctx.send(q, None, QueryCtx::None, None).await?;
    }
    let mut ping = tokio::time::interval(Duration::from_secs(20));
    ping.tick().await;
    loop {
        tokio::select! {
            _ = shared.notify.notified() => return Err("reconnect requested".into()),
            _ = ping.tick() => ctx.sink.send(WsMsg::Ping(vec![])).await.map_err(|e| format!("ping: {e}"))?,
            cmd = cmd_rx.recv() => {
                let (rt, d, rep) = cmd.ok_or("command channel closed")?;
                ctx.send(&rt, d, QueryCtx::None, Some(rep)).await?;
            }
            msg = src.next() => match msg.ok_or("connection closed")?.map_err(|e| format!("read: {e}"))? {
                WsMsg::Text(t) => match serde_json::from_str::<Message>(&t) {
                    Ok(Message::Event(e)) => ctx.handle_event(e).await,
                    Ok(Message::RequestResponse(r)) => ctx.handle_resp(r).await,
                    _ => {}
                },
                WsMsg::Ping(d) => { let _ = ctx.sink.send(WsMsg::Pong(d)).await; }
                WsMsg::Close(_) => return Err("OBS closed connection".into()),
                _ => {}
            }
        }
    }
}

async fn run_actions(obs: Obs, mut rx: mpsc::UnboundedReceiver<ObsAction>) {
    use ObsAction::*;
    while let Some(a) = rx.recv().await {
        let res = match a {
            SetScene(s) => obs.set_current_program_scene(&s).await,
            ToggleSceneItem { scene, source } => {
                obs.toggle_scene_item(scene.as_deref(), &source).await
            }
            ToggleMute(i) => obs.toggle_input_mute(&i).await,
            ToggleFilter { source, filter } => {
                obs.toggle_source_filter(source.as_deref(), &filter).await
            }
            ToggleStudioMode => obs.toggle_studio_mode().await,
            ToggleRecord => obs.toggle_record().await,
            ToggleStream => obs.toggle_stream().await,
            SaveReplay => obs.save_replay_buffer().await,
            SetVolume { input, mul } => obs.set_input_volume(&input, mul).await,
        };
        if let Err(e) = res {
            warn!(error = %e, "obs action failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! check_ok {
        ($($k:literal, $c:literal, $s:expr => $w:expr;)*) => {
            $(assert!(is_obs_action($k) && parse_action($k, $c, $s).unwrap() == Some($w));)*
        };
    }

    #[test]
    fn parse_action_valid_malformed_and_foreign() {
        use ObsAction::*;
        check_ok! {
            "obs-scene", r#"{"scene":"Game"}"#, None => SetScene("Game".into());
            "obs-source", r#"{"source":"Cam"}"#, None => ToggleSceneItem { scene: None, source: "Cam".into() };
            "obs-device-audio", r#"{"device":"Mic"}"#, None => ToggleMute("Mic".into());
            "obs-device-audio", r#"{"source":"Old"}"#, None => ToggleMute("Old".into());
            "obs-filter", r#"{"filter":"Blur"}"#, None => ToggleFilter { source: None, filter: "Blur".into() };
            "obs-filter", r#"{"source":"Cam","filter":"Blur"}"#, None => ToggleFilter { source: Some("Cam".into()), filter: "Blur".into() };
            "obs-studio-mode", "", None => ToggleStudioMode;
            "obs-record", "", None => ToggleRecord;
            "obs-stream", "", None => ToggleStream;
            "obs-replay-save", "", None => SaveReplay;
            "obs-audio-slider", r#"{"device":"Mic"}"#, Some(0.42) => SetVolume { input: "Mic".into(), mul: 0.42 };
            "obs-audio-slider", r#"{"device":"Mic"}"#, Some(2.0) => SetVolume { input: "Mic".into(), mul: 1.0 };
        }
        for (k, c) in [
            ("obs-scene", "{}"),
            ("obs-scene", "bad"),
            ("obs-source", r#"{"scene":"S"}"#),
            ("obs-audio-slider", r#"{"device":"M"}"#),
        ] {
            assert!(parse_action(k, c, None).is_err());
        }
        for k in ["obs-transition", "slobs-scene", "key"] {
            assert!(
                !is_obs_action(k) && parse_action(k, r#"{"scene":"S"}"#, None).unwrap().is_none()
            );
        }
    }
}
