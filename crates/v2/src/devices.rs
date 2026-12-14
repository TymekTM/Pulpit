//! Paired devices (`devices.json`), one-time pairing codes, and M8 pair-requests.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rand::Rng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const PAIR_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ234567";
pub const PAIR_CODE_LEN: usize = 8;
pub const PAIR_CODE_TTL: Duration = Duration::from_secs(300);
pub const PAIR_DECIDED_GRACE: Duration = Duration::from_secs(5);
const MAX_FAILED_PAIR_ATTEMPTS: usize = 5;
const DIGEST_PREFIX: &str = "sha256:";

fn token_digest(token: &str) -> String {
    format!("{DIGEST_PREFIX}{:x}", Sha256::digest(token.as_bytes()))
}

fn is_digest(stored: &str) -> bool {
    stored
        .strip_prefix(DIGEST_PREFIX)
        .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub fn unix_now() -> u64 {
    crate::unix_millis() / 1000
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DeviceEntry {
    pub id: String,
    pub name: String,
    pub token: String,
    pub created: u64,
    pub last_seen: u64,
}

pub struct DeviceStore {
    path: PathBuf,
    entries: Mutex<Vec<DeviceEntry>>,
    last_touch_save: Mutex<Option<Instant>>,
}

impl DeviceStore {
    pub fn load(path: PathBuf) -> std::io::Result<Self> {
        let entries = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e),
        };
        let store = Self {
            path,
            entries: Mutex::new(entries),
            last_touch_save: Mutex::new(None),
        };
        store.migrate_plaintext_tokens();
        Ok(store)
    }

    fn migrate_plaintext_tokens(&self) {
        let mut entries = self.entries.lock().expect("device store poisoned");
        let mut migrated = 0;
        for entry in entries.iter_mut() {
            if !is_digest(&entry.token) {
                entry.token = token_digest(&entry.token);
                migrated += 1;
            }
        }
        if migrated > 0 {
            tracing::info!(
                migrated,
                "devices.json: plaintext tokens migrated to digests"
            );
            drop(entries);
            self.save();
        }
    }

    pub fn verify(&self, token: &str) -> Option<DeviceEntry> {
        let wanted = token_digest(token);
        self.entries
            .lock()
            .expect("device store poisoned")
            .iter()
            .find(|d| d.token == wanted)
            .cloned()
    }

    pub fn touch(&self, id: &str) -> Option<DeviceEntry> {
        self.update(id, None)
    }

    pub fn rename(&self, id: &str, name: &str) -> Option<DeviceEntry> {
        self.update(id, Some(name.to_string()))
    }

    fn update(&self, id: &str, name: Option<String>) -> Option<DeviceEntry> {
        let is_rename = name.is_some();
        let updated = {
            let mut entries = self.entries.lock().expect("device store poisoned");
            let entry = entries.iter_mut().find(|d| d.id == id)?;
            entry.last_seen = unix_now();
            if let Some(n) = name {
                entry.name = n;
            }
            entry.clone()
        };
        if is_rename {
            self.save();
            return Some(updated);
        }
        let mut last_save = self.last_touch_save.lock().expect("device store poisoned");
        if last_save.is_none_or(|at| at.elapsed() >= Duration::from_secs(60)) {
            *last_save = Some(Instant::now());
            drop(last_save);
            self.save();
        }
        Some(updated)
    }

    pub fn create(&self, name: &str) -> (DeviceEntry, String) {
        let mut rng = rand::thread_rng();
        let hex = |n: usize, r: &mut rand::rngs::ThreadRng| -> String {
            (0..n).map(|_| format!("{:02x}", r.gen::<u8>())).collect()
        };
        let plaintext = hex(32, &mut rng);
        let now = unix_now();
        let entry = DeviceEntry {
            id: hex(16, &mut rng),
            name: name.to_string(),
            token: token_digest(&plaintext),
            created: now,
            last_seen: now,
        };
        self.entries
            .lock()
            .expect("device store poisoned")
            .push(entry.clone());
        self.save();
        (entry, plaintext)
    }

    pub fn revoke(&self, id: &str) -> bool {
        let mut entries = self.entries.lock().expect("device store poisoned");
        let before = entries.len();
        entries.retain(|d| d.id != id);
        let removed = entries.len() != before;
        drop(entries);
        if removed {
            self.save();
        }
        removed
    }

    pub fn list(&self) -> Vec<DeviceEntry> {
        self.entries.lock().expect("device store poisoned").clone()
    }

    fn save(&self) {
        let bytes =
            serde_json::to_vec_pretty(&*self.entries.lock().expect("device store poisoned"))
                .unwrap_or_default();
        if let Err(e) = pulpit_db::write_atomic(&self.path, &bytes) {
            tracing::warn!(path = %self.path.display(), error = %e, "cannot persist devices.json");
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PairError {
    Invalid,
    Expired,
}

type TrustGate = dyn Fn(&str) -> bool + Send + Sync;
type PairRequestGate = dyn Fn(&str, &str) -> bool + Send + Sync;

#[derive(Default)]
pub struct Pairing {
    codes: Mutex<HashMap<String, Instant>>,
    failures: Mutex<Vec<Instant>>,
    ttl: Duration,
    trust: Mutex<Option<Arc<TrustGate>>>,
    pre_approved: Mutex<HashSet<String>>,
    request_gate: Mutex<Option<Arc<PairRequestGate>>>,
}

impl Pairing {
    pub fn new() -> Self {
        Self::with_ttl(PAIR_CODE_TTL)
    }

    pub fn with_ttl(ttl: Duration) -> Self {
        Self {
            ttl,
            ..Self::default()
        }
    }

    pub fn new_code(&self) -> String {
        let mut rng = rand::thread_rng();
        let code: String = (0..PAIR_CODE_LEN)
            .map(|_| PAIR_ALPHABET[rng.gen_range(0..PAIR_ALPHABET.len())] as char)
            .collect();
        let mut codes = self.codes.lock().expect("pairing poisoned");
        codes.retain(|_, created| created.elapsed() < self.ttl);
        codes.insert(code.clone(), Instant::now());
        code
    }

    #[cfg(test)]
    pub fn peek(&self, code: &str) -> Result<(), PairError> {
        match self.codes.lock().expect("pairing poisoned").get(code) {
            None => Err(PairError::Invalid),
            Some(c) if c.elapsed() >= self.ttl => Err(PairError::Expired),
            Some(_) => Ok(()),
        }
    }

    pub fn consume(&self, code: &str) -> Result<(), PairError> {
        let mut codes = self.codes.lock().expect("pairing poisoned");
        let outcome = match codes.get(code) {
            None => Err(PairError::Invalid),
            Some(c) if c.elapsed() >= self.ttl => Err(PairError::Expired),
            Some(_) => Ok(()),
        };
        match outcome {
            Ok(()) => {
                codes.remove(code);
                self.pre_approved
                    .lock()
                    .expect("pairing poisoned")
                    .remove(code);
                Ok(())
            }
            Err(PairError::Invalid) => {
                drop(codes);
                let mut failures = self.failures.lock().expect("pairing poisoned");
                failures.push(Instant::now());
                failures.retain(|at| at.elapsed() < self.ttl);
                if failures.len() >= MAX_FAILED_PAIR_ATTEMPTS {
                    drop(failures);
                    self.codes.lock().expect("pairing poisoned").clear();
                    tracing::warn!(
                        attempts = MAX_FAILED_PAIR_ATTEMPTS,
                        "too many wrong pairing codes - outstanding codes invalidated"
                    );
                }
                Err(PairError::Invalid)
            }
            Err(PairError::Expired) => Err(PairError::Expired),
        }
    }

    pub(crate) fn ttl(&self) -> Duration {
        self.ttl
    }

    pub fn set_trust_gate<F: Fn(&str) -> bool + Send + Sync + 'static>(&self, gate: F) {
        *self.trust.lock().expect("pairing poisoned") = Some(Arc::new(gate));
    }

    pub fn ask_trust(&self, name: &str) -> bool {
        match self.trust.lock().expect("pairing poisoned").clone() {
            Some(g) => g(name),
            None => {
                tracing::warn!(name = %name, "pairing auto-accepted (no trust gate installed)");
                true
            }
        }
    }

    pub fn set_pair_request_gate<F: Fn(&str, &str) -> bool + Send + Sync + 'static>(
        &self,
        gate: F,
    ) {
        *self.request_gate.lock().expect("pairing poisoned") = Some(Arc::new(gate));
    }

    pub fn request_gate(&self) -> Option<Arc<PairRequestGate>> {
        self.request_gate.lock().expect("pairing poisoned").clone()
    }

    pub fn pre_approve(&self, code: &str) {
        self.pre_approved
            .lock()
            .expect("pairing poisoned")
            .insert(code.to_string());
    }

    pub fn take_pre_approved(&self, code: &str) -> bool {
        self.pre_approved
            .lock()
            .expect("pairing poisoned")
            .remove(code)
    }

    pub fn discard(&self, code: &str) {
        self.codes.lock().expect("pairing poisoned").remove(code);
        self.pre_approved
            .lock()
            .expect("pairing poisoned")
            .remove(code);
    }

    pub fn outstanding_codes(&self) -> usize {
        self.codes.lock().expect("pairing poisoned").len()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairDecision {
    Pending,
    Approved,
    Rejected,
    Cancelled,
}

pub struct PairRequest {
    pub id: String,
    pub code: String,
    pub name: String,
    created: Instant,
    decision: Mutex<PairDecision>,
    decided_at: Mutex<Option<Instant>>,
}

impl PairRequest {
    pub fn decision(&self) -> PairDecision {
        *self.decision.lock().expect("pair request poisoned")
    }

    pub fn set_decision(&self, decision: PairDecision) {
        *self.decision.lock().expect("pair request poisoned") = decision;
        if decision != PairDecision::Pending {
            *self.decided_at.lock().expect("pair request poisoned") = Some(Instant::now());
        }
    }

    fn terminal_for(&self) -> Option<Duration> {
        self.decided_at
            .lock()
            .expect("pair request poisoned")
            .map(|at| at.elapsed())
    }

    pub fn age(&self) -> Duration {
        self.created.elapsed()
    }
}

pub struct PairRequests {
    current: Mutex<Option<Arc<PairRequest>>>,
    ttl: Duration,
    decided_grace: Duration,
}

impl Default for PairRequests {
    fn default() -> Self {
        Self::with_ttl(PAIR_CODE_TTL)
    }
}

impl PairRequests {
    pub fn with_ttl(ttl: Duration) -> Self {
        Self {
            current: Mutex::new(None),
            ttl,
            decided_grace: PAIR_DECIDED_GRACE,
        }
    }

    pub fn with_decided_grace(mut self, decided_grace: Duration) -> Self {
        self.decided_grace = decided_grace;
        self
    }

    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    pub fn begin(
        &self,
        id: String,
        code: String,
        name: String,
    ) -> Option<(Arc<PairRequest>, Option<Arc<PairRequest>>)> {
        let mut current = self.current.lock().expect("pair requests poisoned");
        let holds = current.as_ref().is_some_and(|ex| {
            ex.age() < self.ttl && ex.terminal_for().is_none_or(|t| t < self.decided_grace)
        });
        if holds {
            return None;
        }
        let replaced = current.take();
        let req = Arc::new(PairRequest {
            id,
            code,
            name,
            created: Instant::now(),
            decision: Mutex::new(PairDecision::Pending),
            decided_at: Mutex::new(None),
        });
        *current = Some(req.clone());
        Some((req, replaced))
    }

    pub fn get(&self, id: &str) -> Option<Arc<PairRequest>> {
        self.current
            .lock()
            .expect("pair requests poisoned")
            .clone()
            .filter(|r| r.id == id)
    }

    pub fn reset(&self, id: &str) {
        let mut current = self.current.lock().expect("pair requests poisoned");
        if current.as_ref().is_some_and(|r| r.id == id) {
            *current = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_codes_gates_concurrency_and_burn() {
        let p = Pairing::new();
        let c = p.new_code();
        assert_eq!(
            (c.len(), p.peek(&c), p.consume(&c), p.consume(&c)),
            (PAIR_CODE_LEN, Ok(()), Ok(()), Err(PairError::Invalid))
        );
        assert_eq!(p.consume("NOPE2345"), Err(PairError::Invalid));

        let c2 = p.new_code();
        assert!(!p.take_pre_approved(&c2));
        p.pre_approve(&c2);
        assert!(p.take_pre_approved(&c2) && !p.take_pre_approved(&c2));
        p.pre_approve(&c2);
        assert_eq!(p.consume(&c2), Ok(()));
        assert!(!p.take_pre_approved(&c2));

        let c3 = p.new_code();
        p.pre_approve(&c3);
        p.discard(&c3);
        assert!(
            !p.take_pre_approved(&c3)
                && p.consume(&c3) == Err(PairError::Invalid)
                && p.outstanding_codes() == 0
        );

        let shared = Arc::new(Pairing::new());
        let cc = shared.new_code();
        let winners = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..16 {
                let (sh, cc, w) = (shared.clone(), cc.clone(), &winners);
                s.spawn(move || {
                    if sh.consume(&cc).is_ok() {
                        w.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                });
            }
        });
        assert_eq!(winners.load(std::sync::atomic::Ordering::Relaxed), 1);

        let gp = Pairing::new();
        assert!(gp.ask_trust("Tablet salon"));
        let (tx, rx) = std::sync::mpsc::channel();
        gp.set_trust_gate(move |n| {
            let _ = tx.send(n.to_string());
            n == "Tablet salon"
        });
        assert!(gp.ask_trust("Tablet salon") && !gp.ask_trust("Stranger"));
        assert_eq!(
            (rx.recv().unwrap().as_str(), rx.recv().unwrap().as_str()),
            ("Tablet salon", "Stranger")
        );

        let bp = Pairing::new();
        let (a, b) = (bp.new_code(), bp.new_code());
        for _ in 0..MAX_FAILED_PAIR_ATTEMPTS - 1 {
            assert_eq!(bp.consume("WRONGCOD"), Err(PairError::Invalid));
        }
        assert_eq!(bp.peek(&a), Ok(()));
        assert_eq!(bp.consume("WRONGCOD"), Err(PairError::Invalid));
        assert_eq!(
            (bp.peek(&a), bp.peek(&b)),
            (Err(PairError::Invalid), Err(PairError::Invalid))
        );
        let fresh = bp.new_code();
        assert_eq!(bp.consume(&fresh), Ok(()));
    }

    #[test]
    fn pair_requests_and_device_store_persistence() {
        let r = PairRequests::default();
        let first = r.begin("r1".into(), "C1".into(), "Tab".into()).unwrap().0;
        assert!(
            r.begin("r2".into(), "C2".into(), "Tab".into()).is_none()
                && first.decision() == PairDecision::Pending
        );
        first.set_decision(PairDecision::Approved);
        assert_eq!(r.get("r1").unwrap().decision(), PairDecision::Approved);
        assert!(r.get("nope").is_none());
        r.reset("r1");
        assert!(r.get("r1").is_none() && r.begin("r3".into(), "C3".into(), "Tab".into()).is_some());

        let gr = PairRequests::with_ttl(Duration::from_secs(60))
            .with_decided_grace(Duration::from_millis(50));
        let f1 = gr.begin("r1".into(), "C1".into(), "Tab".into()).unwrap().0;
        f1.set_decision(PairDecision::Rejected);
        assert!(gr.begin("r2".into(), "C2".into(), "Tab".into()).is_none());
        std::thread::sleep(Duration::from_millis(80));
        let (s2, rep) = gr.begin("r2".into(), "C2".into(), "Tab".into()).unwrap();
        assert!(Arc::ptr_eq(&rep.unwrap(), &f1) && s2.id == "r2");

        let ex = PairRequests::with_ttl(Duration::from_millis(40))
            .with_decided_grace(Duration::from_millis(200));
        let f2 = ex.begin("r1".into(), "C1".into(), "Tab".into()).unwrap().0;
        assert!(ex.begin("r2".into(), "C2".into(), "Tab".into()).is_none());
        std::thread::sleep(Duration::from_millis(60));
        let (s3, rep2) = ex.begin("r2".into(), "C2".into(), "Tab".into()).unwrap();
        assert!(Arc::ptr_eq(&rep2.unwrap(), &f2) && s3.id == "r2");

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devices.json");
        let store = DeviceStore::load(path.clone()).unwrap();
        assert!(store.verify("nope").is_none());
        let (dev, tok) = store.create("Tablet salon");
        assert!(is_digest(&dev.token) && store.verify(&tok).unwrap().id == dev.id);
        let disk = std::fs::read_to_string(&path).unwrap();
        assert!(disk.contains("sha256:") && !disk.contains(&tok));
        let reopened = DeviceStore::load(path).unwrap();
        assert_eq!(reopened.verify(&tok).unwrap().id, dev.id);
        assert!(reopened.revoke(&dev.id) && reopened.verify(&tok).is_none());

        let leg_path = dir.path().join("legacy.json");
        let legacy_tok = "f4k3-legacy-plaintext-token-000000000000";
        std::fs::write(
            &leg_path,
            format!(
                r#"[{{"id":"aa","name":"Old","token":"{legacy_tok}","created":1,"last_seen":2}}]"#
            ),
        )
        .unwrap();
        let migrated = DeviceStore::load(leg_path.clone()).unwrap();
        assert!(
            migrated.verify(legacy_tok).unwrap().id == "aa" && is_digest(&migrated.list()[0].token)
        );
        let again = DeviceStore::load(leg_path.clone()).unwrap();
        assert_eq!(again.verify(legacy_tok).unwrap().id, "aa");
        let disk2 = std::fs::read_to_string(&leg_path).unwrap();
        assert!(!disk2.contains(legacy_tok) && disk2.contains("sha256:"));
    }
}
