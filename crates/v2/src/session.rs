//! Authenticated WebSocket session: handshake, welcome/syncs, interactions, holds, keepalive.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use pulpit_actions::EventSink;
use pulpit_db::ButtonRow;
use pulpit_proto::*;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::devices::{PairError, Pairing};
use crate::hub::{V2Hub, V2Session};
use crate::service::{Auth, V2State};
use crate::state::{ext_channel, StateEngine};

const QUEUE_CAP: usize = 256;
const DEVICE_NAME_MAX_CHARS: usize = 64;

pub enum WsOut {
    Text(String),
    Pong(Vec<u8>),
    Close,
}

#[derive(PartialEq)]
enum End {
    Closed,
    Fatal,
    Cancelled,
}

fn send_err(session: &V2Session, ack: Option<&str>, code: &str, msg: &str) {
    session.send_frame(&Frame {
        v: PROTOCOL_VERSION,
        id: None,
        ack: ack.map(str::to_string),
        kind: TYPE_ERROR.into(),
        payload: Some(json!({"code": code, "message": msg})),
    });
}

fn fail(session: &V2Session, ack: Option<&str>, code: &str, msg: &str) -> End {
    send_err(session, ack, code, msg);
    End::Fatal
}

pub(super) async fn run(state: Arc<V2State>, socket: WebSocket, auth: Auth) {
    let (mut sink, mut stream) = socket.split();
    let (out_tx, mut out_rx) = mpsc::channel::<WsOut>(QUEUE_CAP);
    let session = state.hub.create(out_tx.clone());
    tracing::info!(session = session.id, "v2 session open");

    let ping_iv = state.config.ping_interval;
    session.set_pump(tokio::spawn(async move {
        let mut ping = tokio::time::interval(ping_iv);
        ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ping.tick().await;
        loop {
            tokio::select! {
                msg = out_rx.recv() => match msg {
                    Some(WsOut::Text(t)) => if sink.send(Message::Text(t)).await.is_err() { break; }
                    Some(WsOut::Pong(p)) => if sink.send(Message::Pong(p)).await.is_err() { break; }
                    Some(WsOut::Close) => { let _ = sink.send(Message::Close(None)).await; break; }
                    None => break,
                },
                _ = ping.tick() => if sink.send(Message::Ping(Vec::new())).await.is_err() { break; },
            }
        }
    }));

    let mut cancelled = session.cancelled();
    let outcome = tokio::select! {
        outcome = run_session(&state, &session, &mut stream, &out_tx, auth) => outcome,
        _ = cancelled.wait_for(|v| *v) => End::Cancelled,
    };
    session.abort_holds();
    release_held_keys(&state, &session).await;
    if outcome != End::Closed {
        let _ = out_tx.try_send(WsOut::Close);
        session.finish_pump(Duration::from_millis(500)).await;
    } else {
        session.abort_pump();
    }
    state.hub.remove(session.id);
    tracing::info!(session = session.id, "v2 session closed");
}

async fn run_session(
    state: &Arc<V2State>,
    session: &Arc<V2Session>,
    stream: &mut futures_util::stream::SplitStream<WebSocket>,
    out_tx: &mpsc::Sender<WsOut>,
    auth: Auth,
) -> End {
    let frame = match tokio::time::timeout(state.config.hello_timeout, next_text(stream)).await {
        Ok(Some(Ok(f))) => f,
        Ok(Some(Err(_))) => return fail(session, None, error_code::BAD_FRAME, "hello payload"),
        Ok(None) => return End::Closed,
        Err(_) => return fail(session, None, error_code::BAD_FRAME, "hello timeout"),
    };
    session.touch();
    let ack = frame.id.as_deref();
    let Ok(hello) = serde_json::from_value::<Hello>(frame.payload.clone().unwrap_or(Value::Null))
    else {
        return fail(session, ack, error_code::BAD_FRAME, "hello payload");
    };
    if frame.kind != TYPE_HELLO || frame.ack.is_some() {
        return fail(session, ack, error_code::BAD_FRAME, "expected hello");
    }
    if version_lt(&hello.version, &state.config.min_client) {
        let msg = format!("client {} < min {}", hello.version, state.config.min_client);
        tracing::info!(session = session.id, client = %hello.client, version = %hello.version, "outdated client");
        return fail(session, ack, error_code::OUTDATED_CLIENT, &msg);
    }

    let mut issued_token = None;
    let device = match auth {
        Auth::Device(dev) => {
            let touched = match sanitize_device_name(hello.name.as_deref()) {
                Some(n) if n != dev.name => state.devices.rename(&dev.id, &n),
                _ => state.devices.touch(&dev.id),
            };
            let Some(dev) = touched else {
                return fail(
                    session,
                    ack,
                    error_code::UNAUTHORIZED,
                    "device no longer trusted",
                );
            };
            dev
        }
        Auth::Pair(code) => match state.pairing.consume(&code) {
            Ok(()) => {
                let name =
                    sanitize_device_name(hello.name.as_deref()).unwrap_or_else(|| "Device".into());
                if !approve_pairing(&state.pairing, &name, &code).await {
                    tracing::warn!(session = session.id, %name, "pairing denied on the desktop");
                    return fail(
                        session,
                        ack,
                        error_code::PAIR_EXPIRED,
                        "pairing was not approved on the desktop in time",
                    );
                }
                tracing::info!(session = session.id, %name, "pairing approved on the desktop");
                let (dev, tok) = state.devices.create(&name);
                issued_token = Some(tok);
                dev
            }
            Err(PairError::Expired) => {
                return fail(
                    session,
                    ack,
                    error_code::PAIR_EXPIRED,
                    "pairing code expired",
                );
            }
            Err(PairError::Invalid) => {
                return fail(
                    session,
                    ack,
                    error_code::PAIR_INVALID,
                    "unknown pairing code",
                );
            }
        },
    };
    session.set_device(device.clone());
    tracing::info!(session = session.id, device = %device.name, client = %hello.client, version = %hello.version, "v2 client authenticated");
    if !hello.capabilities.is_empty() {
        tracing::info!(session = session.id, capabilities = ?hello.capabilities, "client capabilities");
    }

    state.hub.attach(session);
    let (boards_sync, generation) = state.boards_snapshot().await;
    let welcome = Welcome {
        protocol: PROTOCOL_VERSION,
        desktop_version: state.config.desktop_version.clone(),
        min_client: state.config.min_client.clone(),
        generation,
        device: Device {
            id: device.id,
            name: device.name,
        },
        channels: state.engine.catalog(),
        token: issued_token,
        capabilities: SERVER_CAPABILITIES.iter().map(|s| s.to_string()).collect(),
    };
    session.send_frame(&Frame {
        v: PROTOCOL_VERSION,
        id: None,
        ack: frame.id.clone(),
        kind: TYPE_WELCOME.into(),
        payload: Some(serde_json::to_value(&welcome).unwrap_or(Value::Null)),
    });
    session.send_frame(&boards_sync);
    session.send_frame(&Frame::push_typed(
        TYPE_STATE_SYNC,
        &state.engine.snapshot(),
    ));
    session.set_welcomed();

    while let Some(msg) = stream.next().await {
        match msg {
            Ok(Message::Text(text)) => {
                session.touch();
                if text.len() > MAX_FRAME_BYTES {
                    return fail(session, None, error_code::TOO_LARGE, "frame over 1 MiB");
                }
                match serde_json::from_str::<Frame>(&text) {
                    Ok(f) => handle_frame(state, session, f).await,
                    Err(e) => {
                        tracing::debug!(session = session.id, error = %e, "bad v2 frame");
                        send_err(session, None, error_code::BAD_FRAME, &e.to_string());
                    }
                }
            }
            Ok(Message::Ping(p)) => {
                session.touch();
                let _ = out_tx.try_send(WsOut::Pong(p));
            }
            Ok(Message::Pong(_)) => session.touch(),
            Ok(Message::Close(_)) | Err(_) => return End::Closed,
            Ok(_) => {}
        }
    }
    End::Closed
}

async fn next_text(
    stream: &mut futures_util::stream::SplitStream<WebSocket>,
) -> Option<Result<Frame, serde_json::Error>> {
    while let Some(msg) = stream.next().await {
        match msg {
            Ok(Message::Text(text)) => return Some(serde_json::from_str(&text)),
            Ok(_) => {}
            Err(_) => return None,
        }
    }
    None
}

async fn approve_pairing(pairing: &Arc<Pairing>, name: &str, code: &str) -> bool {
    if pairing.take_pre_approved(code) {
        return true;
    }
    let (wait, name, pairing) = (pairing.ttl(), name.to_string(), pairing.clone());
    let task = tokio::task::spawn_blocking(move || pairing.ask_trust(&name));
    matches!(tokio::time::timeout(wait, task).await, Ok(Ok(true)))
}

async fn handle_frame(state: &Arc<V2State>, session: &Arc<V2Session>, frame: Frame) {
    if frame.ack.is_some() {
        tracing::debug!(session = session.id, type = %frame.kind, "unexpected ack from client");
        return;
    }
    match (frame.kind.as_str(), frame.id.is_some()) {
        (TYPE_INTERACTION, true) => handle_interaction(state, session, frame).await,
        (_, true) => {
            send_err(
                session,
                frame.id.as_deref(),
                error_code::UNKNOWN_TYPE,
                "unsupported request type",
            );
        }
        _ => tracing::debug!(session = session.id, type = %frame.kind, "ignored v2 frame"),
    }
}

async fn handle_interaction(state: &Arc<V2State>, session: &Arc<V2Session>, frame: Frame) {
    let ack = frame.id.as_deref();
    let payload: InteractionPayload =
        match serde_json::from_value(frame.payload.clone().unwrap_or(Value::Null)) {
            Ok(p) => p,
            Err(e) => return send_err(session, ack, error_code::BAD_FRAME, &e.to_string()),
        };
    let (tile, board) = (payload.tile, payload.board);
    let button = if let Some(cached) = state.backend.try_get_button_meta_cached(tile) {
        (cached.board_id == board).then_some(cached)
    } else {
        let backend = state.backend.clone();
        match tokio::task::spawn_blocking(move || {
            backend
                .get_button_meta(tile)
                .filter(|b| b.board_id == board)
        })
        .await
        {
            Ok(b) => b,
            Err(e) => {
                tracing::error!(session = session.id, tile, error = %e, "tile lookup panicked");
                None
            }
        }
    };
    let Some(button) = button else {
        return send_err(
            session,
            ack,
            error_code::UNKNOWN_TILE,
            "no such tile on that board",
        );
    };
    if !crate::boards::allowed_interactions(&button).contains(&payload.interaction) {
        return send_err(
            session,
            ack,
            error_code::UNSUPPORTED_INTERACTION,
            "gesture not declared for this tile",
        );
    }

    let ack_ok = || {
        session.send_frame(&Frame {
            v: PROTOCOL_VERSION,
            id: None,
            ack: Some(frame.id.clone().unwrap_or_default()),
            kind: frame.kind.clone(),
            payload: Some(serde_json::to_value(Ack {}).unwrap_or(Value::Null)),
        });
    };
    let parse_opts = |b: &ButtonRow| -> Value {
        serde_json::from_str(b.options.as_deref().unwrap_or("")).unwrap_or(Value::Null)
    };

    match payload.interaction {
        Interaction::Tap => {
            ack_ok();
            spawn_exec(state, button, ExecMode::Phase(false));
        }
        Interaction::PressStart => {
            ack_ok();
            spawn_exec(state, button.clone(), ExecMode::Phase(true));
            if button.kind == "key" {
                session.key_pressed(payload.tile, button.clone());
            }
            if let Some((d, i)) = crate::boards::hold_repeat_config(&parse_opts(&button)) {
                start_hold(state, session.clone(), button, d, i);
            }
        }
        Interaction::PressEnd => {
            session.stop_hold(payload.tile);
            session.key_released(payload.tile);
            ack_ok();
            spawn_exec(state, button, ExecMode::Phase(false));
        }
        Interaction::Slide => {
            ack_ok();
            let (value, backend) = (payload.args.value.unwrap_or(0.0), state.backend.clone());
            state
                .hub
                .slides()
                .submit(button.id, move || backend.slider(button, value));
        }
        Interaction::LongPress
        | Interaction::DoubleTap
        | Interaction::SwipeLeft
        | Interaction::SwipeRight => {
            ack_ok();
            let mut target = button;
            let gesture = match payload.interaction {
                Interaction::LongPress => "long-press",
                Interaction::DoubleTap => "double-tap",
                Interaction::SwipeLeft => "swipe-left",
                _ => "swipe-right",
            };
            let params = parse_opts(&target);
            if gesture == "double-tap" {
                if let Some(reset) = crate::boards::slider_reset_value(
                    &target.kind,
                    target.command.as_deref(),
                    &params,
                ) {
                    let backend = state.backend.clone();
                    state
                        .hub
                        .slides()
                        .submit(target.id, move || backend.slider(target, reset));
                    return;
                }
            }
            if let Some((kind, cmd)) = crate::boards::gesture_action_override(&params, gesture) {
                target.kind = kind;
                if let Some(cmd) = cmd {
                    target.command = Some(cmd);
                }
            }
            spawn_exec(state, target, ExecMode::Gesture(gesture.into()));
        }
        Interaction::Wheel | Interaction::Drag | Interaction::Other => {
            send_err(
                session,
                ack,
                error_code::UNSUPPORTED_INTERACTION,
                "gesture not declared for this tile",
            );
        }
    }
}

enum ExecMode {
    Phase(bool),
    Gesture(String),
}

fn spawn_exec(state: &Arc<V2State>, button: ButtonRow, mode: ExecMode) {
    let (b, e, h) = (
        state.backend.clone(),
        state.engine.clone(),
        state.hub.clone(),
    );
    tokio::task::spawn_blocking(move || run_exec_blocking(&b, &e, &h, button, &mode));
}

fn start_hold(
    state: &Arc<V2State>,
    session: Arc<V2Session>,
    button: ButtonRow,
    delay_ms: u64,
    interval_ms: u64,
) {
    let (en, hb, bk) = (
        state.engine.clone(),
        state.hub.clone(),
        state.backend.clone(),
    );
    let (cap, tile) = (state.config.hold_cap, button.id);
    session.insert_hold(
        tile,
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            let _ = tokio::time::timeout(cap, async {
                loop {
                    let (b, bk, en, hb) = (button.clone(), bk.clone(), en.clone(), hb.clone());
                    let _ = tokio::task::spawn_blocking(move || {
                        run_exec_blocking(&bk, &en, &hb, b, &ExecMode::Phase(false))
                    })
                    .await;
                    tokio::time::sleep(Duration::from_millis(interval_ms)).await;
                }
            })
            .await;
            tracing::debug!(tile, "hold repeat ended");
        }),
    );
}

async fn release_held_keys(state: &Arc<V2State>, session: &Arc<V2Session>) {
    let held = session.take_held_keys();
    if held.is_empty() {
        return;
    }
    tracing::info!(
        session = session.id,
        tiles = held.len(),
        "releasing held keys"
    );
    let (b, e, h) = (
        state.backend.clone(),
        state.engine.clone(),
        state.hub.clone(),
    );
    let _ = tokio::task::spawn_blocking(move || {
        for btn in held {
            run_exec_blocking(&b, &e, &h, btn, &ExecMode::Phase(false));
        }
    })
    .await;
}

fn run_exec_blocking(
    backend: &Arc<dyn pulpit_legacy::Backend>,
    engine: &Arc<StateEngine>,
    hub: &Arc<V2Hub>,
    button: ButtonRow,
    mode: &ExecMode,
) {
    let (board_tx, mut board_rx) = mpsc::unbounded_channel();
    let (value_tx, mut value_rx) = mpsc::unbounded_channel();
    struct Sink(
        mpsc::UnboundedSender<i64>,
        mpsc::UnboundedSender<(String, String)>,
    );
    impl EventSink for Sink {
        fn change_board(&mut self, id: i64) {
            let _ = self.0.send(id);
        }
        fn app_value(&mut self, k: &str, v: &str) {
            let _ = self.1.send((k.into(), v.into()));
        }
    }
    let mut sink = Sink(board_tx, value_tx);
    let parse_json = match mode {
        ExecMode::Phase(start) => {
            backend.exec(button, *start, &mut sink);
            false
        }
        ExecMode::Gesture(g) => {
            backend.exec_gesture(button, g, &mut sink);
            true
        }
    };
    while let Ok(board) = board_rx.try_recv() {
        hub.broadcast_frame(&Frame::push_typed(TYPE_BOARD_OPEN, &BoardOpen { board }));
    }
    while let Ok((key, value)) = value_rx.try_recv() {
        let val = if parse_json {
            serde_json::from_str(&value).unwrap_or(Value::String(value))
        } else {
            Value::String(value)
        };
        engine.set(&ext_channel(&key), val);
    }
}

pub(crate) fn sanitize_device_name(raw: Option<&str>) -> Option<String> {
    let name: String = raw
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(DEVICE_NAME_MAX_CHARS)
        .collect();
    (!name.is_empty()).then_some(name)
}

fn version_lt(client: &str, min: &str) -> bool {
    let parts = |v: &str| -> Vec<u64> {
        v.split('.')
            .map(|p| p.trim().parse().unwrap_or(0))
            .collect()
    };
    let (c, m) = (parts(client), parts(min));
    (0..3)
        .find_map(|i| {
            let (cv, mv) = (
                c.get(i).copied().unwrap_or(0),
                m.get(i).copied().unwrap_or(0),
            );
            (cv != mv).then_some(cv < mv)
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pairing_wait_version_name_and_hold_config() {
        let pairing = Pairing::with_ttl(Duration::from_millis(50));
        pairing.set_trust_gate(|_| {
            std::thread::sleep(Duration::from_millis(300));
            true
        });
        assert!(!approve_pairing(&Arc::new(pairing), "Tablet salon", "CODE1234").await);

        assert!(
            version_lt("0.1.0", "0.2.0")
                && version_lt("0.1", "0.1.1")
                && version_lt("0.2.0", "9.9.9")
        );
        assert!(
            !version_lt("0.2.0", "0.2.0")
                && !version_lt("1.0.0", "0.9.9")
                && !version_lt("garbage", "0.0.0")
        );

        assert_eq!(
            sanitize_device_name(Some("  Tablet salon \n")),
            Some("Tablet salon".into())
        );
        assert_eq!(
            sanitize_device_name(Some("a\u{0}b\u{7}c")),
            Some("abc".into())
        );
        assert!(sanitize_device_name(Some(" \u{1}\t ")).is_none());
        assert!(sanitize_device_name(Some("")).is_none() && sanitize_device_name(None).is_none());
        assert_eq!(
            sanitize_device_name(Some(&"ą".repeat(100)))
                .unwrap()
                .chars()
                .count(),
            DEVICE_NAME_MAX_CHARS
        );

        let parse =
            |o: &str| crate::boards::hold_repeat_config(&serde_json::from_str::<Value>(o).unwrap());
        assert_eq!(
            parse(r#"{"hold":{"repeat":{"delay_ms":400,"interval_ms":120}}}"#),
            Some((400, 120))
        );
        assert_eq!(parse(r#"{"hold":{}}"#), None);
        assert_eq!(
            parse(r#"{"hold":{"repeat":{"delay_ms":0,"interval_ms":5}}}"#),
            None
        );
        assert_eq!(parse("{}"), None);
        assert_eq!(
            parse(r#"{"hold":{"repeat":{"delay_ms":1,"interval_ms":1}}}"#),
            Some((50, 50))
        );
        assert_eq!(
            parse(r#"{"hold":{"repeat":{"delay_ms":999999,"interval_ms":120}}}"#),
            Some((60000, 120))
        );
    }
}
