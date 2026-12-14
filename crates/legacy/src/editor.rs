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

    async fn send_rooms(&self, event: &str, basic: Value, pro: Value) {
        let body = json!({ "basic": basic, "pro": pro }).to_string();
        self.hub.broadcast(event, Some(&body)).await;
    }

    /// Broadcast `{basic, pro}` for one mutated board.
    pub async fn refresh_board(&self, board_id: i64) {
        let Some(b) = self.backend.get_board(board_id) else {
            return;
        };
        let (btns, m) = (self.backend.get_buttons_by_board(board_id), Mapper::new());
        let (basic, pro) = (
            m.board_payload(&b, &btns, false),
            m.board_payload(&b, &btns, true),
        );
        self.send_rooms("refresh_board", basic, pro).await;
    }

    /// Broadcast the full shortcut list as `{basic: [...], pro: [...]}`.
    pub async fn sync_boards(&self) {
        let (boards, btns, m) = (
            self.backend.get_boards(),
            self.backend.all_buttons_by_board(),
            Mapper::new(),
        );
        let basic = json!(boards_payload(&boards, &btns, &m, false));
        let pro = json!(boards_payload(&boards, &btns, &m, true));
        self.send_rooms("get_shortcuts", basic, pro).await;
    }
}
