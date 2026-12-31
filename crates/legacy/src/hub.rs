//! Session hub: connected devices, PRO/BASIC rooms, and polling/WS transports.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, Mutex, Notify};

use crate::service::Backend;

pub const ACCESS_KEY_PRO: &str = "DCKBRD_PRO_1_3_0";

#[derive(Debug)]
pub enum WsOut {
    Packet(String),
    Closed,
}

#[derive(Default)]
struct PollState(Mutex<VecDeque<String>>, Notify);

enum Transport {
    Polling(Arc<PollState>),
    Ws(mpsc::UnboundedSender<WsOut>),
}

pub struct Session {
    pub sid: String,
    pub is_pro: bool,
    transport: Mutex<Transport>,
    last_seen: Mutex<Instant>,
    backend: Arc<dyn Backend>,
    held_keys: Mutex<HashMap<i64, pulpit_db::ButtonRow>>,
}

impl Session {
    pub fn room(&self) -> &'static str {
        if self.is_pro {
            "PRO_ROOM"
        } else {
            "BASIC_ROOM"
        }
    }

    pub async fn send(&self, packet: String) {
        match &*self.transport.lock().await {
            Transport::Polling(st) => {
                st.0.lock().await.push_back(packet);
                st.1.notify_one();
            }
            Transport::Ws(tx) => {
                let _ = tx.send(WsOut::Packet(packet));
            }
        }
    }

    pub async fn upgrade_to_ws(&self, tx: mpsc::UnboundedSender<WsOut>) {
        let mut t = self.transport.lock().await;
        if let Transport::Polling(st) = &*t {
            for p in st.0.lock().await.drain(..) {
                let _ = tx.send(WsOut::Packet(p));
            }
        }
        *t = Transport::Ws(tx);
    }

    /// Long-poll until packets arrive or `timeout_ms` elapses (joined by `\u{1e}`).
    pub async fn poll(&self, timeout_ms: u64) -> String {
        self.touch().await;
        let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            let st = match &*self.transport.lock().await {
                Transport::Polling(st) => st.clone(),
                Transport::Ws(_) => return String::new(),
            };
            {
                let mut q = st.0.lock().await;
                if !q.is_empty() {
                    return q.drain(..).collect::<Vec<_>>().join("\u{1e}");
                }
            }
            if tokio::time::timeout_at(deadline, st.1.notified())
                .await
                .is_err()
            {
                let mut q = st.0.lock().await;
                return q.drain(..).collect::<Vec<_>>().join("\u{1e}");
            }
        }
    }

    pub async fn touch(&self) {
        *self.last_seen.lock().await = Instant::now();
    }
    pub async fn idle_secs(&self) -> u64 {
        self.last_seen.lock().await.elapsed().as_secs()
    }
    pub async fn hold_key(&self, button: pulpit_db::ButtonRow) {
        self.held_keys.lock().await.insert(button.id, button);
    }
    pub async fn key_released(&self, id: i64) {
        self.held_keys.lock().await.remove(&id);
    }

    pub async fn release_held_keys(&self) {
        let held: Vec<_> = self
            .held_keys
            .lock()
            .await
            .drain()
            .map(|(_, b)| b)
            .collect();
        for btn in held {
            let b = self.backend.clone();
            let _ = tokio::task::spawn_blocking(move || {
                b.exec(btn, false, &mut pulpit_actions::NullSink);
            })
            .await;
        }
    }
}

#[derive(Default)]
pub struct Hub {
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    slides: Arc<crate::slides::SlideLanes>,
    connect_count: AtomicU64,
}

impl Hub {
    pub fn new() -> Hub {
        Hub::default()
    }

    pub(crate) fn slides(&self) -> &Arc<crate::slides::SlideLanes> {
        &self.slides
    }

    /// Monotonic counter incremented on every legacy session creation so
    /// stateful watchers can replay current values to newly joined or
    /// reconnected clients even when nothing changed in the meantime.
    pub fn connect_count(&self) -> u64 {
        self.connect_count.load(Ordering::Relaxed)
    }

    pub async fn create(&self, backend: Arc<dyn Backend>, is_pro: bool) -> Arc<Session> {
        let sid = new_sid();
        let s = Arc::new(Session {
            sid: sid.clone(),
            is_pro,
            last_seen: Mutex::new(Instant::now()),
            backend,
            held_keys: Mutex::default(),
            transport: Mutex::new(Transport::Polling(Arc::default())),
        });
        self.sessions.lock().await.insert(sid, s.clone());
        self.connect_count.fetch_add(1, Ordering::Relaxed);
        tracing::info!(sid = %s.sid, room = s.room(), "client connected");
        s
    }

    pub async fn get(&self, sid: &str) -> Option<Arc<Session>> {
        self.sessions.lock().await.get(sid).cloned()
    }

    pub async fn remove(&self, sid: &str) {
        if let Some(s) = self.sessions.lock().await.remove(sid) {
            tracing::info!(sid, "client disconnected");
            s.release_held_keys().await;
        }
    }

    pub async fn len(&self) -> usize {
        self.sessions.lock().await.len()
    }
    pub fn try_len(&self) -> Option<usize> {
        self.sessions.try_lock().ok().map(|s| s.len())
    }
    pub async fn is_empty(&self) -> bool {
        self.sessions.lock().await.is_empty()
    }

    pub async fn reap(&self, max_idle_secs: u64) -> usize {
        let mut stale = Vec::new();
        for (sid, s) in self.sessions.lock().await.iter() {
            if s.idle_secs().await > max_idle_secs {
                stale.push(sid.clone());
            }
        }
        let mut map = self.sessions.lock().await;
        let removed: Vec<_> = stale.into_iter().filter_map(|id| map.remove(&id)).collect();
        drop(map);
        for s in &removed {
            tracing::info!(sid = %s.sid, "session reaped (ping timeout)");
            s.release_held_keys().await;
        }
        removed.len()
    }

    pub async fn broadcast(&self, event: &str, payload: Option<&str>) {
        let targets: Vec<_> = {
            let sessions = self.sessions.lock().await;
            if sessions.is_empty() {
                return;
            }
            sessions.values().cloned().collect()
        };
        // Formatted only once somebody is listening: status producers call
        // this several times a second with no tablet in range.
        let pkt = event_packet(event, payload);
        for s in targets {
            s.send(pkt.clone()).await;
        }
    }
}

/// `42["event",payload]` socket.io v2 EVENT packet.
pub fn event_packet(event: &str, payload: Option<&str>) -> String {
    match payload {
        Some(p) => format!("42[\"{event}\",{p}]"),
        None => format!("42[\"{event}\"]"),
    }
}

fn new_sid() -> String {
    use rand::Rng;
    let mut rng = rand::thread_rng();
    (0..20)
        .map(|_| format!("{:x}", rng.gen::<u8>() & 0x0f))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Stub(std::sync::Mutex<Vec<(i64, bool)>>);
    impl Backend for Stub {
        fn exec(&self, b: pulpit_db::ButtonRow, tap: bool, _: &mut dyn pulpit_actions::EventSink) {
            self.0.lock().unwrap().push((b.id, tap));
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn hub_sessions_polling_ws_and_teardown() {
        let key = |id| pulpit_db::ButtonRow {
            id,
            kind: "key".into(),
            ..Default::default()
        };
        assert_eq!(event_packet("x", None), r#"42["x"]"#);
        assert_eq!(event_packet("x", Some("{}")), r#"42["x",{}]"#);
        let (s1, s2) = (new_sid(), new_sid());
        let ok_hex =
            |s: &str| s.len() == 20 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        assert!(ok_hex(&s1) && s1 != s2);

        let (hub, stub) = (Hub::new(), Arc::new(Stub::default()));
        assert!(hub.is_empty().await && hub.try_len() == Some(0));
        let g = hub.sessions.lock().await;
        assert_eq!(hub.try_len(), None);
        drop(g);

        let a = hub.create(stub.clone(), false).await;
        let b = hub.create(stub.clone(), true).await;
        assert!(a.room() == "BASIC_ROOM" && b.room() == "PRO_ROOM");
        assert!(hub.len().await == 2 && hub.try_len() == Some(2));
        assert!(Arc::ptr_eq(&hub.get(&a.sid).await.unwrap(), &a));
        assert!(hub.get("nope").await.is_none());

        let t0 = Instant::now();
        assert!(a.poll(50).await.is_empty() && t0.elapsed() >= Duration::from_millis(40));
        for p in ["40", "3", r#"42["a"]"#] {
            a.send(p.into()).await;
        }
        assert!(a.poll(10).await == "40\u{1e}3\u{1e}42[\"a\"]" && a.poll(1).await.is_empty());

        let a2 = a.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            a2.send("3".into()).await;
        });
        let t1 = Instant::now();
        assert!(a.poll(5_000).await == "3" && t1.elapsed() < Duration::from_secs(2));

        b.send("a".into()).await;
        b.send("b".into()).await;
        let (tx, mut rx) = mpsc::unbounded_channel();
        b.upgrade_to_ws(tx).await;
        for w in ["a", "b"] {
            assert!(matches!(rx.recv().await, Some(WsOut::Packet(p)) if p == w));
        }
        let t2 = Instant::now();
        assert!(b.poll(5_000).await.is_empty() && t2.elapsed() < Duration::from_secs(1));

        hub.broadcast("change_board", Some(r#"{"boardId":3}"#))
            .await;
        let exp = r#"42["change_board",{"boardId":3}]"#;
        assert_eq!(a.poll(10).await, exp);
        assert!(matches!(rx.recv().await, Some(WsOut::Packet(p)) if p == exp));
        drop(rx);
        b.send("x".into()).await;

        *a.last_seen.lock().await = Instant::now() - Duration::from_secs(50);
        assert!(a.idle_secs().await >= 50);
        a.touch().await;
        assert_eq!(a.idle_secs().await, 0);

        for (id, rel) in [(1, false), (2, false), (1, false), (2, true)] {
            if rel {
                a.key_released(id).await
            } else {
                a.hold_key(key(id)).await
            }
        }
        for sid in [a.sid.as_str(), a.sid.as_str(), "missing"] {
            hub.remove(sid).await;
        }
        a.release_held_keys().await;
        assert!(hub.len().await == 1 && *stub.0.lock().unwrap() == [(1, false)]);

        let stale = hub.create(stub.clone(), false).await;
        stale.hold_key(key(5)).await;
        *stale.last_seen.lock().await = Instant::now() - Duration::from_secs(120);
        assert!(hub.reap(85).await == 1 && hub.reap(85).await == 0);
        assert!(hub.get(&stale.sid).await.is_none() && hub.get(&b.sid).await.is_some());
        assert_eq!(*stub.0.lock().unwrap(), [(1, false), (5, false)]);
    }
}
