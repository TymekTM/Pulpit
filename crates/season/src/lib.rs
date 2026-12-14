//! Seasonal skin producer (`season` and `season-countdown`).

use chrono::{Datelike, Local, NaiveDate};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::sync::{mpsc, watch};

pub const SETTING_KEY: &str = "season";
pub const KEY_SEASON: &str = "season";
pub const KEY_COUNTDOWN: &str = "season-countdown";
type S = &'static str;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Auto,
    Force(Season),
    Off,
}
impl Mode {
    pub const ALL: [Mode; 6] = [
        Mode::Auto,
        Mode::Off,
        Mode::Force(Season::Christmas),
        Mode::Force(Season::Halloween),
        Mode::Force(Season::Easter),
        Mode::Force(Season::Valentines),
    ];
    pub fn from_name(s: &str) -> Option<Mode> {
        match s {
            "auto" => Some(Self::Auto),
            "off" => Some(Self::Off),
            "on" => Some(Self::Force(Season::Christmas)),
            other => Season::from_wire(other).map(Self::Force),
        }
    }
    pub fn parse(s: Option<&str>) -> Mode {
        s.and_then(Self::from_name).unwrap_or_default()
    }
    pub fn from_editor_json(stored: &Value) -> Mode {
        Self::parse(stored.get(SETTING_KEY).and_then(Value::as_str))
    }
    pub fn as_str(self) -> S {
        match self {
            Self::Auto => "auto",
            Self::Off => "off",
            Self::Force(s) => s.wire_name(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Season {
    Christmas,
    Halloween,
    Easter,
    Valentines,
    Off,
}
const WIRE: [(Season, S); 4] = [
    (Season::Christmas, "christmas"),
    (Season::Halloween, "halloween"),
    (Season::Easter, "easter"),
    (Season::Valentines, "valentines"),
];
impl Season {
    pub fn wire_name(self) -> S {
        WIRE.iter().find(|x| x.0 == self).map_or("off", |x| x.1)
    }
    pub fn from_wire(s: &str) -> Option<Season> {
        WIRE.iter().find(|x| x.1 == s).map(|x| x.0)
    }
}

pub fn in_christmas_season(date: NaiveDate) -> bool {
    date.month() == 12 || (date.month() == 1 && date.day() <= 6)
}
pub fn easter_sunday(y: i32) -> NaiveDate {
    let (a, b, c) = (y % 19, y / 100, y % 100);
    let (d, e, f) = (b / 4, b % 4, (b + 8) / 25);
    let h = (19 * a + b - d - (b - f + 1) / 3 + 15) % 30;
    let l = (32 + 2 * e + 2 * (c / 4) - h - c % 4) % 7;
    let n = h + l - 7 * ((a + 11 * h + 22 * l) / 451) + 114;
    NaiveDate::from_ymd_opt(y, (n / 31) as u32, (n % 31 + 1) as u32).expect("valid date")
}
pub fn season_on(date: NaiveDate) -> Season {
    let ed = (date - easter_sunday(date.year())).num_days();
    match (date.month(), date.day()) {
        _ if in_christmas_season(date) => Season::Christmas,
        (2, 10..=14) => Season::Valentines,
        (10, 25..) | (11, 1) => Season::Halloween,
        _ if (-7..=1).contains(&ed) => Season::Easter,
        _ => Season::Off,
    }
}
pub fn resolve(mode: Mode, date: NaiveDate) -> Season {
    match mode {
        Mode::Force(s) => s,
        Mode::Off => Season::Off,
        Mode::Auto => season_on(date),
    }
}
pub fn days_until_wigilia(date: NaiveDate) -> i64 {
    let y = date.year() + i32::from((date.month(), date.day()) > (12, 24));
    (NaiveDate::from_ymd_opt(y, 12, 24).expect("valid date") - date).num_days()
}
pub fn snapshot(mode: Mode, date: NaiveDate) -> Value {
    let cd = pulpit_i18n::season_countdown(days_until_wigilia(date));
    json!({ KEY_SEASON: resolve(mode, date).wire_name(), KEY_COUNTDOWN: cd })
}
pub fn input_declarations() -> Vec<(S, S, S, Option<S>)> {
    vec![(KEY_COUNTDOWN, "gifts", "#2f7d4a", Some("custom-value"))]
}
pub fn today() -> NaiveDate {
    Local::now().date_naive()
}
pub fn spawn_push(mut mode: watch::Receiver<Mode>) -> mpsc::UnboundedReceiver<Value> {
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut live = true;
        while tx
            .send(snapshot(*mode.borrow_and_update(), today()))
            .is_ok()
        {
            tokio::select! {
                c = mode.changed(), if live => live = c.is_ok(),
                _ = tokio::time::sleep(Duration::from_secs(300)) => {}
            }
        }
        tracing::debug!("season push channel closed");
    });
    rx
}
pub fn spawn_push_fixed(mode: Mode) -> mpsc::UnboundedReceiver<Value> {
    spawn_push(watch::channel(mode).1)
}

#[cfg(test)]
mod tests {
    use super::{Mode as M, Season::*, *};
    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }
    #[test]
    fn calendar_modes_and_countdown() {
        for (y, m, day) in [
            (2024, 3, 31),
            (2025, 4, 20),
            (2026, 4, 5),
            (2027, 3, 28),
            (2038, 4, 25),
            (2285, 3, 22),
        ] {
            assert_eq!(easter_sunday(y), d(y, m, day));
        }
        let day = chrono::Duration::days(1);
        for (s, e, w) in [
            (d(2026, 12, 1), d(2027, 1, 6), Christmas),
            (d(2027, 2, 10), d(2027, 2, 14), Valentines),
            (d(2026, 3, 29), d(2026, 4, 6), Easter),
            (d(2026, 10, 25), d(2026, 11, 1), Halloween),
        ] {
            for (dt, want) in [(s - day, Off), (s, w), (e, w), (e + day, Off)] {
                assert_eq!(season_on(dt), want);
                assert_eq!(in_christmas_season(dt), want == Christmas);
            }
        }
        for (m, dt, w) in [
            (M::Auto, d(2026, 7, 1), Off),
            (M::Force(Christmas), d(2026, 7, 1), Christmas),
            (M::Force(Halloween), d(2026, 12, 10), Halloween),
            (M::Off, d(2026, 12, 10), Off),
        ] {
            assert_eq!(resolve(m, dt), w);
        }
        assert_eq!(M::parse(None), M::Auto);
        assert_eq!(M::parse(Some("bogus")), M::Auto);
        assert_eq!(M::parse(Some("on")), M::Force(Christmas));
        assert_eq!(M::from_name("bogus"), None);
        assert_eq!(M::from_editor_json(&Value::Null), M::Auto);
        assert_eq!(M::from_editor_json(&json!({"season": "off"})), M::Off);
        for m in M::ALL {
            assert_eq!(M::parse(Some(m.as_str())), m);
        }
        for (y, m, day, n) in [
            (2026, 12, 23, 1),
            (2026, 12, 24, 0),
            (2026, 12, 25, 364),
            (2026, 11, 8, 46),
            (2027, 12, 25, 365),
        ] {
            assert_eq!(days_until_wigilia(d(y, m, day)), n);
        }
        let snap = snapshot(M::Auto, d(2026, 12, 20));
        assert_eq!(snap["season"], "christmas");
        assert_eq!(snap["season-countdown"], "4 days");
        assert_eq!(snapshot(M::Off, d(2026, 12, 20))["season"], "off");
    }
    #[tokio::test(start_paused = true)]
    async fn push_and_fixed_tick() {
        let (tx, rx) = watch::channel(M::Off);
        let mut p = spawn_push(rx);
        assert_eq!(p.recv().await.unwrap()["season"], "off");
        tx.send(M::Force(Christmas)).unwrap();
        assert_eq!(p.recv().await.unwrap()["season"], "christmas");
        let mut f = spawn_push_fixed(M::Force(Christmas));
        for _ in 0..2 {
            assert_eq!(f.recv().await.unwrap()["season"], "christmas");
        }
    }
}
