//! Axum routes for protocol v2: `/v2/ws`, `/v2/pair`, `/v2/pair-request`, `/assets/:hash`.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use pulpit_db::MAX_BOARD_DIM;
use pulpit_legacy::Backend;
use pulpit_proto::{Board, BoardsSync, Frame, MAX_FRAME_BYTES, TYPE_BOARDS_SYNC};
use serde_json::json;

use crate::assets::{AssetBody, AssetStore};
use crate::devices::{
    DeviceEntry, DeviceStore, PairDecision, PairRequests, Pairing, PAIR_CODE_TTL,
};
use crate::hub::V2Hub;
use crate::state::StateEngine;
use crate::{session, Generation};

pub struct V2Config {
    pub desktop_version: String,
    pub min_client: String,
    pub patch_interval: Duration,
    pub ping_interval: Duration,
    pub hello_timeout: Duration,
    pub hold_cap: Duration,
}

impl Default for V2Config {
    fn default() -> Self {
        Self {
            desktop_version: env!("CARGO_PKG_VERSION").into(),
            min_client: "0.0.0".into(),
            patch_interval: Duration::from_millis(100),
            ping_interval: Duration::from_secs(60),
            hello_timeout: Duration::from_secs(5),
            hold_cap: Duration::from_secs(120),
        }
    }
}

pub struct V2State {
    pub hub: Arc<V2Hub>,
    pub backend: Arc<dyn Backend>,
    pub devices: Arc<DeviceStore>,
    pub pairing: Arc<Pairing>,
    pub assets: Arc<AssetStore>,
    pub engine: Arc<StateEngine>,
    pub generation: Generation,
    pub boards_cache: Mutex<Option<(u64, Arc<Frame>)>>,
    pub pair_requests: PairRequests,
    pub config: V2Config,
}

pub enum Auth {
    Device(DeviceEntry),
    Pair(String),
}

pub fn router(state: Arc<V2State>) -> Router {
    Router::new()
        .route("/v2/ws", get(ws_connect))
        .route("/v2/pair", post(pair_create))
        .route("/v2/pair-request", post(pair_request_create))
        .route(
            "/v2/pair-request/:id",
            get(pair_request_status).delete(pair_request_cancel),
        )
        .route("/assets/:hash", get(asset_get))
        .with_state(state)
}

#[derive(Default, serde::Deserialize)]
struct WsQuery {
    token: Option<String>,
    pair: Option<String>,
}

fn forbidden_origin(headers: &HeaderMap) -> Option<Response> {
    (!pulpit_legacy::origin_host_allowed(headers))
        .then(|| (StatusCode::FORBIDDEN, "browser requests are not allowed").into_response())
}

async fn ws_connect(
    State(state): State<Arc<V2State>>,
    Query(q): Query<WsQuery>,
    headers: HeaderMap,
    ws: Option<WebSocketUpgrade>,
) -> Response {
    if let Some(r) = forbidden_origin(&headers) {
        return r;
    }
    let auth = if let Some(token) = q.token {
        match state.devices.verify(&token) {
            Some(d) => Auth::Device(d),
            None => return (StatusCode::UNAUTHORIZED, "unknown device token").into_response(),
        }
    } else if let Some(code) = q.pair {
        Auth::Pair(code)
    } else {
        return (StatusCode::UNAUTHORIZED, "missing token").into_response();
    };
    let Some(ws) = ws else {
        return (StatusCode::BAD_REQUEST, "websocket required").into_response();
    };
    ws.max_message_size(MAX_FRAME_BYTES + 64 * 1024)
        .on_upgrade(move |socket| session::run(state, socket, auth))
}

async fn pair_create(
    State(state): State<Arc<V2State>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if !addr.ip().is_loopback() {
        return (StatusCode::FORBIDDEN, "pairing codes are local-only").into_response();
    }
    if let Some(r) = forbidden_origin(&headers) {
        return r;
    }
    let code = state.pairing.new_code();
    tracing::info!("{}", pair_minted_message());
    Json(json!({ "code": code, "expires_in": PAIR_CODE_TTL.as_secs() })).into_response()
}

pub fn pair_minted_message() -> &'static str {
    "pairing code minted - expires in 5 minutes (code suppressed in logs)"
}

#[derive(serde::Deserialize)]
struct PairRequestBody {
    name: String,
}

async fn pair_request_create(
    State(state): State<Arc<V2State>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<PairRequestBody>,
) -> Response {
    if addr.ip().is_loopback() {
        return (StatusCode::FORBIDDEN, "use the desktop pairing UI").into_response();
    }
    if let Some(r) = forbidden_origin(&headers) {
        return r;
    }
    let name = session::sanitize_device_name(Some(&body.name)).unwrap_or_else(|| "Device".into());
    let id = hex_string_16();
    let code = state.pairing.new_code();
    let Some((request, replaced)) = state.pair_requests.begin(id.clone(), code.clone(), name)
    else {
        state.pairing.discard(&code);
        return (
            StatusCode::CONFLICT,
            Json(json!({"code": "request-in-flight"})),
        )
            .into_response();
    };
    if let Some(old) = replaced {
        state.pairing.discard(&old.code);
    }
    let (pairing, task_state, dec_req, pairing_code) = (
        state.pairing.clone(),
        state.clone(),
        request.clone(),
        code.clone(),
    );
    tokio::spawn(async move {
        let gate = pairing.request_gate();
        let decision = tokio::task::spawn_blocking(move || match gate {
            Some(g) => g(&dec_req.name, &dec_req.code),
            None => {
                tracing::warn!(name = %dec_req.name, "pair-request auto-accepted (no gate installed)");
                true
            }
        })
        .await
        .unwrap_or(false);
        if request.decision() != PairDecision::Pending
            || task_state.pair_requests.get(&request.id).is_none()
        {
            tracing::info!(name = %request.name, approved = decision, "pair-request resolved elsewhere - gate decision dropped");
            return;
        }
        request.set_decision(if decision {
            pairing.pre_approve(&pairing_code);
            PairDecision::Approved
        } else {
            PairDecision::Rejected
        });
        tracing::info!(name = %request.name, approved = decision, "pair-request decided");
    });
    tracing::info!("{}", pair_minted_message());
    (
        StatusCode::CREATED,
        Json(json!({ "request_id": id, "code": code, "expires_in_secs": PAIR_CODE_TTL.as_secs() })),
    )
        .into_response()
}

async fn pair_request_status(
    State(state): State<Arc<V2State>>,
    Path(id): Path<String>,
) -> Response {
    let Some(req) = state.pair_requests.get(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({"status": "unknown"}))).into_response();
    };
    if req.age() >= state.pair_requests.ttl() {
        state.pair_requests.reset(&id);
        return (StatusCode::OK, Json(json!({"status": "expired"}))).into_response();
    }
    match req.decision() {
        PairDecision::Pending => Json(json!({"status": "pending"})).into_response(),
        PairDecision::Approved => {
            state.pair_requests.reset(&id);
            Json(json!({"status": "approved"})).into_response()
        }
        PairDecision::Rejected => {
            state.pair_requests.reset(&id);
            Json(json!({"status": "rejected"})).into_response()
        }
        PairDecision::Cancelled => {
            (StatusCode::NOT_FOUND, Json(json!({"status": "unknown"}))).into_response()
        }
    }
}

async fn pair_request_cancel(
    State(state): State<Arc<V2State>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Some(r) = forbidden_origin(&headers) {
        return r;
    }
    let Some(req) = state.pair_requests.get(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({"status": "unknown"}))).into_response();
    };
    state.pairing.discard(&req.code);
    req.set_decision(PairDecision::Cancelled);
    tracing::info!(name = %req.name, "pair-request cancelled by the client");
    StatusCode::NO_CONTENT.into_response()
}

fn hex_string_16() -> String {
    use rand::Rng;
    let mut rng = rand::thread_rng();
    (0..16)
        .map(|_| format!("{:02x}", rng.gen::<u8>()))
        .collect()
}

async fn asset_get(
    State(state): State<Arc<V2State>>,
    Path(hash): Path<String>,
    Query(q): Query<WsQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = q.token.as_deref() else {
        return (StatusCode::UNAUTHORIZED, "missing token").into_response();
    };
    if state.devices.verify(token).is_none() {
        return (StatusCode::UNAUTHORIZED, "unknown device token").into_response();
    }
    if !crate::assets::is_valid_hash(&hash) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(ct) = state.assets.content_type(&hash) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    // Covers are memory-only and answered here; only board images touch the disk, on a
    // blocking thread (their first read after a start may hash the whole file).
    let assets = state.assets.clone();
    let body = match state.assets.read_cover(&hash, range.as_deref()) {
        Some(body) => Ok(body),
        None => {
            tokio::task::spawn_blocking(move || assets.read_for_serving(&hash, range.as_deref()))
                .await
                .unwrap_or_else(|_| Err(std::io::Error::from(std::io::ErrorKind::NotFound)))
        }
    };
    let Ok(body) = body else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut head = HeaderMap::new();
    head.insert(header::CONTENT_TYPE, ct.parse().unwrap());
    head.insert(
        header::CACHE_CONTROL,
        "immutable, max-age=31536000".parse().unwrap(),
    );
    head.insert(header::ACCEPT_RANGES, "bytes".parse().unwrap());
    match body {
        AssetBody::Full(bytes) => (head, bytes).into_response(),
        AssetBody::Window {
            start,
            end_incl,
            total,
            bytes,
        } => {
            head.insert(
                header::CONTENT_RANGE,
                format!("bytes {start}-{end_incl}/{total}").parse().unwrap(),
            );
            (StatusCode::PARTIAL_CONTENT, head, bytes).into_response()
        }
        AssetBody::Unsatisfiable(total) => (
            [(header::CONTENT_RANGE, format!("bytes */{total}"))],
            StatusCode::RANGE_NOT_SATISFIABLE,
        )
            .into_response(),
    }
}

impl V2State {
    pub fn generation(&self) -> u64 {
        self.generation.get()
    }

    pub fn publish_delta(&self, ops: Vec<pulpit_proto::BoardOp>) -> u64 {
        let generation = self.generation.bump();
        let frame = Frame::push_typed(
            pulpit_proto::TYPE_BOARDS_DELTA,
            &pulpit_proto::BoardsDelta { generation, ops },
        );
        self.hub.broadcast_frame(&frame);
        generation
    }

    /// Advances the board generation without broadcasting anything, for a
    /// write made while no session is attached. Nothing is mapped or
    /// serialized, yet the cached snapshot no longer matches the generation,
    /// so `boards_snapshot` rebuilds it for the next client instead of
    /// serving boards from before the write.
    pub fn invalidate_snapshot(&self) -> u64 {
        self.generation.bump()
    }

    pub fn tile_set_op(&self, board_id: i64, tile_id: i64) -> Option<pulpit_proto::BoardOp> {
        let row = self.backend.get_button(tile_id)?;
        // Only a title-less board-switch tile looks a board name up.
        let names = if crate::boards::needs_board_names(&row) {
            crate::boards::board_names(self.backend.as_ref())
        } else {
            HashMap::new()
        };
        let mut tile = crate::boards::build_tile(&row, &names, &self.assets, &self.engine);
        let (w, h) = self
            .backend
            .get_board_dims(board_id)
            .unwrap_or((MAX_BOARD_DIM, MAX_BOARD_DIM));
        crate::boards::clamp_tile_to_board(&mut tile, w, h);
        Some(pulpit_proto::BoardOp::TileSet {
            board: board_id,
            tile: Box::new(tile),
        })
    }

    pub fn board_set_op(&self, board_id: i64) -> Option<pulpit_proto::BoardOp> {
        let board = self.backend.get_board(board_id)?;
        let buttons = self.backend.get_buttons_by_board(board_id);
        let names = self.backend.get_board_names();
        Some(pulpit_proto::BoardOp::BoardSet {
            board: crate::boards::build_board(&board, &buttons, &names, &self.assets, &self.engine),
        })
    }

    pub async fn boards_snapshot(&self) -> (Arc<Frame>, u64) {
        if let Some((generation, frame)) = self
            .boards_cache
            .lock()
            .expect("boards cache poisoned")
            .clone()
        {
            if generation == self.generation.get() {
                return (frame, generation);
            }
        }
        let mut generation = self.generation.get();
        let mut boards = self.build_boards_blocking().await;
        for _ in 0..4 {
            let after = self.generation.get();
            if after == generation {
                break;
            }
            generation = after;
            boards = self.build_boards_blocking().await;
        }
        let frame = Arc::new(Frame::push_typed(
            TYPE_BOARDS_SYNC,
            &BoardsSync { generation, boards },
        ));
        *self.boards_cache.lock().expect("boards cache poisoned") =
            Some((generation, frame.clone()));
        (frame, generation)
    }

    async fn build_boards_blocking(&self) -> Vec<Board> {
        let (backend, assets, engine) = (
            self.backend.clone(),
            self.assets.clone(),
            self.engine.clone(),
        );
        tokio::task::spawn_blocking(move || {
            crate::boards::build_boards(backend.as_ref(), &assets, &engine)
        })
        .await
        .expect("boards build panicked")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulpit_db::{BoardRow, ButtonRow};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct Mock {
        boards: Mutex<Vec<BoardRow>>,
        buttons: Mutex<Vec<ButtonRow>>,
        /// `get_boards` calls - the read that carries every board image.
        reads: AtomicUsize,
        /// `get_board` calls: a full row, image included.
        board_reads: AtomicUsize,
        /// `get_board_dims` calls.
        dims_reads: AtomicUsize,
    }
    impl Backend for Mock {
        fn get_boards(&self) -> Vec<BoardRow> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            self.boards.lock().unwrap().clone()
        }
        fn get_board(&self, id: i64) -> Option<BoardRow> {
            self.board_reads.fetch_add(1, Ordering::Relaxed);
            self.boards
                .lock()
                .unwrap()
                .iter()
                .find(|b| b.id == id)
                .cloned()
        }
        fn get_board_dims(&self, id: i64) -> Option<(i64, i64)> {
            self.dims_reads.fetch_add(1, Ordering::Relaxed);
            self.boards
                .lock()
                .unwrap()
                .iter()
                .find(|b| b.id == id)
                .map(|b| (b.width, b.height))
        }
        fn get_buttons_by_board(&self, bid: i64) -> Vec<ButtonRow> {
            self.buttons
                .lock()
                .unwrap()
                .iter()
                .filter(|b| b.board_id == bid)
                .cloned()
                .collect()
        }
        fn get_button(&self, id: i64) -> Option<ButtonRow> {
            self.buttons
                .lock()
                .unwrap()
                .iter()
                .find(|b| b.id == id)
                .cloned()
        }
        fn exec(&self, _: ButtonRow, _: bool, _: &mut dyn pulpit_actions::EventSink) {}
        fn slider(&self, _: ButtonRow, _: f64) {}
    }

    fn mk_board(id: i64, width: i64, height: i64) -> BoardRow {
        BoardRow {
            id,
            name: format!("Board {id}"),
            background: "#112233".into(),
            layout: 6,
            kind: "buttons".into(),
            order: id,
            width,
            height,
            converted: 1,
            ..Default::default()
        }
    }
    fn mk_tile(id: i64, board_id: i64, x: i64, y: i64, w: i64, h: i64) -> ButtonRow {
        ButtonRow {
            id,
            board_id,
            kind: "url".into(),
            title: Some(format!("t{id}")),
            command: Some("https://example.com".into()),
            x: Some(x),
            y: Some(y),
            w,
            h,
            mode: "button".into(),
            ..Default::default()
        }
    }
    fn fixture(pr: PairRequests) -> (Arc<V2State>, Arc<Mock>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let backend = Arc::new(Mock::default());
        backend.boards.lock().unwrap().push(mk_board(1, 4, 3));
        backend
            .buttons
            .lock()
            .unwrap()
            .push(mk_tile(10, 1, 0, 0, 1, 1));
        let state = Arc::new(V2State {
            hub: Arc::new(V2Hub::new()),
            backend: backend.clone(),
            devices: Arc::new(DeviceStore::load(dir.path().join("devices.json")).unwrap()),
            pairing: Arc::new(Pairing::new()),
            assets: Arc::new(AssetStore::open(dir.path().join("assets")).unwrap()),
            engine: Arc::new(StateEngine::new(120)),
            generation: Generation::starting_at(1),
            boards_cache: Default::default(),
            pair_requests: pr,
            config: V2Config::default(),
        });
        (state, backend, dir)
    }
    fn addr(s: &str) -> ConnectInfo<SocketAddr> {
        ConnectInfo(s.parse().unwrap())
    }
    fn hdrs(h: &str, origin: Option<&str>) -> HeaderMap {
        let mut m = HeaderMap::new();
        m.insert(header::HOST, h.parse().unwrap());
        if let Some(o) = origin {
            m.insert(header::ORIGIN, o.parse().unwrap());
        }
        m
    }
    async fn bjson(r: Response) -> serde_json::Value {
        serde_json::from_slice(
            &axum::body::to_bytes(r.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap()
    }
    async fn fetch_asset(
        st: &Arc<V2State>,
        tok: &str,
        hash: &str,
        range: Option<&str>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut headers = HeaderMap::new();
        if let Some(r) = range {
            headers.insert(header::RANGE, r.parse().unwrap());
        }
        let r = asset_get(
            State(st.clone()),
            Path(hash.into()),
            Query(WsQuery {
                token: Some(tok.into()),
                pair: None,
            }),
            headers,
        )
        .await;
        let (status, head) = (r.status(), r.headers().clone());
        let bytes = axum::body::to_bytes(r.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, head, bytes.to_vec())
    }
    async fn poll(state: &Arc<V2State>, id: &str) -> (StatusCode, serde_json::Value) {
        let r = pair_request_status(State(state.clone()), Path(id.into())).await;
        (r.status(), bjson(r).await)
    }
    async fn wait_decided(state: &Arc<V2State>, id: &str) -> serde_json::Value {
        for _ in 0..400 {
            let (st, b) = poll(state, id).await;
            assert_eq!(st, StatusCode::OK);
            if b["status"] != "pending" {
                return b;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("pair request never decided");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pairing_endpoints_and_gate_flows() {
        let a = hex_string_16();
        assert!(
            a.len() == 32
                && a.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                && a != hex_string_16()
        );
        let msg = pair_minted_message();
        assert!(
            msg.contains("suppressed") && msg.chars().filter(char::is_ascii_digit).count() == 1
        );

        let (st, _, _d) = fixture(Default::default());
        let (lan, lo) = (addr("192.168.1.20:50000"), addr("127.0.0.1:50000"));
        assert_eq!(
            pair_create(State(st.clone()), lan, hdrs("192.168.1.5:8611", None))
                .await
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            pair_request_create(
                State(st.clone()),
                lo,
                hdrs("127.0.0.1:8611", None),
                Json(PairRequestBody { name: "T".into() })
            )
            .await
            .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            pair_request_create(
                State(st.clone()),
                lan,
                hdrs("192.168.1.5:8611", Some("http://evil")),
                Json(PairRequestBody { name: "T".into() })
            )
            .await
            .status(),
            StatusCode::FORBIDDEN
        );

        let seen = Arc::new(Mutex::new(Vec::new()));
        let sc = seen.clone();
        st.pairing.set_pair_request_gate(move |n, c| {
            sc.lock().unwrap().push((n.to_string(), c.to_string()));
            true
        });
        let r = pair_request_create(
            State(st.clone()),
            lan,
            hdrs("192.168.1.5:8611", None),
            Json(PairRequestBody {
                name: "Kitchen\ntablet".into(),
            }),
        )
        .await;
        assert_eq!(r.status(), StatusCode::CREATED);
        let b = bjson(r).await;
        let (id, code) = (
            b["request_id"].as_str().unwrap().to_string(),
            b["code"].as_str().unwrap().to_string(),
        );
        assert_eq!(b["expires_in_secs"], PAIR_CODE_TTL.as_secs());
        let dup = pair_request_create(
            State(st.clone()),
            lan,
            hdrs("192.168.1.5:8611", None),
            Json(PairRequestBody {
                name: "Other".into(),
            }),
        )
        .await;
        assert_eq!(
            (dup.status(), bjson(dup).await["code"].as_str()),
            (StatusCode::CONFLICT, Some("request-in-flight"))
        );
        assert_eq!(wait_decided(&st, &id).await["status"], "approved");
        assert!(!seen.lock().unwrap()[0].0.contains('\n') && seen.lock().unwrap()[0].1 == code);
        assert!(st.pairing.take_pre_approved(&code));
        assert_eq!(poll(&st, &id).await.0, StatusCode::NOT_FOUND);

        st.pairing.set_pair_request_gate(|_, _| false);
        let r2 = pair_request_create(
            State(st.clone()),
            lan,
            hdrs("192.168.1.5:8611", None),
            Json(PairRequestBody { name: "Tab".into() }),
        )
        .await;
        let b2 = bjson(r2).await;
        assert_eq!(
            wait_decided(&st, b2["request_id"].as_str().unwrap()).await["status"],
            "rejected"
        );
        assert!(!st.pairing.take_pre_approved(b2["code"].as_str().unwrap()));
        assert_eq!(
            pair_request_create(
                State(st.clone()),
                lan,
                hdrs("192.168.1.5:8611", None),
                Json(PairRequestBody { name: "Tab".into() })
            )
            .await
            .status(),
            StatusCode::CREATED
        );

        let (st_exp, _, _d2) = fixture(PairRequests::with_ttl(Duration::ZERO));
        assert_eq!(poll(&st_exp, "nope").await.0, StatusCode::NOT_FOUND);
        st_exp
            .pair_requests
            .begin("abc".into(), "123456".into(), "Tab".into())
            .unwrap();
        assert_eq!(poll(&st_exp, "abc").await.1["status"], "expired");
        assert!(st_exp.pair_requests.get("abc").is_none());

        let (st_p, _, _d3) = fixture(Default::default());
        st_p.pair_requests
            .begin("abc".into(), "123456".into(), "Tab".into())
            .unwrap();
        assert_eq!(poll(&st_p, "abc").await.1["status"], "pending");
        assert!(st_p.pair_requests.get("abc").is_some());
    }

    #[tokio::test]
    async fn assets_deltas_and_snapshot_cache() {
        let (st, backend, _d) = fixture(Default::default());
        let hash = st.assets.import_bytes(b"png-bytes", "png").unwrap();
        let q = |t: Option<&str>| {
            Query(WsQuery {
                token: t.map(str::to_string),
                pair: None,
            })
        };
        assert_eq!(
            asset_get(
                State(st.clone()),
                Path(hash.clone()),
                q(None),
                HeaderMap::new()
            )
            .await
            .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            asset_get(
                State(st.clone()),
                Path(hash.clone()),
                q(Some("bogus")),
                HeaderMap::new()
            )
            .await
            .status(),
            StatusCode::UNAUTHORIZED
        );
        let (_, tok) = st.devices.create("Tab");
        for bad in ["../devices.json".into(), "abc".into(), "f".repeat(64)] {
            assert_eq!(
                asset_get(
                    State(st.clone()),
                    Path(bad),
                    q(Some(&tok)),
                    HeaderMap::new()
                )
                .await
                .status(),
                StatusCode::NOT_FOUND
            );
        }

        // A board image and a memory-only cover are both served whole, by range and with a 416.
        let cover = st.assets.import_cover_bytes(b"cover-bytes", "jpg").unwrap();
        for (hash, ct, body) in [
            (hash.as_str(), "image/png", b"png-bytes".as_slice()),
            (cover.as_str(), "image/jpeg", b"cover-bytes".as_slice()),
        ] {
            let (s, h, b) = fetch_asset(&st, &tok, hash, None).await;
            assert_eq!(
                (s, h[header::CONTENT_TYPE].to_str().unwrap(), b.as_slice()),
                (StatusCode::OK, ct, body)
            );
            let (s, h, b) = fetch_asset(&st, &tok, hash, Some("bytes=2-4")).await;
            assert_eq!(
                (s, b.as_slice(), h[header::CONTENT_RANGE].to_str().unwrap()),
                (
                    StatusCode::PARTIAL_CONTENT,
                    &body[2..=4],
                    format!("bytes 2-4/{}", body.len()).as_str()
                )
            );
            let (s, h, _) = fetch_asset(&st, &tok, hash, Some("bytes=99-")).await;
            assert_eq!(
                (s, h[header::CONTENT_RANGE].to_str().unwrap()),
                (
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    format!("bytes */{}", body.len()).as_str()
                )
            );
        }

        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let _pending = st.hub.create(tx);
        st.publish_delta(Vec::new());
        assert!(rx.try_recv().is_err());

        let pl = |x, y, w, h| pulpit_proto::Placement { x, y, w, h };
        let tile_op = |op| match op {
            pulpit_proto::BoardOp::TileSet { board, tile } => (board, *tile),
            o => panic!("{o:?}"),
        };
        let (bid, t) = tile_op(st.tile_set_op(1, 10).unwrap());
        assert_eq!((bid, t.id, t.placement), (1, 10, pl(0, 0, 1, 1)));
        assert!(st.tile_set_op(1, 999).is_none());
        backend
            .buttons
            .lock()
            .unwrap()
            .push(mk_tile(11, 1, 9, 9, 3, 2));
        assert_eq!(
            tile_op(st.tile_set_op(1, 11).unwrap()).1.placement,
            pl(1, 1, 3, 2)
        );
        backend
            .buttons
            .lock()
            .unwrap()
            .push(mk_tile(12, 77, 100, 100, 50, 1));
        let max = MAX_BOARD_DIM as u32;
        assert_eq!(
            tile_op(st.tile_set_op(77, 12).unwrap()).1.placement,
            pl(0, max - 1, max, 1)
        );
        assert!(
            matches!(st.board_set_op(1), Some(pulpit_proto::BoardOp::BoardSet { board }) if board.id == 1 && board.tiles.len() == 2)
        );
        assert!(st.board_set_op(404).is_none());

        let (first, g1) = st.boards_snapshot().await;
        let reads = backend.reads.load(Ordering::Relaxed);
        let (second, _) = st.boards_snapshot().await;
        assert!(
            g1 == 2
                && Arc::ptr_eq(&first, &second)
                && backend.reads.load(Ordering::Relaxed) == reads
        );
        backend.boards.lock().unwrap().push(mk_board(2, 2, 2));
        st.publish_delta(Vec::new());
        let (third, g3) = st.boards_snapshot().await;
        assert!(g3 == 3 && !Arc::ptr_eq(&first, &third));
        let sync: BoardsSync = serde_json::from_value(third.payload.clone().unwrap()).unwrap();
        assert_eq!(
            sync.boards.iter().map(|b| b.id).collect::<Vec<_>>(),
            vec![1, 2]
        );

        // A write published while nobody is attached only moves the
        // generation: that alone retires the cached snapshot.
        backend.boards.lock().unwrap().push(mk_board(3, 2, 2));
        assert_eq!(st.invalidate_snapshot(), 4);
        let (fourth, g4) = st.boards_snapshot().await;
        assert!(g4 == 4 && !Arc::ptr_eq(&third, &fourth));
        let sync: BoardsSync = serde_json::from_value(fourth.payload.clone().unwrap()).unwrap();
        assert_eq!(sync.boards.len(), 3);
    }

    #[test]
    fn tile_set_op_reads_only_what_the_tile_needs() {
        let (st, backend, _d) = fixture(Default::default());
        // (`get_boards`, full-row `get_board`, `get_board_dims`) calls: the
        // reads that touch `Boards`, whose rows carry the board images.
        let counts = || {
            (
                backend.reads.load(Ordering::Relaxed),
                backend.board_reads.load(Ordering::Relaxed),
                backend.dims_reads.load(Ordering::Relaxed),
            )
        };
        let tile_of = |on_board: i64, op: pulpit_proto::BoardOp| match op {
            pulpit_proto::BoardOp::TileSet { board, tile } => {
                assert_eq!(board, on_board);
                *tile
            }
            o => panic!("{o:?}"),
        };
        let title =
            |tile: &pulpit_proto::Tile| tile.manifest.style.as_ref().and_then(|s| s.title.clone());
        let pl = |x, y, w, h| pulpit_proto::Placement { x, y, w, h };
        let max = MAX_BOARD_DIM as u32;

        // A titled tile: one button, the board's size, and no `Boards` list
        // read at all.
        assert_eq!(counts(), (0, 0, 0));
        let tile = tile_of(1, st.tile_set_op(1, 10).unwrap());
        assert_eq!((tile.id, tile.placement), (10, pl(0, 0, 1, 1)));
        assert_eq!(title(&tile).as_deref(), Some("t10"));
        assert_eq!(counts(), (0, 0, 1), "the size, not the board list");
        assert!(st.tile_set_op(1, 999).is_none());
        assert_eq!(counts(), (0, 0, 1), "an unknown tile reads no board");

        // A board-switch tile without a title takes its title from the board
        // list: exactly one list read, for the names.
        let mut switch = mk_tile(11, 1, 1, 0, 1, 1);
        switch.kind = "board".into();
        switch.title = None;
        switch.command = Some(r#"{"id":2}"#.into());
        backend.buttons.lock().unwrap().push(switch.clone());
        backend.boards.lock().unwrap().push(mk_board(2, 2, 2));
        let tile = tile_of(1, st.tile_set_op(1, 11).unwrap());
        assert_eq!(title(&tile).as_deref(), Some("Board 2"));
        assert_eq!(counts(), (1, 0, 2));

        // Titled switch tiles and title-less ordinary tiles read nothing extra.
        switch.id = 12;
        switch.title = Some("Home".into());
        backend.buttons.lock().unwrap().push(switch);
        let tile = tile_of(1, st.tile_set_op(1, 12).unwrap());
        assert_eq!(title(&tile).as_deref(), Some("Home"));
        let mut plain = mk_tile(13, 1, 0, 0, 1, 1);
        plain.title = None;
        backend.buttons.lock().unwrap().push(plain);
        let tile = tile_of(1, st.tile_set_op(1, 13).unwrap());
        assert_eq!(title(&tile), None);
        assert_eq!(counts(), (1, 0, 4));

        // An unknown board clamps against the maximum size, as before.
        backend
            .buttons
            .lock()
            .unwrap()
            .push(mk_tile(14, 77, 100, 100, 50, 1));
        let tile = tile_of(77, st.tile_set_op(77, 14).unwrap());
        assert_eq!(tile.placement, pl(0, max - 1, max, 1));
        // Not one op ever loaded a full board row.
        assert_eq!(counts(), (1, 0, 5));
    }
}
