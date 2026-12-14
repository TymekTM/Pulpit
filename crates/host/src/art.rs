//! Shared cover-art LRU and per-lane memo used by `media` and `spotify`.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use pulpit_v2::AssetStore;
use serde_json::Value;

pub(crate) const SHARED_ART_LRU_CAP: usize = 64;

/// Live cover hashes, oldest first. A hash in the deque must not be evicted.
#[derive(Default)]
pub struct SharedArtLru {
    pub(crate) entries: Mutex<VecDeque<String>>,
}

impl SharedArtLru {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record `hash` as live and return evicted hashes with no remaining ref.
    pub fn touch(&self, hash: &str) -> Vec<String> {
        let mut q = self.entries.lock().unwrap();
        if let Some(i) = q.iter().position(|h| h == hash) {
            let h = q.remove(i).unwrap();
            q.push_back(h);
            return Vec::new();
        }
        q.push_back(hash.to_string());
        let mut out = Vec::new();
        while q.len() > SHARED_ART_LRU_CAP {
            let h = q.pop_front().unwrap();
            if !q.iter().any(|x| x == &h) {
                out.push(h);
            }
        }
        out
    }

    fn evict(&self, hash: &str, assets: &AssetStore, kind: &str) {
        for h in self.touch(hash) {
            if assets.remove(&h) {
                tracing::debug!(hash = h, "evicted {kind} from the asset store");
            }
        }
    }
}

/// Per-lane key->hash memo bound to a shared LRU and optional `AssetStore`.
pub(crate) struct ArtCache {
    pub(crate) memo: VecDeque<(String, String)>,
    pub(crate) shared: Arc<SharedArtLru>,
    pub(crate) assets: Option<Arc<AssetStore>>,
    pub(crate) kind: &'static str,
}

impl ArtCache {
    pub(crate) fn hit(&mut self, key: &str) -> Option<String> {
        let assets = self.assets.as_deref()?;
        let i = self.memo.iter().position(|(k, _)| k == key)?;
        let (k, h) = self.memo.remove(i).unwrap();
        self.memo.push_back((k, h.clone()));
        self.shared.evict(&h, assets, self.kind);
        Some(h)
    }

    pub(crate) fn import(&mut self, key: String, bytes: &[u8], ext: &str) -> Option<String> {
        let assets = self.assets.as_deref()?;
        let h = assets.import_cover_bytes(bytes, ext).ok()?;
        if let Some(i) = self.memo.iter().position(|(k, _)| *k == key) {
            self.memo.remove(i);
        }
        self.memo.push_back((key, h.clone()));
        if self.memo.len() > 32 {
            self.memo.pop_front();
        }
        self.shared.evict(&h, assets, self.kind);
        Some(h)
    }
}

pub(crate) fn attach_image(snap: &mut Value, field: &str, hash: Option<&str>) {
    if let Some(obj) = snap.get_mut(field).and_then(Value::as_object_mut) {
        match hash {
            Some(h) => obj.insert("image".into(), Value::String(h.into())),
            None => obj.remove("image"),
        };
    }
}
