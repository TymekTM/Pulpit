//! Native utility tiles (clock, timer, stopwatch, counter) and desk pet.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{
    mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender},
    Notify,
};

pub mod pet;
pub mod state;
#[cfg(test)]
mod tests;

pub use pet::{is_pet_action, spawn_pet, PetManager};
pub use state::{
    parse_duration_ms, Clock, CounterState, FinishAction, StopwatchState, SystemClock, TimerState,
    ToolKind, ToolState,
};

type S = &'static str;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolGesture {
    Tap,
    DoubleTap,
    LongPress,
    Reset,
}
impl std::str::FromStr for ToolGesture {
    type Err = std::convert::Infallible;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s {
            "double-tap" => Self::DoubleTap,
            "long-press" => Self::LongPress,
            "reset" => Self::Reset,
            _ => Self::Tap,
        })
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct DiskStore {
    #[serde(default)]
    pub tools: HashMap<String, ToolState>,
}
impl DiskStore {
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|c| serde_json::from_str(&c).ok())
            .unwrap_or_default()
    }
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(p) = path.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        pulpit_db::write_atomic(path, &bytes)
    }
}

pub struct ToolManager {
    store_path: PathBuf,
    clock: Arc<dyn Clock>,
    state: Mutex<HashMap<i64, ToolState>>,
    change_tx: UnboundedSender<Value>,
    board_tx: Mutex<Option<UnboundedSender<i64>>>,
    deadline_wake: Notify,
    labels_wake: Notify,
}

impl ToolManager {
    pub fn new(
        store_path: PathBuf,
        clock: Arc<dyn Clock>,
        change_tx: UnboundedSender<Value>,
    ) -> Self {
        let map = DiskStore::load(&store_path)
            .tools
            .into_iter()
            .filter_map(|(k, v)| k.parse::<i64>().ok().map(|id| (id, v)))
            .collect();
        Self {
            store_path,
            clock,
            state: Mutex::new(map),
            change_tx,
            board_tx: Mutex::new(None),
            deadline_wake: Notify::new(),
            labels_wake: Notify::new(),
        }
    }
    pub fn set_board_sink(&self, tx: UnboundedSender<i64>) {
        *self.board_tx.lock().unwrap() = Some(tx);
    }
    pub fn persist(&self) {
        let tools = self
            .state
            .lock()
            .unwrap()
            .iter()
            .map(|(&id, t)| (id.to_string(), t.clone()))
            .collect();
        if let Err(e) = (DiskStore { tools }).save(&self.store_path) {
            tracing::warn!(path = %self.store_path.display(), error = %e, "failed to save tools.json");
        }
    }
    pub fn clean_deleted(&self, known_button_ids: &[i64]) {
        let changed = {
            let mut g = self.state.lock().unwrap();
            let before = g.len();
            g.retain(|id, _| known_button_ids.contains(id));
            g.len() != before
        };
        if changed {
            self.persist();
        }
    }
    pub fn execute(
        &self,
        button_id: i64,
        kind: &str,
        command: Option<&str>,
        gesture: ToolGesture,
    ) -> bool {
        let now = self.clock.now_ms();
        let val = {
            let mut g = self.state.lock().unwrap();
            let tool = g
                .entry(button_id)
                .or_insert_with(|| ToolState::from_config(kind, command));
            tool.update_config(kind, command);
            match tool {
                ToolState::Clock => return true,
                ToolState::Timer(t) => {
                    if gesture == ToolGesture::Tap {
                        t.tap(now)
                    } else {
                        t.reset()
                    }
                    t.compact_state(now)
                }
                ToolState::Stopwatch(s) => {
                    if gesture == ToolGesture::Tap {
                        s.tap(now)
                    } else {
                        s.reset()
                    }
                    s.compact_state(now)
                }
                ToolState::Counter(c) => {
                    match gesture {
                        ToolGesture::Tap => c.tap(),
                        ToolGesture::DoubleTap => c.double_tap(),
                        ToolGesture::LongPress | ToolGesture::Reset => c.reset(),
                    }
                    c.compact_state()
                }
            }
        };
        self.persist();
        let _ = self
            .change_tx
            .send(json!({ format!("tool-{button_id}"): val }));
        self.deadline_wake.notify_one();
        self.labels_wake.notify_one();
        true
    }
    pub fn next_timer_wait(&self) -> Option<Duration> {
        let now = self.clock.now_ms();
        self.state
            .lock()
            .unwrap()
            .values()
            .filter_map(|t| match t {
                ToolState::Timer(t) if t.running => Some(t.remaining_ms(now)),
                _ => None,
            })
            .min()
            .map(Duration::from_millis)
    }
    async fn run_timer_loop(self: Arc<Self>) {
        loop {
            match self.next_timer_wait() {
                None => self.deadline_wake.notified().await,
                Some(wait) => tokio::select! {
                    () = tokio::time::sleep(wait) => self.tick_timers(),
                    () = self.deadline_wake.notified() => {}
                },
            }
        }
    }
    async fn run_legacy_label_loop(self: Arc<Self>, hub: Arc<pulpit_legacy::Hub>) {
        loop {
            if !self.has_running_tools() {
                self.labels_wake.notified().await;
                continue;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
            if hub.try_len().unwrap_or(0) > 0 && self.has_running_tools() {
                let labels = self.legacy_formatted_labels();
                if !labels.is_empty() {
                    let msg = json!({ "app": "APP_CUSTOM_VALUE", "data": labels }).to_string();
                    hub.broadcast("app_status_update", Some(&msg)).await;
                }
            }
        }
    }
    pub fn get_state(&self, button_id: i64) -> Option<Value> {
        let now = self.clock.now_ms();
        self.state
            .lock()
            .unwrap()
            .get(&button_id)
            .map(|t| t.compact_state(now))
    }
    pub fn tick_timers(&self) {
        let now = self.clock.now_ms();
        let (mut actions, mut pushes) = (Vec::new(), Vec::new());
        for (&id, tool) in self.state.lock().unwrap().iter_mut() {
            if let ToolState::Timer(t) = tool {
                if let Some(a) = t.tick(now) {
                    actions.push(a);
                    pushes.push((id, t.compact_state(now)));
                }
            }
        }
        if !pushes.is_empty() {
            self.persist();
            for (id, val) in pushes {
                let _ = self.change_tx.send(json!({ format!("tool-{id}"): val }));
            }
        }
        for action in actions {
            match action {
                FinishAction::Play(p) if !p.is_empty() => {
                    if let Err(e) = pulpit_os::play_audio(&p) {
                        tracing::warn!(path = %p, error = %e, "timer sound playback failed");
                    }
                }
                FinishAction::Board(id) => {
                    if let Some(tx) = self.board_tx.lock().unwrap().as_ref() {
                        let _ = tx.send(id);
                    }
                }
                _ => {}
            }
        }
    }
    pub fn has_running_tools(&self) -> bool {
        self.state
            .lock()
            .unwrap()
            .values()
            .any(ToolState::is_running)
    }
    pub fn legacy_formatted_labels(&self) -> HashMap<String, String> {
        let now = self.clock.now_ms();
        self.state
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(&id, t)| t.running_label(now).map(|l| (format!("tool-{id}"), l)))
            .collect()
    }
}

pub fn spawn_tools(
    store_path: PathBuf,
    legacy_hub: Arc<pulpit_legacy::Hub>,
) -> (Arc<ToolManager>, UnboundedReceiver<Value>) {
    let (tx, rx) = unbounded_channel();
    let mgr = Arc::new(ToolManager::new(store_path, Arc::new(SystemClock), tx));
    tokio::spawn(mgr.clone().run_timer_loop());
    tokio::spawn(mgr.clone().run_legacy_label_loop(legacy_hub));
    (mgr, rx)
}

pub fn is_tool_action(kind: &str) -> bool {
    matches!(
        kind,
        "tool-clock" | "tool-timer" | "tool-stopwatch" | "tool-counter"
    )
}

pub fn input_declarations() -> Vec<(S, S, S, Option<S>)> {
    const DEFS: [(S, S, S); 5] = [
        ("tool-clock", "clock", "#34495e"),
        ("tool-timer", "hourglass-half", "#34495e"),
        ("tool-stopwatch", "stopwatch", "#34495e"),
        ("tool-counter", "calculator", "#34495e"),
        ("pet", "heart", "#1abc9c"),
    ];
    DEFS.into_iter()
        .map(|(k, i, c)| (k, i, c, Some("custom-value")))
        .collect()
}
