//! Connected v2 sessions, bounded fan-out, silence reaping, revocation teardown, and shutdown.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pulpit_db::ButtonRow;
use pulpit_proto::Frame;
use tokio::sync::mpsc;

use crate::devices::DeviceEntry;
use crate::session::WsOut;

#[derive(Default)]
pub struct V2Hub {
    sessions: Mutex<HashMap<u64, Arc<V2Session>>>,
    next_id: AtomicU64,
    slides: Arc<pulpit_legacy::SlideLanes>,
}

impl V2Hub {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn create(&self, out: mpsc::Sender<WsOut>) -> Arc<V2Session> {
        let (cancel, _) = tokio::sync::watch::channel(false);
        Arc::new(V2Session {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            out,
            device: Mutex::new(None),
            last_seen: AtomicU64::new(crate::unix_millis()),
            holds: Mutex::new(HashMap::new()),
            pump: Mutex::new(None),
            cancel,
            held_keys: Mutex::new(HashMap::new()),
            welcomed: AtomicBool::new(false),
        })
    }

    pub fn attach(&self, session: &Arc<V2Session>) {
        self.sessions
            .lock()
            .expect("v2 hub poisoned")
            .insert(session.id, session.clone());
    }

    pub fn remove(&self, id: u64) {
        if let Some(s) = self.sessions.lock().expect("v2 hub poisoned").remove(&id) {
            s.shutdown();
        }
    }

    pub fn count(&self) -> usize {
        self.sessions.lock().expect("v2 hub poisoned").len()
    }

    pub(crate) fn slides(&self) -> &Arc<pulpit_legacy::SlideLanes> {
        &self.slides
    }

    fn fan_out(&self, frame: &Frame, only_welcomed: bool) -> bool {
        // Editor writes and state producers fan out whether or not a tablet
        // is attached; serializing a boards delta for nobody is the expensive
        // half of that, so the audience is checked first.
        let skipped_everyone = {
            let sessions = self.sessions.lock().expect("v2 hub poisoned");
            if sessions.is_empty() {
                return false;
            }
            only_welcomed && !sessions.values().any(|s| s.is_welcomed())
        };
        if skipped_everyone {
            return true;
        }
        let Ok(text) = serde_json::to_string(frame) else {
            return false;
        };
        let (mut skipped, mut dead) = (false, Vec::new());
        {
            let sessions = self.sessions.lock().expect("v2 hub poisoned");
            for s in sessions.values() {
                if only_welcomed && !s.is_welcomed() {
                    skipped = true;
                    continue;
                }
                if s.try_send(WsOut::Text(text.clone())).is_err() {
                    dead.push(s.id);
                }
            }
        }
        for id in dead {
            tracing::info!(session = id, "v2 session closed: outbound queue full");
            self.remove(id);
        }
        skipped
    }

    pub fn broadcast_frame(&self, frame: &Frame) {
        self.fan_out(frame, false);
    }

    pub fn broadcast_patch_to_welcomed(&self, frame: &Frame) -> bool {
        self.fan_out(frame, true)
    }

    fn collect_and_remove(&self, pred: impl Fn(&V2Session) -> bool) -> Vec<u64> {
        let dead: Vec<u64> = self
            .sessions
            .lock()
            .expect("v2 hub poisoned")
            .values()
            .filter(|s| pred(s))
            .map(|s| s.id)
            .collect();
        for &id in &dead {
            self.remove(id);
        }
        dead
    }

    pub fn reap_silent(&self, max_silent_ms: u64) {
        for id in self.collect_and_remove(|s| s.silent_for_ms() > max_silent_ms) {
            tracing::info!(session = id, "v2 session reaped: silent past ping timeout");
        }
    }

    pub fn close_device_sessions(&self, device_id: &str) -> usize {
        let dead = self.collect_and_remove(|s| s.device_id().as_deref() == Some(device_id));
        for &id in &dead {
            tracing::info!(
                session = id,
                device = device_id,
                "v2 session closed: device revoked"
            );
        }
        dead.len()
    }

    pub fn shutdown(&self) {
        self.broadcast_frame(&Frame::bare(pulpit_proto::TYPE_SERVER_SHUTDOWN));
        let dead: Vec<u64> = {
            let sessions = self.sessions.lock().expect("v2 hub poisoned");
            sessions
                .values()
                .filter_map(|s| {
                    let full = s.try_send(WsOut::Close).is_err();
                    s.cancel_session();
                    full.then_some(s.id)
                })
                .collect()
        };
        for id in dead {
            self.remove(id);
        }
    }
}

pub struct V2Session {
    pub id: u64,
    out: mpsc::Sender<WsOut>,
    device: Mutex<Option<DeviceEntry>>,
    last_seen: AtomicU64,
    holds: Mutex<HashMap<i64, tokio::task::JoinHandle<()>>>,
    pump: Mutex<Option<tokio::task::JoinHandle<()>>>,
    cancel: tokio::sync::watch::Sender<bool>,
    held_keys: Mutex<HashMap<i64, ButtonRow>>,
    welcomed: AtomicBool,
}

impl V2Session {
    pub fn send_frame(&self, frame: &Frame) -> bool {
        serde_json::to_string(frame).is_ok_and(|t| self.try_send(WsOut::Text(t)).is_ok())
    }
    pub fn set_welcomed(&self) {
        self.welcomed.store(true, Ordering::Relaxed);
    }
    pub fn is_welcomed(&self) -> bool {
        self.welcomed.load(Ordering::Relaxed)
    }
    fn try_send(&self, msg: WsOut) -> Result<(), mpsc::error::TrySendError<WsOut>> {
        self.out.try_send(msg)
    }
    pub fn set_pump(&self, h: tokio::task::JoinHandle<()>) {
        *self.pump.lock().expect("session poisoned") = Some(h);
    }
    fn take_pump(&self) -> Option<tokio::task::JoinHandle<()>> {
        self.pump.lock().expect("session poisoned").take()
    }
    pub async fn finish_pump(&self, grace: Duration) {
        if let Some(h) = self.take_pump() {
            let _ = tokio::time::timeout(grace, h).await;
        }
    }
    pub fn abort_pump(&self) {
        if let Some(h) = self.take_pump() {
            h.abort();
        }
    }
    pub fn shutdown(&self) {
        self.abort_holds();
        let _ = self.try_send(WsOut::Close);
        self.abort_pump();
        self.cancel_session();
    }
    pub fn cancel_session(&self) {
        self.cancel.send_replace(true);
    }
    pub fn cancelled(&self) -> tokio::sync::watch::Receiver<bool> {
        self.cancel.subscribe()
    }
    pub fn key_pressed(&self, tile: i64, button: ButtonRow) {
        self.held_keys
            .lock()
            .expect("session poisoned")
            .insert(tile, button);
    }
    pub fn key_released(&self, tile: i64) {
        self.held_keys
            .lock()
            .expect("session poisoned")
            .remove(&tile);
    }
    pub fn take_held_keys(&self) -> Vec<ButtonRow> {
        self.held_keys
            .lock()
            .expect("session poisoned")
            .drain()
            .map(|(_, b)| b)
            .collect()
    }
    pub fn set_device(&self, d: DeviceEntry) {
        *self.device.lock().expect("session poisoned") = Some(d);
    }
    pub fn device_id(&self) -> Option<String> {
        self.device
            .lock()
            .expect("session poisoned")
            .as_ref()
            .map(|d| d.id.clone())
    }
    pub fn touch(&self) {
        self.last_seen
            .store(crate::unix_millis(), Ordering::Relaxed);
    }
    pub fn silent_for_ms(&self) -> u64 {
        crate::unix_millis().saturating_sub(self.last_seen.load(Ordering::Relaxed))
    }
    #[cfg(test)]
    pub fn age_last_seen_by(&self, ms: u64) {
        self.last_seen
            .store(crate::unix_millis().saturating_sub(ms), Ordering::Relaxed);
    }
    pub fn insert_hold(&self, tile: i64, h: tokio::task::JoinHandle<()>) {
        if let Some(prev) = self.holds.lock().expect("session poisoned").insert(tile, h) {
            prev.abort();
        }
    }
    pub fn stop_hold(&self, tile: i64) {
        if let Some(h) = self.holds.lock().expect("session poisoned").remove(&tile) {
            h.abort();
        }
    }
    pub fn abort_holds(&self) {
        for (_, h) in self.holds.lock().expect("session poisoned").drain() {
            h.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_frame(board: i64) -> Frame {
        Frame::push(
            pulpit_proto::TYPE_BOARD_OPEN,
            serde_json::json!({"board": board}),
        )
    }

    #[test]
    fn fanout_welcome_gate_overflow_reap_revoke_and_shutdown() {
        let hub = V2Hub::new();
        // Nobody attached: the frame is not built for an empty hub - nothing
        // is delivered, nothing counts as skipped, shutdown is a no-op.
        assert!(!hub.broadcast_patch_to_welcomed(&open_frame(0)));
        hub.broadcast_frame(&open_frame(0));
        hub.shutdown();
        assert_eq!(hub.count(), 0);

        let (tx_a, mut rx_a) = mpsc::channel(4);
        let (tx_b, _rx_b) = mpsc::channel(4);
        let a = hub.create(tx_a);
        hub.broadcast_frame(&open_frame(0));
        assert!(rx_a.try_recv().is_err());

        // Only a session that has not been welcomed yet: withheld, reported
        // as skipped so the flusher re-arms those channels.
        hub.attach(&a);
        assert!(hub.broadcast_patch_to_welcomed(&open_frame(0)) && rx_a.try_recv().is_err());
        a.set_welcomed();
        assert!(!hub.broadcast_patch_to_welcomed(&Frame::push_typed(
            pulpit_proto::TYPE_STATE_PATCH,
            &crate::StatePatch {
                changes: vec![pulpit_proto::ChannelValue {
                    channel: "ch".into(),
                    value: serde_json::json!(1)
                }]
            },
        )));
        assert!(matches!(rx_a.try_recv(), Ok(WsOut::Text(t)) if t.contains("patch")));

        let b = hub.create(tx_b);
        hub.attach(&b);
        assert_eq!(hub.count(), 2);
        hub.broadcast_frame(&open_frame(3));
        assert!(matches!(rx_a.blocking_recv(), Some(WsOut::Text(t)) if t.contains("board.open")));
        hub.remove(a.id);
        assert!(*a.cancelled().borrow() && hub.count() == 1);

        for _ in 0..1024 {
            hub.broadcast_frame(&open_frame(0));
            if hub.count() == 0 {
                break;
            }
        }
        assert!(hub.count() == 0 && *b.cancelled().borrow());

        let (tx_s, _rs) = mpsc::channel(4);
        let (tx_f, _rf) = mpsc::channel(4);
        let (stale, fresh) = (hub.create(tx_s), hub.create(tx_f));
        hub.attach(&stale);
        hub.attach(&fresh);
        stale.age_last_seen_by(10 * 60_000);
        hub.reap_silent(180_000);
        assert!(hub.count() == 1 && *stale.cancelled().borrow() && !*fresh.cancelled().borrow());
        hub.shutdown();
        assert!(*fresh.cancelled().borrow());

        let dir = tempfile::tempdir().unwrap();
        let store = crate::devices::DeviceStore::load(dir.path().join("devices.json")).unwrap();
        let (dev, _) = store.create("Tablet salon");
        let h2 = V2Hub::new();
        let (t1, _r1) = mpsc::channel(4);
        let (t2, _r2) = mpsc::channel(4);
        let (s1, s2) = (h2.create(t1), h2.create(t2));
        h2.attach(&s1);
        h2.attach(&s2);
        s1.set_device(dev.clone());
        s2.set_device(DeviceEntry {
            id: "other".into(),
            name: "Other".into(),
            token: String::new(),
            created: 0,
            last_seen: 0,
        });
        assert!(
            !store.revoke("missing") && h2.close_device_sessions("missing") == 0 && h2.count() == 2
        );
        assert!(store.revoke(&dev.id) && h2.close_device_sessions(&dev.id) == 1);
        assert!(h2.count() == 1 && *s1.cancelled().borrow() && !*s2.cancelled().borrow());
    }
}
