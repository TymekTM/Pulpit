//! End-to-end protocol tests: real axum server + real WebSocket clients against a mock backend.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use pulpit_actions::EventSink;
use pulpit_db::{BoardRow, ButtonRow};
use pulpit_legacy::Backend;
use pulpit_proto::*;
use pulpit_v2::{
    AssetStore, DeviceStore, Generation, PairRequests, Pairing, StateEngine, V2Config, V2Hub,
    V2State,
};

#[derive(Clone, Default)]
struct MockBackend {
    boards: Vec<BoardRow>,
    buttons: Vec<ButtonRow>,
    execs: Arc<Mutex<Vec<(i64, bool)>>>,
    sliders: Arc<Mutex<Vec<(i64, f64)>>>,
    exec_delay: Duration,
}

impl MockBackend {
    fn exec_count(&self) -> usize {
        self.execs.lock().unwrap().len()
    }
}

impl Backend for MockBackend {
    fn get_boards(&self) -> Vec<BoardRow> {
        self.boards.clone()
    }
    fn get_board(&self, id: i64) -> Option<BoardRow> {
        self.boards.iter().find(|b| b.id == id).cloned()
    }
    fn get_buttons_by_board(&self, id: i64) -> Vec<ButtonRow> {
        self.buttons
            .iter()
            .filter(|b| b.board_id == id)
            .cloned()
            .collect()
    }
    fn get_button(&self, id: i64) -> Option<ButtonRow> {
        self.buttons.iter().find(|b| b.id == id).cloned()
    }
    fn exec(&self, button: ButtonRow, is_tap_start: bool, sink: &mut dyn EventSink) {
        if !self.exec_delay.is_zero() {
            std::thread::sleep(self.exec_delay);
        }
        self.execs.lock().unwrap().push((button.id, is_tap_start));
        if button.kind == "board" {
            sink.change_board(9);
        } else if button.kind == "value-pusher" {
            sink.app_value("fake-key", "42");
        }
    }
    fn slider(&self, button: ButtonRow, value: f64) {
        self.sliders.lock().unwrap().push((button.id, value));
    }
}

fn btn(id: i64, kind: &str, mode: &str, cmd: Option<&str>, opts: Option<&str>) -> ButtonRow {
    ButtonRow {
        id,
        board_id: 3,
        kind: kind.into(),
        command: cmd.map(str::to_string),
        title: Some("T".into()),
        mode: mode.into(),
        x: Some(0),
        y: Some(0),
        w: 1,
        h: 1,
        options: opts.map(str::to_string),
        ..Default::default()
    }
}

fn sample_backend() -> MockBackend {
    let board = BoardRow {
        id: 3,
        name: "Media".into(),
        background: "#2c3e50".into(),
        layout: 6,
        kind: "buttons".into(),
        width: 4,
        height: 3,
        converted: 1,
        ..Default::default()
    };
    let hold = r#"{"hold":{"repeat":{"delay_ms":20,"interval_ms":20}}}"#;
    MockBackend {
        boards: vec![board],
        buttons: vec![
            btn(17, "vol", "button", Some("vol_mute"), None),
            btn(21, "speaker-volume", "slider", None, None),
            btn(
                26,
                "speaker-volume",
                "slider",
                None,
                Some(r#"{"slider_default":0.4}"#),
            ),
            btn(22, "si-cpu", "graph", None, None),
            btn(23, "key", "button", Some("A"), Some(hold)),
            btn(24, "board", "button", Some(r#"{"id":2}"#), None),
        ],
        ..Default::default()
    }
}

fn mk_state(
    backend: MockBackend,
    pairing: Arc<Pairing>,
    pair_requests: PairRequests,
    tune: impl FnOnce(&mut V2Config),
) -> (Arc<V2State>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut config = V2Config {
        patch_interval: Duration::from_millis(20),
        ping_interval: Duration::from_millis(300),
        hello_timeout: Duration::from_secs(2),
        ..Default::default()
    };
    tune(&mut config);
    let state = Arc::new(V2State {
        hub: Arc::new(V2Hub::new()),
        backend: Arc::new(backend),
        devices: Arc::new(DeviceStore::load(dir.path().join("devices.json")).unwrap()),
        pairing,
        assets: Arc::new(AssetStore::open(dir.path().join("assets")).unwrap()),
        engine: Arc::new(StateEngine::new(120)),
        generation: Generation::starting_at(1),
        boards_cache: Default::default(),
        pair_requests,
        config,
    });
    (state, dir)
}

fn state_def(b: MockBackend) -> (Arc<V2State>, tempfile::TempDir) {
    mk_state(b, Arc::new(Pairing::new()), PairRequests::default(), |_| {})
}

async fn serve_on(state: Arc<V2State>, bind: &str) -> SocketAddr {
    let iv = state.config.patch_interval;
    tokio::spawn(pulpit_v2::run_flusher(
        state.engine.clone(),
        state.hub.clone(),
        iv,
    ));
    let l = TcpListener::bind(bind).await.unwrap();
    let addr = l.local_addr().unwrap();
    let app = pulpit_v2::router(state);
    tokio::spawn(async move {
        axum::serve(l, app.into_make_service_with_connect_info::<SocketAddr>())
            .await
            .unwrap();
    });
    addr
}

async fn serve(state: Arc<V2State>) -> SocketAddr {
    serve_on(state, "127.0.0.1:0").await
}

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn ws_open(url: &str) -> Ws {
    tokio_tungstenite::connect_async(url)
        .await
        .unwrap_or_else(|e| panic!("connect {url}: {e}"))
        .0
}
async fn ws_tok(addr: SocketAddr, tok: &str) -> Ws {
    ws_open(&format!("ws://{addr}/v2/ws?token={tok}")).await
}
async fn ws_pair(addr: SocketAddr, code: &str) -> Ws {
    ws_open(&format!("ws://{addr}/v2/ws?pair={code}")).await
}
async fn send(ws: &mut Ws, frame: &Frame) {
    ws.send(Message::Text(serde_json::to_string(frame).unwrap()))
        .await
        .unwrap();
}
async fn hello(ws: &mut Ws, id: &str, name: Option<&str>) {
    let mut p = json!({"client": "pulpit-mobile", "version": "0.2.0"});
    if let Some(n) = name {
        p["name"] = json!(n);
    }
    send(ws, &Frame::request(TYPE_HELLO, id, p)).await;
}
async fn ix(ws: &mut Ws, id: &str, tile: i64, act: &str, args: Option<Value>) {
    let mut p = json!({"board": 3, "tile": tile, "interaction": act});
    if let Some(a) = args {
        p["args"] = a;
    }
    send(ws, &Frame::request(TYPE_INTERACTION, id, p)).await;
}
async fn next_f(ws: &mut Ws) -> Frame {
    loop {
        match ws.next().await {
            Some(Ok(Message::Text(t))) => break serde_json::from_str(&t).unwrap(),
            Some(Ok(_)) => continue,
            other => panic!("ws ended: {other:?}"),
        }
    }
}
fn as_t<T: serde::de::DeserializeOwned>(f: Frame, kind: &str) -> T {
    assert_eq!(f.kind, kind);
    serde_json::from_value(f.payload.unwrap()).unwrap()
}
async fn wait_kind(ws: &mut Ws, kind: &str) -> Frame {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let f = next_f(ws).await;
            if f.kind == kind {
                break f;
            }
        }
    })
    .await
    .unwrap()
}
async fn next_err(ws: &mut Ws, ack: Option<&str>) -> ErrorPayload {
    let f = next_f(ws).await;
    assert_eq!(f.kind, TYPE_ERROR);
    if let Some(a) = ack {
        assert_eq!(f.ack.as_deref(), Some(a));
    }
    serde_json::from_value(f.payload.unwrap()).unwrap()
}
async fn assert_closed(ws: &mut Ws) {
    let ok = tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(m) = ws.next().await {
            if m.is_err() || matches!(m, Ok(Message::Close(_))) {
                break;
            }
        }
    })
    .await;
    assert!(ok.is_ok(), "expected close");
}
async fn handshake(ws: &mut Ws, client: &str) -> (Welcome, BoardsSync, StateSync) {
    let p = json!({"client": client, "version": "0.2.0", "name": "Test tablet"});
    send(ws, &Frame::request(TYPE_HELLO, "h1", p)).await;
    let w: Welcome = as_t(next_f(ws).await, TYPE_WELCOME);
    let b: BoardsSync = as_t(next_f(ws).await, TYPE_BOARDS_SYNC);
    assert_eq!(b.boards.len(), 1);
    let s: StateSync = as_t(next_f(ws).await, TYPE_STATE_SYNC);
    (w, b, s)
}
async fn authed(backend: MockBackend) -> (Arc<V2State>, tempfile::TempDir, SocketAddr, Ws) {
    let (st, dir) = state_def(backend);
    let (_, tok) = st.devices.create("Tablet");
    let addr = serve(st.clone()).await;
    let mut ws = ws_tok(addr, &tok).await;
    handshake(&mut ws, "pulpit-mobile").await;
    (st, dir, addr, ws)
}

async fn http_raw(addr: SocketAddr, req: String) -> (u16, HashMap<String, String>, Vec<u8>) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).await.unwrap();
    let pos = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or(buf.len());
    let head = String::from_utf8_lossy(&buf[..pos]).to_string();
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|x| x.parse().ok())
        .unwrap_or(0);
    let hdrs = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    (status, hdrs, buf[pos + 4..].to_vec())
}
async fn http(
    addr: SocketAddr,
    m: &str,
    p: &str,
    body: Option<&str>,
    hdrs: &[(&str, &str)],
) -> (u16, HashMap<String, String>, Vec<u8>) {
    let ex: String = hdrs.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
    let raw = match body {
        Some(b) => format!("{m} {p} HTTP/1.1\r\nHost: {addr}\r\n{ex}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len()),
        None => format!("{m} {p} HTTP/1.1\r\nHost: {addr}\r\n{ex}Connection: close\r\n\r\n"),
    };
    http_raw(addr, raw).await
}
fn jbody(b: &[u8]) -> Value {
    serde_json::from_slice(b).expect("json")
}
fn lan_ip() -> Option<std::net::IpAddr> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("8.8.8.8:80").ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_loopback()).then_some(ip)
}
fn parked_pairing() -> (Arc<Pairing>, std::sync::mpsc::Sender<()>) {
    let p = Arc::new(Pairing::new());
    let (tx, rx) = std::sync::mpsc::channel();
    let rx = Mutex::new(rx);
    p.set_pair_request_gate(move |_, _| {
        let _ = rx.lock().unwrap().recv_timeout(Duration::from_secs(10));
        false
    });
    (p, tx)
}
async fn wait_exec(backend: &MockBackend, want: (i64, bool)) {
    let dl = tokio::time::Instant::now() + Duration::from_secs(3);
    while !backend.execs.lock().unwrap().contains(&want) {
        assert!(tokio::time::Instant::now() < dl, "missing {want:?}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn origin_host_loopback_and_unauth_guards() {
    let (st, _d) = state_def(sample_backend());
    let (dev, tok) = st.devices.create("Tablet");
    let addr = serve(st.clone()).await;

    let mut req = format!("ws://{addr}/v2/ws?token={tok}")
        .into_client_request()
        .unwrap();
    req.headers_mut()
        .insert("Origin", "http://evil.example".parse().unwrap());
    assert!(tokio_tungstenite::connect_async(req).await.is_err());

    let mut req = format!("ws://{addr}/v2/ws?token={tok}")
        .into_client_request()
        .unwrap();
    req.headers_mut()
        .insert("Origin", format!("http://{addr}").parse().unwrap());
    assert!(tokio_tungstenite::connect_async(req).await.is_ok());

    let orig = &[("Origin", "http://evil.example")];
    assert_eq!(
        http(addr, "POST", "/v2/pair", Some("{}"), orig).await.0,
        403
    );
    let rebound = "POST /v2/pair HTTP/1.1\r\nHost: evil.example\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
    assert_eq!(http_raw(addr, rebound.into()).await.0, 403);

    let req = format!("ws://{addr}/v2/ws?token={tok}")
        .into_client_request()
        .unwrap();
    assert!(!req.headers().contains_key("Origin"));
    assert!(tokio_tungstenite::connect_async(req).await.is_ok());

    assert!(
        tokio_tungstenite::connect_async(format!("ws://{addr}/v2/ws"))
            .await
            .is_err()
    );
    assert!(
        tokio_tungstenite::connect_async(format!("ws://{addr}/v2/ws?token=bogus"))
            .await
            .is_err()
    );
    assert!(st.devices.revoke(&dev.id));
    assert!(
        tokio_tungstenite::connect_async(format!("ws://{addr}/v2/ws?token={tok}"))
            .await
            .is_err()
    );

    let (status, _, body) = http(
        addr,
        "POST",
        "/v2/pair-request",
        Some(r#"{"name":"Deck"}"#),
        &[],
    )
    .await;
    assert_eq!(status, 403);
    assert!(String::from_utf8_lossy(&body).contains("use the desktop pairing UI"));

    if let Some(lan) = lan_ip() {
        let lan_addr = serve_on(st, &format!("{lan}:0")).await;
        assert_eq!(
            http(lan_addr, "POST", "/v2/pair", Some("{}"), &[]).await.0,
            403
        );
        assert_eq!(http(addr, "POST", "/v2/pair", Some("{}"), &[]).await.0, 200);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn pair_request_lifecycle_conflict_cancel_expiry_and_gate() {
    let Some(lan) = lan_ip() else { return };
    let deck = Some(r#"{"name":"Deck"}"#);

    // Conflicts, origin refusal, refused request leaves no code
    let (pairing, release) = parked_pairing();
    let (st, _d) = mk_state(sample_backend(), pairing, PairRequests::default(), |_| {});
    let addr = serve_on(st.clone(), &format!("{lan}:0")).await;
    let (status, _, body) = http(addr, "POST", "/v2/pair-request", deck, &[]).await;
    assert_eq!(status, 201);
    let created = jbody(&body);
    let id = created["request_id"].as_str().unwrap();
    assert!(
        id.len() == 32
            && !created["code"].as_str().unwrap().is_empty()
            && created["expires_in_secs"].as_u64().unwrap() > 0
    );
    assert_eq!(st.pairing.outstanding_codes(), 1);
    assert_eq!(
        http(
            addr,
            "POST",
            "/v2/pair-request",
            deck,
            &[("Origin", "http://evil.example")]
        )
        .await
        .0,
        403
    );
    let (status, _, body) = http(
        addr,
        "POST",
        "/v2/pair-request",
        Some(r#"{"name":"Other"}"#),
        &[],
    )
    .await;
    assert!(status == 409 && jbody(&body)["code"] == "request-in-flight");
    assert_eq!(st.pairing.outstanding_codes(), 1);
    let (_, _, body) = http(addr, "GET", &format!("/v2/pair-request/{id}"), None, &[]).await;
    assert_eq!(jbody(&body)["status"], "pending");
    drop(release);

    // Gate approval reaches poll and pairs without second gate
    let pairing = Arc::new(Pairing::new());
    let (tx, rx) = std::sync::mpsc::channel();
    pairing.set_pair_request_gate(move |n, c| {
        let _ = tx.send((n.to_string(), c.to_string()));
        true
    });
    let (st, _d) = mk_state(sample_backend(), pairing, PairRequests::default(), |_| {});
    let addr = serve_on(st, &format!("{lan}:0")).await;
    let (status, _, body) = http(addr, "POST", "/v2/pair-request", deck, &[]).await;
    assert_eq!(status, 201);
    let c = jbody(&body);
    let (id, code) = (
        c["request_id"].as_str().unwrap().to_string(),
        c["code"].as_str().unwrap().to_string(),
    );
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        ("Deck".into(), code.clone())
    );
    let mut polled = String::new();
    for _ in 0..100 {
        let (_, _, b) = http(addr, "GET", &format!("/v2/pair-request/{id}"), None, &[]).await;
        polled = jbody(&b)["status"].as_str().unwrap().into();
        if polled != "pending" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(polled, "approved");
    assert_eq!(
        http(addr, "POST", "/v2/pair-request", deck, &[]).await.0,
        201
    );
    let mut ws = ws_pair(addr, &code).await;
    hello(&mut ws, "h1", Some("Deck")).await;
    let w: Welcome = as_t(next_f(&mut ws).await, TYPE_WELCOME);
    assert!(w.token.is_some());

    // Expiry frees slot
    let (st, _d) = mk_state(
        sample_backend(),
        Arc::new(Pairing::new()),
        PairRequests::with_ttl(Duration::ZERO),
        |_| {},
    );
    let addr = serve_on(st, &format!("{lan}:0")).await;
    let (_, _, body) = http(addr, "POST", "/v2/pair-request", deck, &[]).await;
    let id = jbody(&body)["request_id"].as_str().unwrap().to_string();
    let (_, _, body) = http(addr, "GET", &format!("/v2/pair-request/{id}"), None, &[]).await;
    assert_eq!(jbody(&body)["status"], "expired");
    assert_eq!(
        http(addr, "POST", "/v2/pair-request", deck, &[]).await.0,
        201
    );

    // Cancel kills code and frees slot after decided grace
    let (pairing, _rel) = parked_pairing();
    let pr = PairRequests::default().with_decided_grace(Duration::from_millis(250));
    let (st, _d) = mk_state(sample_backend(), pairing, pr, |_| {});
    let addr = serve_on(st, &format!("{lan}:0")).await;
    let (_, _, body) = http(addr, "POST", "/v2/pair-request", deck, &[]).await;
    let c = jbody(&body);
    let (id, code) = (
        c["request_id"].as_str().unwrap(),
        c["code"].as_str().unwrap(),
    );
    assert_eq!(
        http(addr, "DELETE", &format!("/v2/pair-request/{id}"), None, &[])
            .await
            .0,
        204
    );
    let (st_c, _, body) = http(addr, "GET", &format!("/v2/pair-request/{id}"), None, &[]).await;
    assert!(st_c == 404 && jbody(&body)["status"] == "unknown");
    let mut ws = ws_pair(addr, code).await;
    hello(&mut ws, "h1", None).await;
    assert_eq!(
        next_err(&mut ws, Some("h1")).await.code,
        error_code::PAIR_INVALID
    );
    assert_closed(&mut ws).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        http(addr, "POST", "/v2/pair-request", deck, &[]).await.0,
        201
    );
}

#[tokio::test(flavor = "current_thread")]
async fn pairing_logs_expiry_timeouts_and_hello_errors() {
    // Pairing codes never reach tracing logs
    struct Cap(Arc<Mutex<Vec<String>>>);
    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Cap {
        fn on_event(&self, ev: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
            use tracing::field::{Field, Visit};
            struct F(Vec<String>);
            impl Visit for F {
                fn record_debug(&mut self, f: &Field, v: &dyn std::fmt::Debug) {
                    self.0.push(format!("{}={v:?}", f.name()));
                }
                fn record_str(&mut self, f: &Field, v: &str) {
                    self.0.push(format!("{}={v}", f.name()));
                }
            }
            let mut f = F(Vec::new());
            ev.record(&mut f);
            self.0.lock().unwrap().push(f.0.join(" "));
        }
    }
    let captured = Arc::new(Mutex::new(Vec::new()));
    use tracing_subscriber::prelude::*;
    let _ = tracing::subscriber::set_global_default(
        tracing_subscriber::registry().with(Cap(captured.clone())),
    );

    let (st, _d) = mk_state(
        sample_backend(),
        Arc::new(Pairing::with_ttl(Duration::from_millis(60))),
        PairRequests::default(),
        |cfg| cfg.hello_timeout = Duration::from_millis(150),
    );
    let (dev, tok) = st.devices.create("Tablet");
    let addr = serve(st.clone()).await;

    let (status, _, body) = http(addr, "POST", "/v2/pair", Some("{}"), &[]).await;
    assert_eq!(status, 200);
    let code = jbody(&body)["code"].as_str().unwrap().to_string();
    assert_eq!(code.len(), 8);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let evs = captured.lock().unwrap().clone();
    assert!(!evs.is_empty() && evs.iter().all(|e| !e.contains(&code)));

    // Expired code -> pair-expired
    let mut ws = ws_pair(addr, &code).await;
    hello(&mut ws, "h1", None).await;
    assert_eq!(
        next_err(&mut ws, Some("h1")).await.code,
        error_code::PAIR_EXPIRED
    );
    assert_closed(&mut ws).await;

    // Silent hello -> timeout + close
    let mut ws = ws_tok(addr, &tok).await;
    let err: ErrorPayload = as_t(wait_kind(&mut ws, TYPE_ERROR).await, TYPE_ERROR);
    assert_eq!(
        (err.code.as_str(), err.message.as_deref()),
        (error_code::BAD_FRAME, Some("hello timeout"))
    );
    assert_closed(&mut ws).await;

    // Malformed hello -> bad-frame + close
    let mut ws = ws_tok(addr, &tok).await;
    ws.send(Message::Text("not json".into())).await.unwrap();
    let err = tokio::time::timeout(Duration::from_secs(2), next_err(&mut ws, None))
        .await
        .unwrap();
    assert_eq!(err.code, error_code::BAD_FRAME);
    assert_closed(&mut ws).await;

    // Revoked mid-handshake -> unauthorized + close
    let mut ws = ws_tok(addr, &tok).await;
    assert!(st.devices.revoke(&dev.id));
    hello(&mut ws, "h1", None).await;
    assert_eq!(
        next_err(&mut ws, Some("h1")).await.code,
        error_code::UNAUTHORIZED
    );
    assert_closed(&mut ws).await;

    // Outdated client -> outdated-client + close
    let (st2, _d2) = mk_state(
        sample_backend(),
        Arc::new(Pairing::new()),
        PairRequests::default(),
        |c| c.min_client = "9.9.9".into(),
    );
    let (_, tok2) = st2.devices.create("Tablet");
    let addr2 = serve(st2).await;
    let mut ws = ws_tok(addr2, &tok2).await;
    hello(&mut ws, "h1", None).await;
    assert_eq!(
        next_err(&mut ws, Some("h1")).await.code,
        error_code::OUTDATED_CLIENT
    );
    assert_closed(&mut ws).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_flow_sanitization_pre_auth_and_snapshot() {
    let (st, _d) = state_def(sample_backend());
    st.engine.set("ext.speaker-muted", json!("OFF"));
    st.engine.set("ext.si-cpu", json!(0.5));
    let addr = serve(st.clone()).await;

    // Pre-auth socket gets no broadcasts, then fails on bad pair code
    let mut pre = ws_pair(addr, "GARBAGE").await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let delta = BoardsDelta {
        generation: 99,
        ops: vec![BoardOp::TileRemove { board: 3, tile: 21 }],
    };
    st.hub
        .broadcast_frame(&Frame::push_typed(TYPE_BOARDS_DELTA, &delta));
    assert!(
        tokio::time::timeout(Duration::from_millis(300), next_f(&mut pre))
            .await
            .is_err()
    );
    hello(&mut pre, "h1", None).await;
    assert_eq!(
        next_err(&mut pre, Some("h1")).await.code,
        error_code::PAIR_INVALID
    );

    // Mint pair code, bad code rejected, good code pairs + reconnects + burns
    let (status, _, body) = http(addr, "POST", "/v2/pair", Some("{}"), &[]).await;
    let pair = jbody(&body);
    let code = pair["code"].as_str().unwrap().to_string();
    assert!(status == 200 && pair["expires_in"].as_u64() == Some(300));

    let mut bad = ws_pair(addr, "WRONG123").await;
    hello(&mut bad, "h9", None).await;
    assert_eq!(
        next_err(&mut bad, Some("h9")).await.code,
        error_code::PAIR_INVALID
    );
    assert_closed(&mut bad).await;

    let mut ws = ws_pair(addr, &code).await;
    let (w, sync, state_sync) = handshake(&mut ws, "pulpit-mobile").await;
    assert_eq!(
        (w.device.name.as_str(), w.protocol, w.generation),
        ("Test tablet", PROTOCOL_VERSION, 1)
    );
    assert_eq!(w.channels["ext.speaker-muted"].shape, StateShape::Scalar);
    assert_eq!(
        (w.channels["ext.si-cpu"].shape, w.channels["ext.si-cpu"].cap),
        (StateShape::Series, Some(120))
    );
    assert_eq!(
        sync.boards[0].background,
        Some(Background::Color {
            color: "#2c3e50".into()
        })
    );
    let tile = |id: i64| sync.boards[0].tiles.iter().find(|t| t.id == id).unwrap();
    assert_eq!(tile(17).manifest.kind, WidgetKind::Toggle);
    assert_eq!(
        tile(17).manifest.state.as_ref().unwrap().channel,
        "ext.speaker-muted"
    );
    assert_eq!(tile(21).manifest.kind, WidgetKind::Slider);
    assert_eq!(tile(21).manifest.interactions, vec![Interaction::Slide]);
    assert_eq!(tile(22).manifest.kind, WidgetKind::Graph);
    assert_eq!(
        (
            &state_sync.values["ext.speaker-muted"],
            &state_sync.series["ext.si-cpu"]
        ),
        (&json!("OFF"), &vec![0.5])
    );

    let tok = w.token.as_deref().unwrap().to_string();
    let mut rec = ws_tok(addr, &tok).await;
    let (again, _, _) = handshake(&mut rec, "deckboard-mobile").await;
    assert!(again.device.id == w.device.id && again.token.is_none());

    let mut burned = ws_pair(addr, &code).await;
    hello(&mut burned, "h9", None).await;
    assert_eq!(
        next_err(&mut burned, Some("h9")).await.code,
        error_code::PAIR_INVALID
    );
    assert!(st.devices.list().iter().any(|d| d.id == w.device.id));

    // Name sanitization: hostile -> 64 chars, blank -> keep, pairing blank -> "Device"
    let mut ws = ws_tok(addr, &tok).await;
    hello(
        &mut ws,
        "h1",
        Some(&format!(" {} \u{7}\u{0} ", "N".repeat(100))),
    )
    .await;
    let w: Welcome = as_t(next_f(&mut ws).await, TYPE_WELCOME);
    let cap = "N".repeat(64);
    assert_eq!(
        (w.device.name.as_str(), st.devices.list()[0].name.as_str()),
        (cap.as_str(), cap.as_str())
    );

    let mut ws = ws_tok(addr, &tok).await;
    hello(&mut ws, "h2", Some(" \u{1}\t ")).await;
    assert_eq!(
        as_t::<Welcome>(next_f(&mut ws).await, TYPE_WELCOME)
            .device
            .name,
        cap
    );

    let (_, _, body) = http(addr, "POST", "/v2/pair", Some("{}"), &[]).await;
    let mut ws = ws_pair(addr, jbody(&body)["code"].as_str().unwrap()).await;
    hello(&mut ws, "h3", Some("\u{2}")).await;
    assert_eq!(
        as_t::<Welcome>(next_f(&mut ws).await, TYPE_WELCOME)
            .device
            .name,
        "Device"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn interactions_patches_deltas_assets_pings_oversize_and_shutdown() {
    let mut backend = sample_backend();
    backend
        .buttons
        .push(btn(25, "value-pusher", "button", None, None));
    let (st, _d, addr, mut ws) = authed(backend.clone()).await;

    // State patches
    st.engine.set("ext.late", json!("hello"));
    let p: StatePatch = as_t(wait_kind(&mut ws, TYPE_STATE_PATCH).await, TYPE_STATE_PATCH);
    assert_eq!(
        (p.changes[0].channel.as_str(), &p.changes[0].value),
        ("ext.late", &json!("hello"))
    );

    // Tap, slide, unknown tile, unsupported gesture, double-tap reset, board.open, exec side-values
    ix(&mut ws, "i1", 17, "tap", None).await;
    let ack = next_f(&mut ws).await;
    assert_eq!(
        (ack.ack.as_deref(), ack.kind.as_str(), ack.payload.unwrap()),
        (Some("i1"), TYPE_INTERACTION, json!({}))
    );
    wait_exec(&backend, (17, false)).await;

    ix(&mut ws, "i2", 21, "slide", Some(json!({"value": 0.75}))).await;
    assert_eq!(next_f(&mut ws).await.ack.as_deref(), Some("i2"));
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(backend.sliders.lock().unwrap().last(), Some(&(21, 0.75)));

    ix(&mut ws, "i3", 999, "tap", None).await;
    assert_eq!(
        next_err(&mut ws, Some("i3")).await.code,
        error_code::UNKNOWN_TILE
    );
    ix(&mut ws, "i4", 17, "wheel", Some(json!({"delta": 1.0}))).await;
    assert_eq!(
        next_err(&mut ws, Some("i4")).await.code,
        error_code::UNSUPPORTED_INTERACTION
    );
    ix(&mut ws, "u1", 21, "press-start", None).await;
    assert_eq!(
        next_err(&mut ws, Some("u1")).await.code,
        error_code::UNSUPPORTED_INTERACTION
    );

    ix(&mut ws, "d1", 26, "double-tap", None).await;
    assert_eq!(next_f(&mut ws).await.ack.as_deref(), Some("d1"));
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(backend.sliders.lock().unwrap().last(), Some(&(26, 0.4)));
    ix(&mut ws, "d2", 21, "double-tap", None).await;
    assert_eq!(
        next_err(&mut ws, Some("d2")).await.code,
        error_code::UNSUPPORTED_INTERACTION
    );

    ix(&mut ws, "b1", 24, "tap", None).await;
    assert_eq!(next_f(&mut ws).await.ack.as_deref(), Some("b1"));
    assert_eq!(
        as_t::<BoardOpen>(next_f(&mut ws).await, TYPE_BOARD_OPEN).board,
        9
    );

    ix(&mut ws, "v1", 25, "tap", None).await;
    let _ = next_f(&mut ws).await;
    let p: StatePatch = as_t(wait_kind(&mut ws, TYPE_STATE_PATCH).await, TYPE_STATE_PATCH);
    assert_eq!(
        (p.changes[0].channel.as_str(), &p.changes[0].value),
        ("ext.fake-key", &json!("42"))
    );

    // Published deltas
    let op = BoardOp::TileRemove { board: 3, tile: 21 };
    assert_eq!(st.publish_delta(vec![op.clone()]), 2);
    let d: BoardsDelta = as_t(next_f(&mut ws).await, TYPE_BOARDS_DELTA);
    assert_eq!((d.generation, d.ops[0].clone()), (2, op));

    // Idle ping
    let ping = tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(m) = ws.next().await {
            if matches!(m, Ok(Message::Ping(_))) {
                break;
            }
        }
    })
    .await;
    assert!(ping.is_ok());

    // Assets with token, cache headers, range 206, and 416
    let (_, tok) = st.devices.create("AssetTab");
    let png = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(b"raw-png-bytes")
    );
    let hash = st.assets.import_data_url(&png).unwrap();
    assert_eq!(
        http(addr, "GET", &format!("/assets/{hash}"), None, &[])
            .await
            .0,
        401
    );
    assert_eq!(
        http(
            addr,
            "GET",
            &format!("/assets/{}?token={tok}", "0".repeat(64)),
            None,
            &[]
        )
        .await
        .0,
        404
    );
    let path = format!("/assets/{hash}?token={tok}");
    let (s, h, b) = http(addr, "GET", &path, None, &[]).await;
    assert_eq!((s, b.as_slice()), (200, b"raw-png-bytes".as_slice()));
    assert_eq!(
        (
            h["content-type"].as_str(),
            h["cache-control"].as_str(),
            h["accept-ranges"].as_str()
        ),
        ("image/png", "immutable, max-age=31536000", "bytes")
    );
    let (s, h, b) = http(addr, "GET", &path, None, &[("Range", "bytes=4-7")]).await;
    assert_eq!(
        (s, b.as_slice(), h["content-range"].as_str()),
        (206, b"png-".as_slice(), "bytes 4-7/13")
    );
    let (s, h, _) = http(addr, "GET", &path, None, &[("Range", "bytes=99-")]).await;
    assert_eq!((s, h["content-range"].as_str()), (416, "bytes */13"));

    // A producer cover lives in memory only: same endpoint, whole and by range
    let cover = st.assets.import_cover_bytes(b"cover-bytes", "jpg").unwrap();
    let path = format!("/assets/{cover}?token={tok}");
    let (s, h, b) = http(addr, "GET", &path, None, &[]).await;
    assert_eq!(
        (s, h["content-type"].as_str(), b.as_slice()),
        (200, "image/jpeg", b"cover-bytes".as_slice())
    );
    let (s, h, b) = http(addr, "GET", &path, None, &[("Range", "bytes=2-4")]).await;
    assert_eq!(
        (s, b.as_slice(), h["content-range"].as_str()),
        (206, b"ver".as_slice(), "bytes 2-4/11")
    );

    // Oversized frame -> too-large + close
    let mut big_ws = ws_tok(addr, &tok).await;
    handshake(&mut big_ws, "pulpit-mobile").await;
    big_ws
        .send(Message::Text("x".repeat(MAX_FRAME_BYTES + 16)))
        .await
        .unwrap();
    assert_eq!(
        next_err(&mut big_ws, None).await.code,
        error_code::TOO_LARGE
    );
    assert_closed(&mut big_ws).await;

    // Shutdown goodbye frame precedes close (fresh session, like the desktop quit path)
    let mut ws = ws_tok(addr, &tok).await;
    handshake(&mut ws, "pulpit-mobile").await;
    st.hub.shutdown();
    let mut saw_bye = false;
    let closed = tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(m) = ws.next().await {
            match m {
                Ok(Message::Text(t)) => {
                    assert_eq!(
                        serde_json::from_str::<Frame>(&t).unwrap().kind,
                        TYPE_SERVER_SHUTDOWN
                    );
                    saw_bye = true;
                }
                Ok(Message::Close(_)) => break,
                Ok(_) => {}
                Err(e) => panic!("{e}"),
            }
        }
    })
    .await;
    assert!(closed.is_ok() && saw_bye);
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn hold_repeat_and_duplicate_press_start() {
    let backend = sample_backend();
    let (_st, _d, _a, mut ws) = authed(backend.clone()).await;

    ix(&mut ws, "h1", 23, "press-start", None).await;
    let _ = next_f(&mut ws).await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(backend.exec_count() >= 3);
    ix(&mut ws, "h2", 23, "press-end", None).await;
    let _ = next_f(&mut ws).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let after = backend.exec_count();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(backend.exec_count() <= after + 1);

    for (id, act) in [
        ("d1", "press-start"),
        ("d2", "press-start"),
        ("d3", "press-end"),
    ] {
        ix(&mut ws, id, 23, act, None).await;
        let _ = next_f(&mut ws).await;
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
    let after = backend.exec_count();
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(backend.exec_count() <= after + 1);
}

#[tokio::test(flavor = "current_thread")]
async fn slow_hold_does_not_starve_and_reaper_releases_held_keys() {
    let mut backend = sample_backend();
    backend.exec_delay = Duration::from_millis(1000);
    let (_st, _d, _a, mut ws) = authed(backend).await;

    let (max_drift, stop) = (
        Arc::new(AtomicU64::new(0)),
        Arc::new(AtomicBool::new(false)),
    );
    let (d, s) = (max_drift.clone(), stop.clone());
    let wd = tokio::spawn(async move {
        let mut last = Instant::now();
        while !s.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(50)).await;
            d.fetch_max(last.elapsed().as_millis() as u64, Ordering::Relaxed);
            last = Instant::now();
        }
    });
    ix(&mut ws, "s1", 23, "press-start", None).await;
    let _ = next_f(&mut ws).await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    ix(&mut ws, "s2", 23, "press-end", None).await;
    let _ = next_f(&mut ws).await;
    stop.store(true, Ordering::Relaxed);
    let _ = tokio::time::timeout(Duration::from_secs(2), wd).await;
    assert!(max_drift.load(Ordering::Relaxed) < 450);

    // Reaped silent session releases held keys and closes socket
    let backend = sample_backend();
    let (st, _d, _a, mut ws) = authed(backend.clone()).await;
    ix(&mut ws, "r1", 23, "press-start", None).await;
    let _ = next_f(&mut ws).await;
    wait_exec(&backend, (23, true)).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    st.hub.reap_silent(0);
    assert_eq!(st.hub.count(), 0);
    wait_exec(&backend, (23, false)).await;
    assert_closed(&mut ws).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn held_keys_release_on_drop_and_hub_teardown_and_obs_channels() {
    // Drop releases held key
    let backend = sample_backend();
    let (_st, _d, _a, mut ws) = authed(backend.clone()).await;
    ix(&mut ws, "k1", 23, "press-start", None).await;
    let _ = next_f(&mut ws).await;
    wait_exec(&backend, (23, true)).await;
    drop(ws);
    wait_exec(&backend, (23, false)).await;

    // Hub overflow teardown ends session and releases held key
    let backend = sample_backend();
    let (st, _d, _a, mut ws) = authed(backend.clone()).await;
    ix(&mut ws, "k1", 23, "press-start", None).await;
    let _ = next_f(&mut ws).await;
    wait_exec(&backend, (23, true)).await;
    let _ws = ws;
    let fat = Frame::push(
        TYPE_STATE_PATCH,
        json!({"changes": [{"channel": "ext.flood", "value": "x".repeat(8192)}]}),
    );
    let dl = Instant::now() + Duration::from_secs(20);
    while st.hub.count() != 0 && Instant::now() < dl {
        st.hub.broadcast_frame(&fat);
    }
    assert_eq!(st.hub.count(), 0);
    wait_exec(&backend, (23, false)).await;

    // OBS tiles watch the exact native channels
    let mut obs_b = sample_backend();
    obs_b.buttons = vec![
        btn(30, "obs-scene", "button", Some(r#"{"scene":"Game"}"#), None),
        btn(
            31,
            "obs-audio-slider",
            "slider",
            Some(r#"{"device":"Mic"}"#),
            None,
        ),
        btn(32, "obs-studio-mode", "button", None, None),
    ];
    let (st, _d) = state_def(obs_b);
    let (_, tok) = st.devices.create("Tablet");
    let addr = serve(st.clone()).await;
    let mut ws = ws_tok(addr, &tok).await;
    let (_, sync, _) = handshake(&mut ws, "pulpit-mobile").await;
    let ch = |id: i64| {
        sync.boards[0]
            .tiles
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .manifest
            .state
            .as_ref()
            .unwrap()
            .channel
            .clone()
    };
    let sc = format!("ext.{}", r#"{"scene":"Game"}"#);
    let sl = format!("ext.{}", r#"obs-audio-slider_{"device":"Mic"}"#);
    assert_eq!(
        (ch(30), ch(31), ch(32)),
        (sc.clone(), sl.clone(), "ext.obs-studio-mode".into())
    );

    st.engine.set(
        &pulpit_v2::ext_channel(&json!({"scene":"Game"}).to_string()),
        json!(true),
    );
    st.engine.set("ext.obs-studio-mode", json!(true));
    st.engine.set(
        &pulpit_v2::ext_channel(&format!("obs-audio-slider_{}", r#"{"device":"Mic"}"#)),
        json!(0.4),
    );
    let patch: StatePatch = as_t(wait_kind(&mut ws, TYPE_STATE_PATCH).await, TYPE_STATE_PATCH);
    let by: HashMap<_, _> = patch
        .changes
        .iter()
        .map(|c| (c.channel.as_str(), &c.value))
        .collect();
    assert_eq!(by.get(sc.as_str()), Some(&&json!(true)));
    assert_eq!(by.get("ext.obs-studio-mode"), Some(&&json!(true)));
    assert_eq!(by.get(sl.as_str()).and_then(|v| v.as_f64()), Some(0.4));
}
