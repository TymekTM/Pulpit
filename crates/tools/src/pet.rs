//! Server-side desk pet (tamagotchi) simulation, persistence and push relay.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

const M: i64 = 60_000;
const H: i64 = 3_600_000;
const STEP_MS: i64 = M;
const ABSENCE_GAP_MS: i64 = 5 * M;
const POO_MIN_MS: f64 = 45.0 * M as f64;
const POO_MAX_MS: f64 = 90.0 * M as f64;
const PUSH_EVERY_MS: i64 = 15_000;

pub const RATE_FOOD: f64 = 22.0;
pub const RATE_FUN: f64 = 16.0;
pub const RATE_REST: f64 = 10.0;
pub const RATE_CLEAN: f64 = 5.0;
pub const RATE_CLEAN_PER_POO: f64 = 7.0;
pub const RATE_REST_GAIN_ASLEEP: f64 = 35.0;
pub const RATE_FOOD_ASLEEP: f64 = RATE_FOOD * 0.4;
pub const RATE_FUN_ASLEEP: f64 = RATE_FUN * 0.4;
pub const HATCH_MS: i64 = 3 * M;
pub const HATCHING_MS: i64 = 45_000;
pub const GROW_MS: i64 = 24 * H;
pub const NEGLECT_DEATH_MS: i64 = 12 * H;
pub const OFFLINE_MAX_MS: i64 = 18 * H;
pub const MAX_POOS: u32 = 3;
pub const SPECIES: [&str; 5] = ["blob", "cat", "frog", "chick", "axolotl"];

pub fn normalize_species(v: &str) -> &'static str {
    SPECIES.iter().copied().find(|s| *s == v).unwrap_or("blob")
}
pub fn is_pet_action(kind: &str) -> bool {
    kind == "pet"
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pet {
    pub v: u32,
    pub created: i64,
    pub last_tick: i64,
    pub hatched_at: Option<i64>,
    pub died_at: Option<i64>,
    pub species: String,
    pub food: f64,
    pub fun: f64,
    pub rest: f64,
    pub clean: f64,
    pub poos: u32,
    pub sleeping: bool,
    pub next_poo_at: i64,
    pub neglect_ms: i64,
    pub generations: u32,
    pub best_age_ms: i64,
    pub cares: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PetEvent {
    Hatch,
    Grow,
    Poo,
    Sleep,
    Wake,
    Die,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PetAction {
    Feed,
    Play,
    Clean,
    NewEgg,
}

fn poo_delay(rng: &mut dyn FnMut() -> f64) -> i64 {
    (POO_MIN_MS + rng() * (POO_MAX_MS - POO_MIN_MS)) as i64
}
fn finite_num(v: &Value, k: &str) -> Option<f64> {
    v.get(k).and_then(Value::as_f64).filter(|n| n.is_finite())
}
fn stat_num(v: &Value, k: &str, def: f64) -> f64 {
    finite_num(v, k).unwrap_or(def).clamp(0.0, 100.0)
}
fn step_pet(pet: &mut Pet, now: i64, rng: &mut dyn FnMut() -> f64) -> Vec<PetEvent> {
    if now - pet.last_tick > ABSENCE_GAP_MS {
        pet.catch_up_absence(now, rng)
    } else {
        pet.advance(now, rng, false)
    }
}

impl Pet {
    pub fn egg(
        now: i64,
        generations: u32,
        best_age_ms: i64,
        species: Option<&str>,
        rng: &mut dyn FnMut() -> f64,
    ) -> Self {
        let sp = species.map(normalize_species).unwrap_or_else(|| {
            SPECIES[((rng() * SPECIES.len() as f64) as usize).min(SPECIES.len() - 1)]
        });
        Self {
            v: 1,
            created: now,
            last_tick: now,
            hatched_at: None,
            died_at: None,
            species: sp.into(),
            food: 100.0,
            fun: 100.0,
            rest: 100.0,
            clean: 100.0,
            poos: 0,
            sleeping: false,
            next_poo_at: now + poo_delay(rng),
            neglect_ms: 0,
            generations,
            best_age_ms,
            cares: 0,
        }
    }
    pub fn phase(&self, now: i64) -> &'static str {
        if self.died_at.is_some() {
            return "dead";
        }
        match self.hatched_at {
            None if now >= self.created + HATCH_MS - HATCHING_MS => "hatching",
            None => "egg",
            Some(h) if now >= h + GROW_MS => "adult",
            Some(_) => "baby",
        }
    }
    pub fn mood(&self) -> &'static str {
        match () {
            _ if self.died_at.is_some() => "dead",
            _ if self.sleeping => "sleepy",
            _ if self.clean < 20.0 || self.poos >= MAX_POOS => "dirty",
            _ if self.food < 20.0 => "hungry",
            _ if self.rest < 20.0 => "sleepy",
            _ if self.fun < 20.0 => "sad",
            _ if (self.food + self.fun + self.rest + self.clean) / 4.0 < 45.0 => "neutral",
            _ => "happy",
        }
    }
    pub fn age(&self, now: i64) -> i64 {
        self.hatched_at
            .map_or(0, |h| (self.died_at.unwrap_or(now) - h).max(0))
    }

    pub fn advance(
        &mut self,
        now: i64,
        rng: &mut dyn FnMut() -> f64,
        offline: bool,
    ) -> Vec<PetEvent> {
        let (mut events, mut t) = (Vec::new(), self.last_tick);
        let mut was_baby = self.hatched_at.is_some() && self.phase(t) == "baby";
        while t < now && self.died_at.is_none() {
            let dt = STEP_MS.min(now - t);
            t += dt;
            let hrs = dt as f64 / H as f64;
            let Some(hatched_at) = self.hatched_at else {
                if t >= self.created + HATCH_MS {
                    (self.hatched_at, was_baby) = (Some(self.created + HATCH_MS), true);
                    events.push(PetEvent::Hatch);
                }
                continue;
            };
            let drain = |v: &mut f64, r: f64| *v = (*v - r * hrs).max(0.0);
            if self.sleeping {
                self.rest = (self.rest + RATE_REST_GAIN_ASLEEP * hrs).clamp(0.0, 100.0);
                drain(&mut self.food, RATE_FOOD_ASLEEP);
                drain(&mut self.fun, RATE_FUN_ASLEEP);
                if self.rest >= 100.0 {
                    self.sleeping = false;
                    events.push(PetEvent::Wake);
                }
            } else {
                drain(&mut self.food, RATE_FOOD);
                drain(&mut self.fun, RATE_FUN);
                drain(&mut self.rest, RATE_REST);
                drain(
                    &mut self.clean,
                    RATE_CLEAN + self.poos as f64 * RATE_CLEAN_PER_POO,
                );
                if self.rest <= 5.0 {
                    self.sleeping = true;
                    events.push(PetEvent::Sleep);
                }
            }
            if t >= self.next_poo_at {
                if !self.sleeping && self.food > 15.0 && self.poos < MAX_POOS {
                    self.poos += 1;
                    events.push(PetEvent::Poo);
                }
                self.next_poo_at = t + poo_delay(rng);
            }
            if was_baby && self.phase(t) == "adult" {
                was_baby = false;
                events.push(PetEvent::Grow);
            }
            let bottomed = [self.food, self.fun, self.rest, self.clean]
                .iter()
                .any(|&x| x <= 0.0);
            if !offline && bottomed {
                self.neglect_ms += dt;
                if self.neglect_ms >= NEGLECT_DEATH_MS {
                    (self.neglect_ms, self.died_at, self.sleeping) =
                        (NEGLECT_DEATH_MS, Some(t), false);
                    self.best_age_ms = self.best_age_ms.max(t - hatched_at);
                    events.push(PetEvent::Die);
                }
            }
        }
        self.last_tick = now;
        events
    }

    pub fn catch_up_absence(&mut self, now: i64, rng: &mut dyn FnMut() -> f64) -> Vec<PetEvent> {
        let events = self.advance(now.min(self.last_tick + OFFLINE_MAX_MS), rng, true);
        self.last_tick = now.max(self.last_tick);
        events
    }
    pub fn blocked(&self, action: PetAction, now: i64) -> Option<&'static str> {
        if action == PetAction::NewEgg {
            return self.died_at.is_none().then_some("alive");
        }
        match self.phase(now) {
            "dead" => return Some("dead"),
            "egg" | "hatching" => return Some("egg"),
            _ => {}
        }
        match action {
            PetAction::Feed if self.food >= 92.0 => Some("full"),
            PetAction::Play if self.sleeping => Some("asleep"),
            PetAction::Play if self.food <= 8.0 => Some("hungry"),
            PetAction::Play if self.rest <= 8.0 => Some("tired"),
            PetAction::Clean if self.clean >= 100.0 && self.poos == 0 => Some("clean"),
            _ => None,
        }
    }
    pub fn apply(
        &mut self,
        action: PetAction,
        now: i64,
        rng: &mut dyn FnMut() -> f64,
    ) -> Result<(), &'static str> {
        if let Some(reason) = self.blocked(action, now) {
            return Err(reason);
        }
        match action {
            PetAction::NewEgg => {
                *self = Self::egg(now, self.generations + 1, self.best_age_ms, None, rng)
            }
            PetAction::Feed => {
                (self.food, self.sleeping) = ((self.food + 26.0).min(100.0), false);
                self.cares += 1;
            }
            PetAction::Play => {
                self.fun = (self.fun + 22.0).min(100.0);
                self.food = (self.food - 6.0).max(0.0);
                self.rest = (self.rest - 8.0).max(0.0);
                self.cares += 1;
            }
            PetAction::Clean => {
                (self.poos, self.clean, self.fun) = (0, 100.0, (self.fun + 4.0).min(100.0));
                self.cares += 1;
            }
        }
        Ok(())
    }
    pub fn snapshot(&self, now: i64) -> Value {
        let (stage, mood, sp) = (
            self.phase(now),
            self.mood(),
            normalize_species(&self.species),
        );
        let ml = if stage == "dead" {
            "R.I.P."
        } else {
            tr_mood(mood)
        };
        json!({
            "species": sp, "stage": stage, "mood": mood,
            "activity": if self.sleeping { "sleep" } else { "idle" },
            "poos": self.poos, "sleeping": self.sleeping,
            "food": self.food.round() as i64, "fun": self.fun.round() as i64,
            "rest": self.rest.round() as i64, "clean": self.clean.round() as i64,
            "ageMs": self.age(now), "generations": self.generations,
            "label": format!("{} · {}", tr_species(sp), ml),
        })
    }
    pub fn from_saved(v: &Value) -> Option<Self> {
        let (created, last_tick) = (
            finite_num(v, "created")? as i64,
            finite_num(v, "lastTick")? as i64,
        );
        let died_at = finite_num(v, "diedAt").map(|n| n as i64);
        let u = |k, d: f64, lo: f64| finite_num(v, k).unwrap_or(d).floor().max(lo) as u32;
        let nn = |k| finite_num(v, k).unwrap_or(0.0).max(0.0) as i64;
        Some(Self {
            v: 1,
            created,
            last_tick,
            hatched_at: finite_num(v, "hatchedAt").map(|n| n as i64),
            died_at,
            species: normalize_species(v.get("species").and_then(Value::as_str).unwrap_or(""))
                .into(),
            food: stat_num(v, "food", 0.0),
            fun: stat_num(v, "fun", 0.0),
            rest: stat_num(v, "rest", 0.0),
            clean: stat_num(v, "clean", 0.0),
            poos: u("poos", 0.0, 0.0).min(MAX_POOS),
            sleeping: v.get("sleeping").and_then(Value::as_bool).unwrap_or(false)
                && died_at.is_none(),
            next_poo_at: finite_num(v, "nextPooAt")
                .map(|n| n as i64)
                .unwrap_or(last_tick + POO_MIN_MS as i64),
            neglect_ms: nn("neglectMs"),
            generations: u("generations", 1.0, 1.0),
            best_age_ms: nn("bestAgeMs"),
            cares: u("cares", 0.0, 0.0),
        })
    }
    fn from_snapshot(v: &Value, now: i64, rng: &mut dyn FnMut() -> f64) -> Option<Self> {
        let (sp, stage) = (v.get("species")?.as_str()?, v.get("stage")?.as_str()?);
        let gens = finite_num(v, "generations").unwrap_or(1.0).floor().max(1.0) as u32;
        let mut pet = Self::egg(now, gens, 0, Some(sp), rng);
        if matches!(stage, "egg" | "hatching") {
            return Some(pet);
        }
        let age = finite_num(v, "ageMs").unwrap_or(0.0).max(0.0) as i64;
        let h = now - age;
        (pet.created, pet.hatched_at) = (h - HATCH_MS, Some(h));
        if stage == "dead" {
            (pet.died_at, pet.best_age_ms) = (Some(now), age);
            return Some(pet);
        }
        (pet.food, pet.fun, pet.rest, pet.clean) = (
            stat_num(v, "food", 100.0),
            stat_num(v, "fun", 100.0),
            stat_num(v, "rest", 100.0),
            stat_num(v, "clean", 100.0),
        );
        pet.poos = (finite_num(v, "poos").unwrap_or(0.0).max(0.0) as u32).min(MAX_POOS);
        pet.sleeping = v.get("sleeping").and_then(Value::as_bool).unwrap_or(false);
        Some(pet)
    }
}

type S = &'static str;
fn tr_table(k: &str, rows: &[(S, S, S)], def: (S, S)) -> S {
    let (en, pl) = rows.iter().find(|r| r.0 == k).map_or(def, |r| (r.1, r.2));
    pulpit_i18n::tr(en, pl)
}
fn tr_mood(m: &str) -> &'static str {
    const T: &[(&str, &str, &str)] = &[
        ("happy", "Beaming", "Promienne"),
        ("sad", "Bored", "Znudzone"),
        ("hungry", "Hungry", "Głodne"),
        ("sleepy", "Sleepy", "Śpiące"),
        ("dirty", "Needs a bath", "Wymaga kąpieli"),
        ("dead", "R.I.P.", "R.I.P."),
    ];
    tr_table(m, T, ("Content", "Zadowolone"))
}
fn tr_species(s: &str) -> &'static str {
    const T: &[(&str, &str, &str)] = &[
        ("cat", "Cat", "Kot"),
        ("frog", "Frog", "Żaba"),
        ("chick", "Chick", "Kurczak"),
        ("axolotl", "Axolotl", "Aksolotl"),
    ];
    tr_table(s, T, ("Blob", "Kleks"))
}
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

struct Inner {
    pet: Pet,
    adoptable: bool,
    last_push: i64,
    last_look: (&'static str, &'static str, u32, bool),
}
pub struct PetManager {
    store_path: PathBuf,
    inner: Mutex<Inner>,
    change_tx: UnboundedSender<Value>,
}

impl PetManager {
    pub fn new(store_path: PathBuf, change_tx: UnboundedSender<Value>, now: i64) -> Self {
        Self::with_rng(store_path, change_tx, now, &mut rand::random::<f64>)
    }
    fn with_rng(
        store_path: PathBuf,
        change_tx: UnboundedSender<Value>,
        now: i64,
        rng: &mut dyn FnMut() -> f64,
    ) -> Self {
        let restored = std::fs::read_to_string(&store_path)
            .ok()
            .and_then(|c| serde_json::from_str::<Value>(&c).ok())
            .and_then(|v| Pet::from_saved(&v).or_else(|| Pet::from_snapshot(&v, now, rng)));
        let adoptable = restored.is_none();
        let mut pet = restored.unwrap_or_else(|| Pet::egg(now, 1, 0, None, rng));
        step_pet(&mut pet, now, rng);
        let mgr = Self {
            store_path,
            inner: Mutex::new(Inner {
                pet,
                adoptable,
                last_push: i64::MIN,
                last_look: ("", "", 0, false),
            }),
            change_tx,
        };
        mgr.persist(&mgr.inner.lock().unwrap().pet);
        mgr
    }
    pub fn get(&self) -> Option<Value> {
        Some(self.inner.lock().unwrap().pet.snapshot(now_ms()))
    }
    pub fn pet(&self) -> Pet {
        self.inner.lock().unwrap().pet.clone()
    }
    pub fn gesture(&self, gesture: &str) {
        self.gesture_at(gesture, now_ms(), &mut rand::random::<f64>);
    }
    fn gesture_at(&self, gesture: &str, now: i64, rng: &mut dyn FnMut() -> f64) {
        let mut inner = self.inner.lock().unwrap();
        let action = match gesture {
            "tap" => PetAction::Feed,
            "double-tap" => PetAction::Play,
            "long-press" if inner.pet.died_at.is_some() => PetAction::NewEgg,
            "long-press" => PetAction::Clean,
            _ => return,
        };
        step_pet(&mut inner.pet, now, rng);
        if inner.pet.apply(action, now, rng).is_ok() {
            inner.adoptable = false;
            self.push_locked(&mut inner, now);
        }
    }
    pub fn adopt(&self, saved: &Value) -> bool {
        self.adopt_at(saved, now_ms(), &mut rand::random::<f64>)
    }
    fn adopt_at(&self, saved: &Value, now: i64, rng: &mut dyn FnMut() -> f64) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let Some(mut pet) = inner.adoptable.then(|| Pet::from_saved(saved)).flatten() else {
            return false;
        };
        pet.catch_up_absence(now, rng);
        (inner.pet, inner.adoptable) = (pet, false);
        self.push_locked(&mut inner, now);
        true
    }
    pub fn tick(&self) {
        self.tick_at(now_ms(), &mut rand::random::<f64>);
    }
    fn tick_at(&self, now: i64, rng: &mut dyn FnMut() -> f64) {
        let mut inner = self.inner.lock().unwrap();
        let evs = step_pet(&mut inner.pet, now, rng);
        let look = look_of(&inner.pet, now);
        if !evs.is_empty()
            || look != inner.last_look
            || now.saturating_sub(inner.last_push) >= PUSH_EVERY_MS
        {
            self.push_locked(&mut inner, now);
        }
    }
    fn push_locked(&self, inner: &mut Inner, now: i64) {
        (inner.last_push, inner.last_look) = (now, look_of(&inner.pet, now));
        self.persist(&inner.pet);
        let _ = self
            .change_tx
            .send(json!({ "pet": inner.pet.snapshot(now) }));
    }
    fn persist(&self, pet: &Pet) {
        if let Some(p) = self.store_path.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        match serde_json::to_vec_pretty(pet) {
            Ok(b) => {
                if let Err(e) = pulpit_db::write_atomic(&self.store_path, &b) {
                    tracing::warn!("pet.json write failed: {e}");
                }
            }
            Err(e) => tracing::warn!("pet state serialization failed: {e}"),
        }
    }
}

fn look_of(pet: &Pet, now: i64) -> (&'static str, &'static str, u32, bool) {
    (pet.phase(now), pet.mood(), pet.poos, pet.sleeping)
}

pub type SharedPetManager = Arc<PetManager>;

pub fn spawn_pet(store_path: PathBuf) -> (Arc<PetManager>, UnboundedReceiver<Value>) {
    let (tx, rx) = unbounded_channel();
    let mgr = Arc::new(PetManager::new(store_path, tx, now_ms()));
    let ticker = mgr.clone();
    tokio::spawn(async move {
        let mut iv = tokio::time::interval(Duration::from_secs(1));
        iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            iv.tick().await;
            ticker.tick();
        }
    });
    (mgr, rx)
}

#[cfg(test)]
mod tests {
    use super::*;
    const T0: i64 = 1_700_000_000_000;
    fn z() -> f64 {
        0.0
    }
    fn baby() -> Pet {
        let mut p = Pet::egg(T0 - HATCH_MS, 1, 0, Some("blob"), &mut z);
        p.advance(T0, &mut z, false);
        p.next_poo_at = T0 + POO_MIN_MS as i64;
        p
    }
    fn adv(p: &mut Pet, to: i64) -> Vec<PetEvent> {
        p.advance(to, &mut z, false)
    }

    #[test]
    fn lifecycle_drain_sleep_poos_and_death() {
        let mut egg = Pet::egg(T0, 1, 0, None, &mut z);
        assert_eq!(egg.phase(T0), "egg");
        assert_eq!(egg.phase(T0 + HATCH_MS - HATCHING_MS + 1), "hatching");
        assert_eq!(adv(&mut egg, T0 + HATCH_MS), vec![PetEvent::Hatch]);
        assert_eq!(
            (egg.hatched_at, egg.phase(T0 + HATCH_MS), egg.food),
            (Some(T0 + HATCH_MS), "baby", 100.0)
        );

        let mut p = baby();
        p.next_poo_at = T0 + 10 * H;
        adv(&mut p, T0 + H);
        for (got, want) in [
            (p.food, 100.0 - RATE_FOOD),
            (p.fun, 100.0 - RATE_FUN),
            (p.rest, 100.0 - RATE_REST),
            (p.clean, 100.0 - RATE_CLEAN),
        ] {
            assert!((got - want).abs() < 1e-6);
        }
        let mut dirty = baby();
        (dirty.poos, dirty.next_poo_at) = (2, T0 + 10 * H);
        adv(&mut dirty, T0 + H);
        assert!((dirty.clean - (100.0 - RATE_CLEAN - 2.0 * RATE_CLEAN_PER_POO)).abs() < 1e-6);

        let (mut g, mut evs) = (baby(), Vec::new());
        for i in 1..=24 {
            (g.food, g.fun, g.rest, g.clean) = (100.0, 100.0, 100.0, 100.0);
            evs.extend(adv(&mut g, T0 + i * H));
        }
        assert_eq!(g.phase(T0 + 24 * H), "adult");
        assert_eq!(evs.iter().filter(|e| **e == PetEvent::Grow).count(), 1);

        let mut s = baby();
        s.rest = 5.1;
        assert!(adv(&mut s, T0 + M).contains(&PetEvent::Sleep) && s.sleeping);
        assert!(adv(&mut s, T0 + 3 * H).contains(&PetEvent::Wake) && !s.sleeping && s.rest > 95.0);
        let mut nap = baby();
        (nap.sleeping, nap.rest, nap.poos, nap.next_poo_at) = (true, 0.0, 2, T0 + M);
        adv(&mut nap, T0 + H);
        assert_eq!((nap.clean, nap.poos, nap.sleeping), (100.0, 2, true));

        let mut poo = baby();
        poo.next_poo_at = T0 + 2 * M;
        assert!(adv(&mut poo, T0 + 3 * M).contains(&PetEvent::Poo));
        assert_eq!(
            (poo.poos, poo.next_poo_at),
            (1, T0 + 2 * M + POO_MIN_MS as i64)
        );
        for (poos, food) in [(MAX_POOS, 100.0), (0, 10.0)] {
            let mut x = baby();
            (x.poos, x.food, x.next_poo_at) = (poos, food, T0 + M);
            assert!(!adv(&mut x, T0 + 2 * M).contains(&PetEvent::Poo));
        }

        let dire = || {
            let mut x = baby();
            (x.food, x.fun, x.rest, x.clean) = (0.0, 0.0, 0.0, 0.0);
            x
        };
        let (mut alive, mut dead) = (dire(), dire());
        adv(&mut alive, T0 + 11 * H);
        assert_eq!(alive.died_at, None);
        assert!(adv(&mut dead, T0 + 12 * H).contains(&PetEvent::Die));
        assert_eq!(
            (dead.died_at, dead.best_age_ms, dead.mood()),
            (Some(T0 + 12 * H), 12 * H, "dead")
        );
        let frozen = dead.clone();
        adv(&mut dead, T0 + 30 * H);
        assert_eq!((dead.died_at, dead.food), (frozen.died_at, frozen.food));

        let mut away = baby();
        away.catch_up_absence(T0 + 7 * 24 * H, &mut z);
        assert_eq!((away.died_at, away.neglect_ms, away.food), (None, 0, 0.0));
    }

    #[test]
    fn care_actions_snapshot_and_saved_clamping() {
        pulpit_i18n::reset_locale();
        let mut p = baby();
        (p.food, p.sleeping) = (50.0, true);
        p.apply(PetAction::Feed, T0, &mut z).unwrap();
        assert_eq!((p.food, p.sleeping), (76.0, false));
        p.food = 95.0;
        assert_eq!(p.apply(PetAction::Feed, T0, &mut z), Err("full"));

        (p.food, p.fun, p.rest) = (50.0, 50.0, 50.0);
        p.apply(PetAction::Play, T0, &mut z).unwrap();
        assert_eq!((p.fun, p.food, p.rest), (72.0, 44.0, 42.0));
        p.sleeping = true;
        assert_eq!(p.apply(PetAction::Play, T0, &mut z), Err("asleep"));

        (p.poos, p.clean) = (2, 30.0);
        p.apply(PetAction::Clean, T0, &mut z).unwrap();
        assert_eq!((p.poos, p.clean), (0, 100.0));
        assert_eq!(p.apply(PetAction::Clean, T0, &mut z), Err("clean"));
        assert_eq!(p.apply(PetAction::NewEgg, T0, &mut z), Err("alive"));
        assert_eq!(
            Pet::egg(T0, 1, 0, None, &mut z).blocked(PetAction::Feed, T0),
            Some("egg")
        );

        (p.died_at, p.best_age_ms) = (Some(T0 + H), 5 * H);
        p.apply(PetAction::NewEgg, T0 + 2 * H, &mut || 0.99)
            .unwrap();
        assert_eq!(
            (p.generations, p.best_age_ms, p.hatched_at),
            (2, 5 * H, None)
        );
        assert_eq!(p.species, "axolotl");

        let s = baby().snapshot(T0);
        assert_eq!(
            (&s["species"], &s["stage"], &s["mood"]),
            (&json!("blob"), &json!("baby"), &json!("happy"))
        );
        assert_eq!((&s["food"], &s["generations"]), (&json!(100), &json!(1)));
        assert!(s["label"].as_str().unwrap().contains(" · "));

        let b = baby();
        assert_eq!(
            Pet::from_saved(&serde_json::to_value(&b).unwrap()).unwrap(),
            b
        );
        let wild = Pet::from_saved(&json!({"created": T0, "lastTick": T0, "food": 900, "fun": -5, "poos": 12, "species": "dragon", "generations": 0})).unwrap();
        assert_eq!(
            (wild.food, wild.fun, wild.poos, wild.generations),
            (100.0, 0.0, MAX_POOS, 1)
        );
        assert_eq!(wild.species, "blob");
        assert!(Pet::from_saved(&json!({"species": "cat"})).is_none());
    }

    #[test]
    fn manager_restart_gestures_budget_adopt_and_upgrade() {
        let dir = tempfile::tempdir().unwrap();
        let open = |name, now, r: &mut dyn FnMut() -> f64| {
            let (tx, rx) = unbounded_channel();
            (PetManager::with_rng(dir.path().join(name), tx, now, r), rx)
        };
        let (mgr, mut rx) = open("pet.json", T0, &mut z);
        mgr.tick_at(T0 + HATCH_MS, &mut z);
        assert_eq!(rx.try_recv().unwrap()["pet"]["stage"], "baby");
        mgr.gesture_at("double-tap", T0 + HATCH_MS + M, &mut z);
        let cared = mgr.pet();
        assert_eq!(cared.cares, 1);

        let (again, _) = open("pet.json", T0 + HATCH_MS + M + 5_000, &mut z);
        assert_eq!((again.pet().created, again.pet().cares), (cared.created, 1));
        assert!(!again.inner.lock().unwrap().adoptable);

        let (mgr_g, mut rx_g) = open("g.json", T0, &mut z);
        let now = T0 + HATCH_MS + H;
        mgr_g.tick_at(now, &mut z);
        mgr_g.gesture_at("tap", now, &mut z);
        assert!(mgr_g.pet().food > 99.0);
        mgr_g.gesture_at("long-press", now, &mut z);
        assert_eq!(mgr_g.pet().clean, 100.0);
        while rx_g.try_recv().is_ok() {}
        for s in 1..PUSH_EVERY_MS / 1000 {
            mgr_g.tick_at(now + s * 1000, &mut z);
        }
        assert!(rx_g.try_recv().is_err());
        mgr_g.tick_at(now + PUSH_EVERY_MS, &mut z);
        assert!(rx_g.try_recv().is_ok());

        mgr_g.inner.lock().unwrap().pet.died_at = Some(now);
        mgr_g.gesture_at("long-press", now + M, &mut z);
        let p = mgr_g.pet();
        assert_eq!((p.generations, p.hatched_at, p.died_at), (2, None, None));

        let (m2, _) = open("adopt.json", T0, &mut z);
        let mut old = baby();
        (old.species, old.generations) = ("frog".into(), 4);
        let old_v = serde_json::to_value(&old).unwrap();
        assert!(m2.adopt_at(&old_v, T0 + M, &mut z));
        assert_eq!(
            (m2.pet().species.as_str(), m2.pet().generations),
            ("frog", 4)
        );
        assert!(!m2.adopt_at(&old_v, T0 + M, &mut z));

        let (m3, _) = open("fresh.json", T0, &mut || 0.5);
        let (m3b, _) = open("fresh.json", T0 + 10_000, &mut z);
        assert_eq!(m3b.pet().species, m3.pet().species);
        assert!(!m3b.adopt_at(&old_v, T0 + M, &mut z));

        let p4 = dir.path().join("up.json");
        std::fs::write(&p4, r#"{"species":"cat","stage":"adult","food":40,"fun":60,"rest":70,"clean":80,"poos":1,"sleeping":false,"ageMs":90000000,"generations":3}"#).unwrap();
        let (m4, _) = open("up.json", T0, &mut z);
        let u = m4.pet();
        assert_eq!(
            (
                u.species.as_str(),
                u.generations,
                u.age(T0),
                u.phase(T0),
                u.food
            ),
            ("cat", 3, 90_000_000, "adult", 40.0)
        );
        assert!(std::fs::read_to_string(&p4)
            .unwrap()
            .contains("\"lastTick\""));
    }
}
