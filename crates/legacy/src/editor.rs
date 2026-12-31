//! Editor mutations broadcast as `refresh_board` / `get_shortcuts` to legacy clients.

use std::sync::Arc;

use serde_json::{json, Value};

use crate::hub::Hub;
use crate::mapping::{boards_payload, Mapper};
use crate::service::Backend;

pub struct EditorBroadcaster {
    hub: Arc<Hub>,
    backend: Arc<dyn Backend>,
}

impl EditorBroadcaster {
    pub fn new(hub: Arc<Hub>, backend: Arc<dyn Backend>) -> Self {
        Self { hub, backend }
    }

    /// Broadcasts `{basic, pro}` as `event`, mapping and serializing on the
    /// blocking pool. Every editor write calls this, legacy tablet attached
    /// or not, so the audience is checked first: with no session nothing is
    /// read, mapped or serialized at all.
    async fn send_rooms(
        &self,
        event: &str,
        build: impl FnOnce(&dyn Backend) -> Option<(Value, Value)> + Send + 'static,
    ) {
        if self.hub.len().await == 0 {
            return;
        }
        let backend = self.backend.clone();
        let body = tokio::task::spawn_blocking(move || {
            let (basic, pro) = build(backend.as_ref())?;
            Some(json!({ "basic": basic, "pro": pro }).to_string())
        })
        .await
        .unwrap_or_else(|e| {
            tracing::error!(name = event, error = %e, "legacy broadcast build panicked");
            None
        });
        if let Some(body) = body {
            self.hub.broadcast(event, Some(&body)).await;
        }
    }

    /// Broadcast `{basic, pro}` for one mutated board.
    pub async fn refresh_board(&self, board_id: i64) {
        self.send_rooms("refresh_board", move |b| {
            let board = b.get_board(board_id)?;
            let buttons = b.get_buttons_by_board(board_id);
            let m = Mapper::new();
            Some((
                m.board_payload(&board, &buttons, false),
                m.board_payload(&board, &buttons, true),
            ))
        })
        .await;
    }

    /// Broadcast the full shortcut list as `{basic: [...], pro: [...]}`.
    pub async fn sync_boards(&self) {
        self.send_rooms("get_shortcuts", |b| {
            let (boards, buttons) = (b.get_boards(), b.all_buttons_by_board());
            let m = Mapper::new();
            Some((
                json!(boards_payload(&boards, &buttons, &m, false)),
                json!(boards_payload(&boards, &buttons, &m, true)),
            ))
        })
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex as StdMutex;

    /// Backend that records every read by name; the payloads only need to be
    /// shaped well enough to map.
    #[derive(Default)]
    struct Recording(StdMutex<Vec<&'static str>>);

    fn board() -> pulpit_db::BoardRow {
        pulpit_db::BoardRow {
            id: 7,
            name: "Stream".into(),
            width: 4,
            height: 3,
            ..Default::default()
        }
    }
    fn btn() -> pulpit_db::ButtonRow {
        pulpit_db::ButtonRow {
            id: 10,
            board_id: 7,
            kind: "url".into(),
            title: Some("T".into()),
            ..Default::default()
        }
    }

    /// Decodes a `42["event",payload]` packet into `(event, payload)`.
    fn event_of(pkt: &str) -> (String, Value) {
        let v: Vec<Value> = serde_json::from_str(pkt.strip_prefix("42").unwrap()).unwrap();
        (v[0].as_str().unwrap().to_string(), v[1].clone())
    }

    impl Recording {
        fn log(&self, call: &'static str) {
            self.0.lock().unwrap().push(call);
        }
        fn calls(&self) -> Vec<&'static str> {
            self.0.lock().unwrap().clone()
        }
    }

    impl Backend for Recording {
        fn get_boards(&self) -> Vec<pulpit_db::BoardRow> {
            self.log("get_boards");
            vec![board()]
        }
        fn get_board(&self, id: i64) -> Option<pulpit_db::BoardRow> {
            self.log("get_board");
            (id == 7).then(board)
        }
        fn get_buttons_by_board(&self, _: i64) -> Vec<pulpit_db::ButtonRow> {
            self.log("get_buttons_by_board");
            vec![btn()]
        }
        fn all_buttons_by_board(&self) -> HashMap<i64, Vec<pulpit_db::ButtonRow>> {
            self.log("all_buttons_by_board");
            HashMap::from([(7, vec![btn()])])
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn empty_hub_reads_nothing_and_sessions_receive_both_rooms() {
        let rec = Arc::new(Recording::default());
        let hub = Arc::new(Hub::new());
        let bc = EditorBroadcaster::new(hub.clone(), rec.clone());
        bc.refresh_board(7).await;
        bc.sync_boards().await;
        assert!(
            rec.calls().is_empty(),
            "no legacy client: nothing is read or mapped"
        );

        let basic = hub.create(rec.clone(), false).await;
        let pro = hub.create(rec.clone(), true).await;
        bc.refresh_board(7).await;
        assert_eq!(
            rec.calls(),
            ["get_board", "get_buttons_by_board"],
            "a titled board refresh reads one board and its buttons"
        );
        for s in [&basic, &pro] {
            let (event, rooms) = event_of(&s.poll(2_000).await);
            assert_eq!(event, "refresh_board");
            for room in ["basic", "pro"] {
                assert_eq!(rooms[room]["id"], 7, "{rooms}");
                assert_eq!(rooms[room]["shortcuts"][0]["title"], "T", "{rooms}");
            }
            assert!(s.poll(1).await.is_empty(), "one packet per broadcast");
        }

        rec.0.lock().unwrap().clear();
        bc.sync_boards().await;
        assert_eq!(rec.calls(), ["get_boards", "all_buttons_by_board"]);
        for s in [&basic, &pro] {
            let (event, rooms) = event_of(&s.poll(2_000).await);
            assert_eq!(event, "get_shortcuts");
            for room in ["basic", "pro"] {
                assert_eq!(rooms[room][0]["id"], 7, "{rooms}");
                assert_eq!(rooms[room][0]["shortcuts"][0]["title"], "T", "{rooms}");
            }
        }

        rec.0.lock().unwrap().clear();
        bc.refresh_board(404).await;
        assert_eq!(rec.calls(), ["get_board"]);
        assert!(
            basic.poll(50).await.is_empty(),
            "a vanished board sends nothing"
        );

        hub.remove(&basic.sid).await;
        hub.remove(&pro.sid).await;
        rec.0.lock().unwrap().clear();
        bc.refresh_board(7).await;
        bc.sync_boards().await;
        assert!(
            rec.calls().is_empty(),
            "last client gone: back to reading nothing"
        );
    }
}
