use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::{SystemTime, UNIX_EPOCH};

pub trait Clock: Send + Sync {
    fn now_ms(&self) -> u64;
}
pub struct SystemClock;
impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    }
}

fn toggle_run(running: &mut bool, started: &mut u64, elapsed: &mut u64, now: u64) {
    if *running {
        *elapsed += now.saturating_sub(*started);
        *running = false;
    } else {
        (*started, *running) = (now, true);
    }
}
fn elapsed_now(running: bool, started: u64, elapsed: u64, now: u64) -> u64 {
    if running {
        elapsed + now.saturating_sub(started)
    } else {
        elapsed
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", content = "target")]
pub enum FinishAction {
    #[serde(rename = "none")]
    #[default]
    None,
    #[serde(rename = "play")]
    Play(String),
    #[serde(rename = "board")]
    Board(i64),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimerState {
    pub duration_ms: u64,
    pub finish_action: FinishAction,
    pub running: bool,
    pub started_at_ms: u64,
    pub elapsed_ms: u64,
    pub finished: bool,
}
impl Default for TimerState {
    fn default() -> Self {
        Self::new(300_000, FinishAction::None)
    }
}
impl TimerState {
    pub fn new(duration_ms: u64, finish_action: FinishAction) -> Self {
        Self {
            duration_ms: duration_ms.max(1_000),
            finish_action,
            running: false,
            started_at_ms: 0,
            elapsed_ms: 0,
            finished: false,
        }
    }
    pub fn tap(&mut self, now_ms: u64) {
        if self.finished {
            self.reset();
        }
        toggle_run(
            &mut self.running,
            &mut self.started_at_ms,
            &mut self.elapsed_ms,
            now_ms,
        );
    }
    pub fn reset(&mut self) {
        (
            self.running,
            self.started_at_ms,
            self.elapsed_ms,
            self.finished,
        ) = (false, 0, 0, false);
    }
    pub fn tick(&mut self, now_ms: u64) -> Option<FinishAction> {
        let done = self.running
            && elapsed_now(true, self.started_at_ms, self.elapsed_ms, now_ms) >= self.duration_ms;
        done.then(|| {
            (self.elapsed_ms, self.running, self.finished) = (self.duration_ms, false, true);
            self.finish_action.clone()
        })
    }
    pub fn remaining_ms(&self, now_ms: u64) -> u64 {
        if self.finished {
            return 0;
        }
        let el = elapsed_now(self.running, self.started_at_ms, self.elapsed_ms, now_ms);
        self.duration_ms.saturating_sub(el)
    }
    pub fn compact_state(&self, now_ms: u64) -> Value {
        json!({
            "type": "timer", "running": self.running, "startedAtMs": self.started_at_ms,
            "elapsedMs": self.elapsed_ms, "durationMs": self.duration_ms,
            "finished": self.finished, "remainingMs": self.remaining_ms(now_ms),
        })
    }
    pub fn format_legacy(&self, now_ms: u64) -> String {
        let s = self.remaining_ms(now_ms).div_ceil(1000);
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StopwatchState {
    pub running: bool,
    pub started_at_ms: u64,
    pub elapsed_ms: u64,
}
impl StopwatchState {
    pub fn tap(&mut self, now_ms: u64) {
        toggle_run(
            &mut self.running,
            &mut self.started_at_ms,
            &mut self.elapsed_ms,
            now_ms,
        );
    }
    pub fn reset(&mut self) {
        (self.running, self.started_at_ms, self.elapsed_ms) = (false, 0, 0);
    }
    pub fn elapsed_total_ms(&self, now_ms: u64) -> u64 {
        elapsed_now(self.running, self.started_at_ms, self.elapsed_ms, now_ms)
    }
    pub fn compact_state(&self, now_ms: u64) -> Value {
        json!({
            "type": "stopwatch", "running": self.running, "startedAtMs": self.started_at_ms,
            "elapsedMs": self.elapsed_ms, "currentElapsedMs": self.elapsed_total_ms(now_ms),
        })
    }
    pub fn format_legacy(&self, now_ms: u64) -> String {
        let s = self.elapsed_total_ms(now_ms) / 1000;
        let (h, m, sec) = (s / 3600, (s % 3600) / 60, s % 60);
        if h > 0 {
            format!("{h:02}:{m:02}:{sec:02}")
        } else {
            format!("{m:02}:{sec:02}")
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CounterState {
    pub step: i64,
    pub start_value: i64,
    pub label: String,
    pub count: i64,
}
impl Default for CounterState {
    fn default() -> Self {
        Self::new(1, 0, "Licznik".into())
    }
}
impl CounterState {
    pub fn new(step: i64, start_value: i64, label: String) -> Self {
        Self {
            step,
            start_value,
            label,
            count: start_value,
        }
    }
    pub fn tap(&mut self) {
        self.count += self.step;
    }
    pub fn double_tap(&mut self) {
        self.count -= self.step;
    }
    pub fn reset(&mut self) {
        self.count = self.start_value;
    }
    pub fn compact_state(&self) -> Value {
        json!({ "type": "counter", "count": self.count, "step": self.step, "label": self.label })
    }
    pub fn format_legacy(&self) -> String {
        self.count.to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    Clock,
    Timer,
    Stopwatch,
    Counter,
}
impl std::str::FromStr for ToolKind {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, ()> {
        match s {
            "tool-clock" => Ok(Self::Clock),
            "tool-timer" => Ok(Self::Timer),
            "tool-stopwatch" => Ok(Self::Stopwatch),
            "tool-counter" => Ok(Self::Counter),
            _ => Err(()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum ToolState {
    #[serde(rename = "clock")]
    Clock,
    #[serde(rename = "timer")]
    Timer(TimerState),
    #[serde(rename = "stopwatch")]
    Stopwatch(StopwatchState),
    #[serde(rename = "counter")]
    Counter(CounterState),
}

fn arg_i64(a: &Value, k: &str) -> Option<i64> {
    a.get(k)
        .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()))
}
fn arg_str<'a>(a: &'a Value, k: &str) -> Option<&'a str> {
    a.get(k).and_then(Value::as_str)
}
fn parse_finish(a: &Value) -> Option<FinishAction> {
    Some(match arg_str(a, "finish_action")? {
        "play" => FinishAction::Play(arg_str(a, "sound_path").unwrap_or("").into()),
        "board" => FinishAction::Board(arg_i64(a, "board_id").unwrap_or(0)),
        _ => FinishAction::None,
    })
}
fn parse_cmd(cmd: Option<&str>) -> Value {
    cmd.and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or(Value::Null)
}
fn parse_dur(a: &Value) -> Option<u64> {
    let v = a.get("duration")?;
    v.as_u64()
        .map(|n| n * 1000)
        .or_else(|| parse_duration_ms(v.as_str()?))
}

impl ToolState {
    pub fn from_config(kind: &str, command: Option<&str>) -> Self {
        let a = parse_cmd(command);
        match kind {
            "tool-timer" => Self::Timer(TimerState::new(
                parse_dur(&a).unwrap_or(300_000),
                parse_finish(&a).unwrap_or(FinishAction::None),
            )),
            "tool-stopwatch" => Self::Stopwatch(StopwatchState::default()),
            "tool-counter" => Self::Counter(CounterState::new(
                arg_i64(&a, "step").unwrap_or(1),
                arg_i64(&a, "start_value").unwrap_or(0),
                arg_str(&a, "label").unwrap_or("Licznik").into(),
            )),
            _ => Self::Clock,
        }
    }
    pub fn update_config(&mut self, kind: &str, command: Option<&str>) {
        let a = parse_cmd(command);
        match (self, kind) {
            (Self::Timer(t), "tool-timer") => {
                if let Some(d) = parse_dur(&a).filter(|_| !t.running && t.elapsed_ms == 0) {
                    t.duration_ms = d;
                }
                if let Some(act) = parse_finish(&a) {
                    t.finish_action = act;
                }
            }
            (Self::Counter(c), "tool-counter") => {
                if let Some(s) = arg_i64(&a, "step") {
                    c.step = s;
                }
                if let Some(s) = arg_i64(&a, "start_value") {
                    c.start_value = s;
                }
                if let Some(l) = arg_str(&a, "label") {
                    c.label = l.into();
                }
            }
            _ => {}
        }
    }
    pub fn compact_state(&self, now_ms: u64) -> Value {
        match self {
            Self::Clock => json!({ "type": "clock" }),
            Self::Timer(t) => t.compact_state(now_ms),
            Self::Stopwatch(s) => s.compact_state(now_ms),
            Self::Counter(c) => c.compact_state(),
        }
    }
    pub(crate) fn is_running(&self) -> bool {
        matches!(self, Self::Timer(t) if t.running)
            || matches!(self, Self::Stopwatch(s) if s.running)
    }
    pub(crate) fn running_label(&self, now_ms: u64) -> Option<String> {
        match self {
            Self::Timer(t) if t.running => Some(t.format_legacy(now_ms)),
            Self::Stopwatch(s) if s.running => Some(s.format_legacy(now_ms)),
            _ => None,
        }
    }
}

pub fn parse_duration_ms(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let parts: Option<Vec<u64>> = s.split(':').map(|p| p.trim().parse().ok()).collect();
    let secs = match parts?.as_slice() {
        [s] => *s,
        [m, s] => m * 60 + s,
        [h, m, s] => h * 3600 + m * 60 + s,
        _ => return None,
    };
    Some(secs * 1000)
}
