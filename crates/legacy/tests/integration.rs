//! End-to-end legacy protocol tests: polling, websocket, origin guard, and editor broadcasts.

use std::io::{Read, Write};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use pulpit_actions::EventSink;
use pulpit_db::{BoardRow, ButtonRow};
use pulpit_legacy::{hub::WsOut, router, AppState, Backend, EditorBroadcaster, Hub};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};

#[derive(Default)]
struct Mock {
    execs: Mutex<Vec<(i64, bool)>>,
    sliders: Mutex<Vec<(i64, f64)>>,
    img_execs: Mutex<Vec<i64>>,
}

fn btn(id: i64, kind: &str, cmd: &str, y: i64) -> ButtonRow {
    ButtonRow {
        id,
        board_id: 1,
        kind: kind.into(),
        command: Some(cmd.into()),
        title: Some("Example".into()),
        mode: "button".into(),
        x: Some(0),
        y: Some(y),
        w: 1,
        h: 1,
        ..Default::default()
    }
}

fn brd(id: i64, name: &str) -> BoardRow {
    BoardRow {
        id,
        name: name.into(),
        background: "#2c3e50".into(),
        layout: 6,
        kind: "buttons".into(),
        width: 4,
        height: 3,
        converted: 1,
        ..Default::default()
    }
}

impl Backend for Mock {
    fn get_boards(&self) -> Vec<BoardRow> {
        vec![brd(1, "My Board"), brd(2, "Empty")]
    }
    fn get_board(&self, id: i64) -> Option<BoardRow> {
        (id == 1).then(|| brd(1, "My Board"))
    }
    fn get_buttons_by_board(&self, id: i64) -> Vec<ButtonRow> {
        if id == 1 {
            vec![btn(10, "url", "https://x.co", 0)]
        } else {
            vec![]
        }
    }
    fn get_button(&self, id: i64) -> Option<ButtonRow> {
        match id {
            10 => Some(btn(10, "url", "https://x.co", 0)),
            11 => Some(btn(11, "key", "A", 1)),
            _ => None,
        }
    }
    fn get_button_meta(&self, id: i64) -> Option<ButtonRow> {
        let mut r = self.get_button(id)?;
        (r.img, r.img2) = (Some(String::new()), Some(String::new()));
        Some(r)
    }
    fn exec(&self, b: ButtonRow, tap: bool, _: &mut dyn EventSink) {
        if b.img.as_deref().is_some_and(|i| !i.is_empty()) {
            self.img_execs.lock().unwrap().push(b.id);
        }
        self.execs.lock().unwrap().push((b.id, tap));
    }
    fn slider(&self, b: ButtonRow, v: f64) {
        self.sliders.lock().unwrap().push((b.id, v));
    }
}

fn req(addr: SocketAddr, m: &str, path: &str, body: &str, ex: &str) -> (u16, String) {
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    let n = body.len();
    let r = format!("{m} {path} HTTP/1.1\r\nHost: {addr}\r\n{ex}Content-Length: {n}\r\nConnection: close\r\n\r\n{body}");
    s.write_all(r.as_bytes()).unwrap();
    let mut buf = String::new();
    let _ = s.read_to_string(&mut buf);
    let st = buf
        .split_whitespace()
        .nth(1)
        .and_then(|x| x.parse().ok())
        .unwrap_or(0);
    let b = buf
        .split_once("\r\n\r\n")
        .map_or_else(String::new, |(_, x)| x.into());
    (st, b)
}

fn wait(mut ok: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(3);
    while !ok() {
        assert!(Instant::now() < end, "timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn ev_json(pkt: &str, ev: &str) -> serde_json::Value {
    let pfx = format!(r#"42["{ev}","#);
    serde_json::from_str(pkt.strip_prefix(&pfx).unwrap().strip_suffix(']').unwrap()).unwrap()
}

async fn recv<S>(ws: &mut S) -> String
where
    S: StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let m = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    m.to_text().unwrap().into()
}

#[tokio::test(flavor = "multi_thread")]
async fn end_to_end_polling_ws_origin_and_editor_broadcasts() {
    let (hub, b) = (Arc::new(Hub::new()), Arc::new(Mock::default()));
    let st = Arc::new(AppState {
        hub: hub.clone(),
        backend: b.clone(),
    });
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, router(st)).await.unwrap() });
    let bc = EditorBroadcaster::new(hub.clone(), b.clone());

    let (code, body) = req(addr, "GET", "/", "", "");
    assert!(code == 200 && body.contains("Pulpit server is live"));

    // editor broadcasts (unknown board, refresh_board, sync_boards)
    let s = hub.create(b.clone(), false).await;
    bc.refresh_board(99).await;
    assert_eq!(s.poll(1).await, "");
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    s.upgrade_to_ws(tx).await;
    bc.refresh_board(1).await;
    let Some(WsOut::Packet(pkt)) = rx.recv().await else {
        panic!("missing")
    };
    let p = ev_json(&pkt, "refresh_board");
    assert!(p["basic"]["width"] == 4 && p["pro"]["width"] == 4);
    assert!(p["basic"]["shortcuts"].as_array().unwrap().len() >= 12);
    assert_eq!(
        p["pro"]["shortcuts"][0]["id"],
        p["basic"]["shortcuts"][0]["id"]
    );
    bc.sync_boards().await;
    let Some(WsOut::Packet(pkt)) = rx.recv().await else {
        panic!("missing")
    };
    let p = ev_json(&pkt, "get_shortcuts");
    for rm in ["basic", "pro"] {
        let a = p[rm].as_array().unwrap();
        assert!(a.len() == 2 && a[0]["name"] == "My Board" && a[1]["name"] == "Empty");
    }

    // polling flow + broadcast + imageless meta dispatch + malformed bodies
    let p0 = "/socket.io/?EIO=3&transport=polling&t=1";
    let (st, open) = req(addr, "GET", p0, "", "");
    assert!(st == 200 && open.starts_with("0{"));
    let ov: serde_json::Value = serde_json::from_str(&open[1..]).unwrap();
    assert_eq!(ov["upgrades"], serde_json::json!(["websocket"]));
    let sid = ov["sid"].as_str().unwrap().to_string();
    let get = |t: u8| {
        req(
            addr,
            "GET",
            &format!("/socket.io/?EIO=3&transport=polling&t={t}&sid={sid}"),
            "",
            "",
        )
    };
    let post = |t: u8, d: &str| {
        req(
            addr,
            "POST",
            &format!("/socket.io/?EIO=3&transport=polling&t={t}&sid={sid}"),
            d,
            "",
        )
    };
    assert_eq!(get(2), (200, "40".into()));

    bc.refresh_board(1).await;
    assert!(get(3).1.starts_with(r#"42["refresh_board","#));

    assert_eq!(post(4, r#"42["get_shortcuts"]"#).0, 200);
    let (st, pkts) = get(5);
    let boards = ev_json(&pkts, "get_shortcuts");
    let sc = boards[0]["shortcuts"].as_array().unwrap();
    assert!(st == 200 && boards.as_array().unwrap().len() == 2 && boards[0]["staggered"] == true);
    assert!(boards[0]["width"] == 4 && sc.iter().any(|x| x["id"] == 10));
    assert!(sc.iter().any(|x| x["id"].is_null()));

    assert_eq!(
        post(6, r#"42["exec_shortcut",{"id":10,"isTapStart":false}]"#).0,
        200
    );
    wait(|| *b.execs.lock().unwrap() == [(10, false)]);
    assert_eq!(post(7, r#"42["get_version"]"#).0, 200);
    assert_eq!(get(8).1, r#"42["get_version",{"version":"1.6.0"}]"#);
    assert_eq!(post(9, r#"42["exec_slider",{"id":10,"value":0.5}]"#).0, 200);
    wait(|| *b.sliders.lock().unwrap() == [(10, 0.5)]);
    assert!(b.img_execs.lock().unwrap().is_empty());

    let bads = [
        "9",
        "4",
        "42",
        "42[bad",
        r#"42["exec_shortcut",{"id":"NaN"}]"#,
        "\u{1e}",
        "\u{1e}2\u{1e}42[bad\u{1e}",
    ];
    assert!(bads.iter().all(|x| post(10, x).0 == 200) && post(11, "2").0 == 200);
    assert!(get(12).1.split('\u{1e}').all(|p| p == "3"));

    // origin/host guard
    assert_eq!(
        req(addr, "GET", p0, "", "Origin: http://evil.example\r\n").0,
        403
    );
    assert_eq!(
        req(addr, "GET", p0, "", &format!("Origin: http://{addr}\r\n")).0,
        200
    );
    let mut raw = std::net::TcpStream::connect(addr).unwrap();
    let rb = b"GET /socket.io/?EIO=3&transport=polling&t=3 HTTP/1.1\r\nHost: evil.example\r\nConnection: close\r\n\r\n";
    raw.write_all(rb).unwrap();
    let mut resp = String::new();
    let _ = raw.read_to_string(&mut resp);
    assert!(resp.starts_with("HTTP/1.1 403"));
    let mut r = format!("ws://{addr}/socket.io/?EIO=3&transport=websocket")
        .into_client_request()
        .unwrap();
    r.headers_mut()
        .insert("Origin", "http://evil.example".parse().unwrap());
    assert!(tokio_tungstenite::connect_async(r).await.is_err());

    // direct websocket + key release on drop + upgrade from polling
    let url =
        format!("ws://{addr}/socket.io/?EIO=3&transport=websocket&access_key=DCKBRD_PRO_1_3_0");
    let (mut ws, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    assert!(recv(&mut ws).await.starts_with("0{") && recv(&mut ws).await == "40");
    let ver = r#"42["get_version",{"version":"1.6.0"}]"#;
    for (s, w) in [
        ("2probe", "3probe"),
        ("5", ""),
        ("2", "3"),
        (r#"42["get_version"]"#, ver),
    ] {
        ws.send(Message::Text(s.into())).await.unwrap();
        if !w.is_empty() {
            assert_eq!(recv(&mut ws).await, w);
        }
    }
    let down = r#"42["exec_shortcut",{"id":11,"isTapStart":true}]"#;
    ws.send(Message::Text(down.into())).await.unwrap();
    wait(|| b.execs.lock().unwrap().contains(&(11, true)));
    drop(ws);
    wait(|| b.execs.lock().unwrap().contains(&(11, false)));

    let (_, open2) = req(addr, "GET", p0, "", "");
    let sid2 = serde_json::from_str::<serde_json::Value>(&open2[1..]).unwrap()["sid"]
        .as_str()
        .unwrap()
        .to_string();
    let up = format!("ws://{addr}/socket.io/?EIO=3&transport=websocket&sid={sid2}");
    let (mut ws, _) = tokio_tungstenite::connect_async(up).await.unwrap();
    assert_eq!(recv(&mut ws).await, "40");
    ws.send(Message::Text("2probe".into())).await.unwrap();
    assert_eq!(recv(&mut ws).await, "3probe");
}
