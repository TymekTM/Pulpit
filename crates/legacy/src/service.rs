//! Axum service for the legacy protocol: health page on `/` and socket.io v2 on `/socket.io/`.

use std::{collections::HashMap, sync::Arc};

use axum::extract::{
    ws::{Message, WebSocket, WebSocketUpgrade},
    Query, State,
};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::{routing::get, Router};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::hub::{event_packet, Hub, Session, WsOut, ACCESS_KEY_PRO};
use crate::mapping::{boards_payload, Mapper};

/// Storage + execution seam for the legacy transport layer.
pub trait Backend: Send + Sync + 'static {
    fn get_boards(&self) -> Vec<pulpit_db::BoardRow> {
        Vec::new()
    }
    fn get_board(&self, _board_id: i64) -> Option<pulpit_db::BoardRow> {
        None
    }
    fn get_buttons_by_board(&self, _board_id: i64) -> Vec<pulpit_db::ButtonRow> {
        Vec::new()
    }
    fn all_buttons_by_board(&self) -> HashMap<i64, Vec<pulpit_db::ButtonRow>> {
        self.get_boards()
            .iter()
            .map(|b| (b.id, self.get_buttons_by_board(b.id)))
            .collect()
    }
    /// Every button across all boards without base64 image blobs, for lightweight
    /// background target scans (e.g. Voicemeeter live-state watcher).
    fn all_buttons_meta(&self) -> Vec<pulpit_db::ButtonRow> {
        self.all_buttons_by_board()
            .into_values()
            .flatten()
            .collect()
    }
    fn get_button(&self, _id: i64) -> Option<pulpit_db::ButtonRow> {
        None
    }
    fn get_button_meta(&self, id: i64) -> Option<pulpit_db::ButtonRow> {
        self.get_button(id)
    }
    /// Non-blocking in-memory fast path for `get_button_meta` when the backend
    /// caches button rows. Callers fall back to `spawn_blocking(|| get_button_meta(id))`
    /// on `None`.
    fn try_get_button_meta_cached(&self, _id: i64) -> Option<pulpit_db::ButtonRow> {
        None
    }
    /// Poll Voicemeeter live state for `(is_bus, number, param, is_slider)` targets.
    fn poll_voicemeeter(
        &self,
        _targets: &[(bool, i64, String, bool)],
        _force_read: bool,
    ) -> Option<serde_json::Map<String, Value>> {
        None
    }
    /// Board names by id, without anything else `get_boards` carries (the
    /// image blobs first of all).
    fn get_board_names(&self) -> HashMap<i64, String> {
        self.get_boards()
            .into_iter()
            .map(|b| (b.id, b.name))
            .collect()
    }
    /// `(width, height)` of one board, `None` when it does not exist.
    fn get_board_dims(&self, board_id: i64) -> Option<(i64, i64)> {
        self.get_board(board_id).map(|b| (b.width, b.height))
    }
    fn exec(&self, _b: pulpit_db::ButtonRow, _tap: bool, _s: &mut dyn pulpit_actions::EventSink) {}
    fn exec_gesture(
        &self,
        b: pulpit_db::ButtonRow,
        _g: &str,
        s: &mut dyn pulpit_actions::EventSink,
    ) {
        self.exec(b, false, s);
    }
    fn slider(&self, _button: pulpit_db::ButtonRow, _value: f64) {}
    fn speaker_status(&self) -> (Option<f32>, Option<bool>) {
        (None, None)
    }
    fn speaker_device_id(&self) -> Option<String> {
        None
    }
    fn speaker_snapshot(&self, want: bool) -> (Option<f32>, Option<bool>, Option<String>) {
        let (v, m) = self.speaker_status();
        (v, m, want.then(|| self.speaker_device_id()).flatten())
    }
}

pub struct AppState {
    pub hub: Arc<Hub>,
    pub backend: Arc<dyn Backend>,
}

const HEALTH: &str = "<html><body><h3>Pulpit server is live.</h3><p>Legacy socket.io v2 endpoint on /socket.io/.</p></body></html>";

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(|| async { Html(HEALTH) }))
        .route("/socket.io/", get(socket_get).post(socket_post))
        .with_state(state)
}

fn open_packet(sid: &str) -> String {
    let v =
        json!({"sid": sid, "upgrades": ["websocket"], "pingInterval": 25000, "pingTimeout": 60000});
    format!("0{v}")
}

fn plain(body: String) -> Response {
    ([(header::CONTENT_TYPE, "text/plain; charset=UTF-8")], body).into_response()
}

fn is_pro(q: &HashMap<String, String>) -> bool {
    q.get("access_key").map(String::as_str) == Some(ACCESS_KEY_PRO)
}

async fn socket_get(
    State(state): State<Arc<AppState>>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
    ws: Option<WebSocketUpgrade>,
) -> Response {
    if !origin_host_allowed(&headers) {
        return (StatusCode::FORBIDDEN, "browser requests are not allowed").into_response();
    }
    if q.get("transport").map(String::as_str) == Some("websocket") {
        if let Some(ws) = ws {
            return ws.on_upgrade(move |socket| ws_loop(state, socket, q));
        }
    }
    match q.get("sid") {
        None => {
            let s = state.hub.create(state.backend.clone(), is_pro(&q)).await;
            s.send("40".into()).await;
            plain(open_packet(&s.sid))
        }
        Some(sid) => match state.hub.get(sid).await {
            Some(s) => plain(s.poll(20_000).await),
            None => (StatusCode::BAD_REQUEST, "unknown sid").into_response(),
        },
    }
}

async fn socket_post(
    State(state): State<Arc<AppState>>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if !origin_host_allowed(&headers) {
        return (StatusCode::FORBIDDEN, "browser requests are not allowed").into_response();
    }
    let Some(sid) = q.get("sid") else {
        return (StatusCode::BAD_REQUEST, "missing sid").into_response();
    };
    let Some(session) = state.hub.get(sid).await else {
        return (StatusCode::BAD_REQUEST, "unknown sid").into_response();
    };
    session.touch().await;
    for pkt in decode_post_body(&body)
        .split('\u{1e}')
        .filter(|p| !p.is_empty())
    {
        handle_packet(&state, &session, pkt).await;
    }
    StatusCode::OK.into_response()
}

fn decode_post_body(body: &str) -> String {
    body.strip_prefix("d=")
        .map_or_else(|| body.into(), urldecode)
}

fn urldecode(s: &str) -> String {
    let (b, mut out, mut i) = (s.as_bytes(), Vec::with_capacity(s.len()), 0);
    while i < b.len() {
        let hex = (b[i] == b'%' && i + 2 < b.len())
            .then(|| std::str::from_utf8(&b[i + 1..i + 3]).ok())
            .flatten()
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        if let Some(v) = hex {
            out.push(v);
            i += 3;
        } else {
            out.push(if b[i] == b'+' { b' ' } else { b[i] });
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn handle_packet(state: &Arc<AppState>, session: &Arc<Session>, packet: &str) {
    if packet.starts_with('2') {
        session.send("3".into()).await;
    } else if let Some(data) = packet.strip_prefix("42") {
        match serde_json::from_str::<Value>(data) {
            Ok(v) => {
                let arr = v.as_array();
                let name = arr.and_then(|a| a.first()?.as_str()).unwrap_or("");
                let args = arr
                    .map(|a| a[1.min(a.len())..].to_vec())
                    .unwrap_or_default();
                handle_event(state, session, name, args).await;
            }
            Err(e) => tracing::warn!(packet = data, err = %e, "bad sio event"),
        }
    } else if !matches!(packet, "" | "5" | "4" | "40") {
        tracing::debug!(packet, "unhandled packet");
    }
}

fn arg_id(arg: &Value) -> Option<i64> {
    arg.get("id")?
        .as_i64()
        .or_else(|| arg.get("id")?.as_str()?.parse().ok())
}

async fn lookup_btn(state: &Arc<AppState>, args: &[Value]) -> Option<(i64, pulpit_db::ButtonRow)> {
    let id = arg_id(args.first()?)?;
    if let Some(btn) = state.backend.try_get_button_meta_cached(id) {
        return Some((id, btn));
    }
    let b = state.backend.clone();
    let btn = tokio::task::spawn_blocking(move || b.get_button_meta(id))
        .await
        .map_err(|e| tracing::error!(id, error = %e, "button lookup panicked"))
        .ok()
        .flatten()?;
    Some((id, btn))
}

#[derive(Default)]
struct CollectSink(Vec<(&'static str, String)>);

impl pulpit_actions::EventSink for CollectSink {
    fn change_board(&mut self, id: i64) {
        self.0
            .push(("change_board", format!(r#"{{"boardId":{id}}}"#)));
    }
    fn app_value(&mut self, k: &str, v: &str) {
        let p = json!({ "app": "APP_CUSTOM_VALUE", "data": { k: v } }).to_string();
        self.0.push(("app_status_update", p));
    }
    fn third_party_value(&mut self, k: &str, v: &str) {
        let p = json!({ "app": "THIRD_PARTY_APP", "data": { k: v } }).to_string();
        self.0.push(("app_status_update", p));
    }
}

async fn handle_event(state: &Arc<AppState>, session: &Arc<Session>, name: &str, args: Vec<Value>) {
    match name {
        "get_version" => {
            state
                .hub
                .broadcast("get_version", Some(crate::LEGACY_VERSION_PACKET))
                .await;
        }
        "get_shortcuts" => {
            let (b, is_pro) = (state.backend.clone(), session.is_pro);
            let boards = tokio::task::spawn_blocking(move || {
                boards_payload(
                    &b.get_boards(),
                    &b.all_buttons_by_board(),
                    &Mapper::new(),
                    is_pro,
                )
            })
            .await
            .unwrap_or_else(|e| {
                tracing::error!(error = %e, "boards read panicked");
                vec![]
            });
            let p = serde_json::to_string(&boards).unwrap_or_else(|_| "[]".into());
            session.send(event_packet("get_shortcuts", Some(&p))).await;
        }
        "exec_shortcut" => {
            let Some((id, btn)) = lookup_btn(state, &args).await else {
                return;
            };
            let tap = args[0]
                .get("isTapStart")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if btn.kind == "key" {
                if tap {
                    session.hold_key(btn.clone()).await
                } else {
                    session.key_released(id).await
                }
            }
            tracing::info!(id, kind = %btn.kind, "exec_shortcut");
            let (backend, hub) = (state.backend.clone(), state.hub.clone());
            tokio::spawn(async move {
                let Ok(sink) = tokio::task::spawn_blocking(move || {
                    let mut sink = CollectSink::default();
                    backend.exec(btn, tap, &mut sink);
                    sink
                })
                .await
                else {
                    return;
                };
                for (ev, p) in sink.0 {
                    hub.broadcast(ev, Some(&p)).await;
                }
            });
        }
        "exec_slider" => {
            let Some((id, btn)) = lookup_btn(state, &args).await else {
                return;
            };
            let val = args[0].get("value").and_then(Value::as_f64).unwrap_or(0.0);
            let b = state.backend.clone();
            state.hub.slides().submit(id, move || b.slider(btn, val));
        }
        "client_capabilities" => {
            let caps = args.first().map(ToString::to_string).unwrap_or_default();
            tracing::info!(session = %session.sid, %caps, "client capabilities");
        }
        other => tracing::debug!(event = other, "unhandled client event"),
    }
}

/// Reject DNS-rebinding `Host`s and cross-origin browser `Origin` headers (shared with v2).
pub fn origin_host_allowed(headers: &HeaderMap) -> bool {
    let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    if !host_is_direct(host) {
        return false;
    }
    match headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        None => true,
        Some(o) => origin_authority(o).is_some_and(|a| a.eq_ignore_ascii_case(host)),
    }
}

fn host_is_direct(host: &str) -> bool {
    let bare = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or(rest)
    } else {
        match host.rsplit_once(':') {
            Some((h, port)) if !port.is_empty() && port.parse::<u16>().is_ok() => h,
            _ => host,
        }
    };
    bare.parse::<std::net::IpAddr>().is_ok() || bare.eq_ignore_ascii_case("localhost")
}

fn origin_authority(origin: &str) -> Option<&str> {
    let rest = origin.split_once("://")?.1;
    Some(&rest[..rest.find('/').unwrap_or(rest.len())])
}

async fn ws_loop(state: Arc<AppState>, socket: WebSocket, q: HashMap<String, String>) {
    let (mut tx, mut rx) = socket.split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<WsOut>();
    let session = match q.get("sid") {
        Some(sid) => match state.hub.get(sid).await {
            Some(s) => {
                s.upgrade_to_ws(out_tx.clone()).await;
                s
            }
            None => {
                tracing::warn!(sid, "ws upgrade for unknown sid");
                return;
            }
        },
        None => {
            let s = state.hub.create(state.backend.clone(), is_pro(&q)).await;
            s.upgrade_to_ws(out_tx.clone()).await;
            s.send(open_packet(&s.sid)).await;
            s.send("40".into()).await;
            s
        }
    };
    let sid = session.sid.clone();
    let pump = tokio::spawn(async move {
        while let Some(WsOut::Packet(p)) = out_rx.recv().await {
            if tx.send(Message::Text(p)).await.is_err() {
                break;
            }
        }
    });
    while let Some(Ok(msg)) = rx.next().await {
        if let Message::Text(text) = msg {
            session.touch().await;
            match text.as_str() {
                "2probe" => {
                    let _ = out_tx.send(WsOut::Packet("3probe".into()));
                }
                "5" => {}
                other => handle_packet(&state, &session, other).await,
            }
        }
    }
    pump.abort();
    state.hub.remove(&sid).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    #[test]
    fn decoding_arg_id_and_origin_guard() {
        let post = [
            ("d=42%5B%5D", "42[]"),
            ("d=a+b", "a b"),
            (r#"42["e","a+b"]"#, r#"42["e","a+b"]"#),
            ("42%+5", "42%+5"),
        ];
        assert!(post.iter().all(|(i, o)| decode_post_body(i) == *o));
        let url = [
            ("%41%42c", "ABc"),
            ("%7B%22a%22%3A1%7D", r#"{"a":1}"#),
            ("%zz1", "%zz1"),
            ("ab%4", "ab%4"),
            ("ab%", "ab%"),
            ("%C5%BC", "\u{17c}"),
            ("%FF", "\u{fffd}"),
            ("", ""),
        ];
        assert!(url.iter().all(|(i, o)| urldecode(i) == *o));
        let ids = [
            (r#"{"id":7}"#, Some(7)),
            (r#"{"id":"42"}"#, Some(42)),
            (r#"{"id":"x"}"#, None),
            (r#"{"id":1.5}"#, None),
            (r#"{"id":null}"#, None),
            ("{}", None),
            ("7", None),
        ];
        assert!(ids
            .iter()
            .all(|(s, w)| arg_id(&serde_json::from_str(s).unwrap()) == *w));
        let ok = "192.168.1.5 192.168.1.5:8611 127.0.0.1:1 localhost LOCALHOST:8611 [::1]:8611 [fe80::1]";
        let bad = "evil.example evil.example:8611 localhost.evil.example 192.168.1.5.nip.io [evil]:80 1.2.3.4:notaport ::1";
        assert!(ok.split_whitespace().all(host_is_direct));
        assert!(!host_is_direct("") && bad.split_whitespace().all(|h| !host_is_direct(h)));
        assert_eq!(
            origin_authority("http://1.2.3.4:8611"),
            Some("1.2.3.4:8611")
        );
        assert_eq!(origin_authority("https://a.b/path?q"), Some("a.b"));
        assert_eq!(
            (origin_authority("null"), origin_authority("file://")),
            (None, Some(""))
        );
        for row in [
            "10.0.0.2:8611||1",
            "||0",
            "attacker.example:8611||0",
            "10.0.0.2:8611|http://10.0.0.2:8611|1",
            "LOCALHOST:8611|http://localhost:8611|1",
            "10.0.0.2:8611|http://evil.example|0",
            "10.0.0.2:8611|http://10.0.0.2:9999|0",
            "10.0.0.2:8611|null|0",
        ] {
            let p: Vec<_> = row.split('|').collect();
            let mut h = HeaderMap::new();
            if !p[0].is_empty() {
                h.insert(header::HOST, p[0].parse().unwrap());
            }
            if !p[1].is_empty() {
                h.insert(header::ORIGIN, p[1].parse().unwrap());
            }
            assert_eq!(origin_host_allowed(&h), p[2] == "1", "{row}");
        }
    }

    #[test]
    fn backend_defaults_derive_board_names_and_dims_from_the_full_reads() {
        // Fakes that only implement the two original reads keep working.
        #[derive(Default)]
        struct Rows(StdMutex<Vec<pulpit_db::BoardRow>>);
        impl Backend for Rows {
            fn get_boards(&self) -> Vec<pulpit_db::BoardRow> {
                self.0.lock().unwrap().clone()
            }
            fn get_board(&self, id: i64) -> Option<pulpit_db::BoardRow> {
                self.0.lock().unwrap().iter().find(|b| b.id == id).cloned()
            }
        }
        let rows = Rows(StdMutex::new(vec![
            pulpit_db::BoardRow {
                id: 1,
                name: "Stream".into(),
                width: 6,
                height: 4,
                ..Default::default()
            },
            pulpit_db::BoardRow {
                id: 2,
                width: 3,
                height: 2,
                ..Default::default()
            },
        ]));
        assert_eq!(
            Backend::get_board_names(&rows),
            HashMap::from([(1, "Stream".to_string()), (2, String::new())])
        );
        assert_eq!(Backend::get_board_dims(&rows, 1), Some((6, 4)));
        assert_eq!(Backend::get_board_dims(&rows, 2), Some((3, 2)));
        assert_eq!(Backend::get_board_dims(&rows, 9), None);
    }

    #[derive(Default)]
    struct Rec {
        execs: StdMutex<Vec<(i64, bool)>>,
        sliders: StdMutex<Vec<(i64, f64)>>,
        meta: StdMutex<Vec<i64>>,
    }

    impl Backend for Rec {
        fn get_button(&self, _: i64) -> Option<pulpit_db::ButtonRow> {
            panic!("use meta");
        }
        fn get_button_meta(&self, id: i64) -> Option<pulpit_db::ButtonRow> {
            self.meta.lock().unwrap().push(id);
            let k = match id {
                10 => "url",
                11 => "key",
                12 => "board",
                _ => return None,
            };
            Some(pulpit_db::ButtonRow {
                id,
                board_id: 1,
                kind: k.into(),
                ..Default::default()
            })
        }
        fn exec(
            &self,
            b: pulpit_db::ButtonRow,
            tap: bool,
            sink: &mut dyn pulpit_actions::EventSink,
        ) {
            self.execs.lock().unwrap().push((b.id, tap));
            if b.id == 12 {
                sink.change_board(2);
                sink.app_value("k", "v");
                sink.third_party_value("tp", "1");
            }
        }
        fn slider(&self, b: pulpit_db::ButtonRow, v: f64) {
            self.sliders.lock().unwrap().push((b.id, v));
        }
    }

    async fn fixture() -> (Arc<AppState>, Arc<Session>, Arc<Rec>) {
        let rec = Arc::new(Rec::default());
        let st = Arc::new(AppState {
            hub: Arc::new(Hub::new()),
            backend: rec.clone(),
        });
        let s = st.hub.create(rec.clone(), false).await;
        (st, s, rec)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn packet_sink_held_keys_unknown_ids_and_sliders() {
        let (st, s, rec) = fixture().await;
        for p in [
            "2",
            "5",
            "40",
            "4",
            "41",
            "9x",
            "",
            "42{bad",
            r#"42["x",{}]"#,
            "42{}",
            r#"42["client_capabilities",{"t":1}]"#,
        ] {
            handle_packet(&st, &s, p).await;
        }
        assert!(s.poll(1).await == "3" && rec.execs.lock().unwrap().is_empty());

        handle_packet(&st, &s, r#"42["exec_shortcut",{"id":"12"}]"#).await;
        let mut got = Vec::new();
        for _ in 0..400 {
            let b = s.poll(1).await;
            if !b.is_empty() {
                got.extend(b.split('\u{1e}').map(str::to_string));
            }
            if got.len() >= 3 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert_eq!(*rec.execs.lock().unwrap(), [(12, false)]);
        assert_eq!(
            got,
            [
                r#"42["change_board",{"boardId":2}]"#,
                r#"42["app_status_update",{"app":"APP_CUSTOM_VALUE","data":{"k":"v"}}]"#,
                r#"42["app_status_update",{"app":"THIRD_PARTY_APP","data":{"tp":"1"}}]"#,
            ]
        );

        let (st, s, rec) = fixture().await;
        for p in [
            r#"42["exec_shortcut"]"#,
            r#"42["exec_shortcut",{"id":"nope"}]"#,
            r#"42["exec_shortcut",{"id":999}]"#,
        ] {
            handle_packet(&st, &s, p).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        assert!(rec.execs.lock().unwrap().is_empty() && *rec.meta.lock().unwrap() == [999]);

        let k1 = r#"42["exec_shortcut",{"id":11,"isTapStart":true}]"#;
        let k0 = r#"42["exec_shortcut",{"id":11,"isTapStart":false}]"#;
        let u1 = r#"42["exec_shortcut",{"id":10,"isTapStart":true}]"#;
        type Case<'a> = (&'a [&'a str], &'a [(i64, bool)]);
        let cases: &[Case] = &[
            (&[k1], &[(11, true), (11, false)]),
            (&[k1, k0], &[(11, true), (11, false)]),
            (&[u1], &[(10, true)]),
        ];
        for &(pkts, want) in cases {
            let (st, s, rec) = fixture().await;
            for p in pkts {
                handle_packet(&st, &s, p).await;
            }
            for _ in 0..400 {
                if rec.execs.lock().unwrap().len() == pkts.len() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            st.hub.remove(&s.sid).await;
            assert_eq!(*rec.execs.lock().unwrap(), want);
        }

        let (st, s, rec) = fixture().await;
        for p in [
            r#"42["exec_slider",{"id":10,"value":0.75}]"#,
            r#"42["exec_slider",{"id":"10"}]"#,
            r#"42["exec_slider",{"id":404,"value":1}]"#,
            r#"42["exec_slider",{}]"#,
        ] {
            handle_packet(&st, &s, p).await;
            for _ in 0..400 {
                if st.hub.slides().is_idle() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
        }
        assert_eq!(*rec.sliders.lock().unwrap(), [(10, 0.75), (10, 0.0)]);
    }
}
