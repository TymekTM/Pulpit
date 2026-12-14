//! System media (SMTC) producer pump: imports thumbnails into `AssetStore` and forwards.

use std::{collections::VecDeque, sync::Arc};

use base64::Engine as _;
use pulpit_v2::AssetStore;
use serde_json::Value;
use tokio::sync::mpsc::UnboundedReceiver as Rx;

use crate::art::{attach_image, ArtCache, SharedArtLru};
use crate::{forward_snapshot, ClientFeed, ProducerGate, StatusApp};

pub const ART_DATA_KEY: &str = pulpit_os::media::ART_DATA_KEY;
pub const ART_EXT_KEY: &str = pulpit_os::media::ART_EXT_KEY;
pub const ART_KEY_KEY: &str = pulpit_os::media::ART_KEY_KEY;

fn take_art(snap: &mut Value) -> [Option<String>; 3] {
    let Some(m) = snap.as_object_mut() else {
        return [None, None, None];
    };
    [ART_KEY_KEY, ART_DATA_KEY, ART_EXT_KEY].map(|k| match m.remove(k) {
        Some(Value::String(s)) => Some(s),
        _ => None,
    })
}

fn decode_b64(b64: Option<String>) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD
        .decode(b64?.as_bytes())
        .ok()
}

/// Remove internal art keys from snapshot, returning decoded bytes and extension.
pub fn take_art_data(snapshot: &mut Value) -> Option<(Vec<u8>, String)> {
    let [_, b64, ext] = take_art(snapshot);
    Some((decode_b64(b64)?, ext.unwrap_or_else(|| "jpg".into())))
}

fn resolve_art(cache: &mut ArtCache, [key, b64, ext]: [Option<String>; 3]) -> Option<String> {
    cache.assets.as_ref()?;
    if let Some(h) = key.as_deref().and_then(|k| cache.hit(k)) {
        return Some(h);
    }
    let b = decode_b64(b64).filter(|b| !b.is_empty())?;
    let key = match key {
        Some(k) => k,
        None => {
            use sha2::Digest as _;
            let k = hex::encode(sha2::Sha256::digest(&b));
            if let Some(h) = cache.hit(&k) {
                return Some(h);
            }
            k
        }
    };
    cache.import(key, &b, ext.as_deref().unwrap_or("jpg"))
}

/// SMTC producer pump: imports cover art into `assets` with the shared LRU.
pub async fn forward_media<F: ClientFeed>(
    feed: Arc<F>,
    mut rx: Rx<Value>,
    assets: Option<Arc<AssetStore>>,
    art: Arc<SharedArtLru>,
) {
    let (memo, kind) = (VecDeque::new(), "smtc thumbnail");
    let (mut cache, mut gate) = (
        ArtCache {
            memo,
            shared: art,
            assets,
            kind,
        },
        ProducerGate::default(),
    );
    while let Some(mut snap) = rx.recv().await {
        let hash = resolve_art(&mut cache, take_art(&mut snap));
        attach_image(&mut snap, "media-now-playing", hash.as_deref());
        forward_snapshot(&*feed, StatusApp::CustomValue, &mut gate, &snap).await;
    }
}

/// Disabled / idle snapshot for SMTC when no provider is active.
pub fn disabled_snapshot() -> Value {
    pulpit_os::media::build_snapshot(None, None, None, "", None)
}

pub async fn forward_media_disabled<F: ClientFeed>(feed: Arc<F>) {
    let mut snap = disabled_snapshot();
    let _ = take_art_data(&mut snap);
    forward_snapshot(
        &*feed,
        StatusApp::CustomValue,
        &mut ProducerGate::default(),
        &snap,
    )
    .await;
}
