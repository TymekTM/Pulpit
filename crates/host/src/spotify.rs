//! Spotify producer pump: strips `spotify-art-url`, imports art, and forwards.

use std::{collections::VecDeque, io::Read as _, sync::Arc, time::Duration};

use pulpit_v2::AssetStore;
use serde_json::Value;
use tokio::sync::mpsc::UnboundedReceiver as Rx;

use crate::art::{attach_image, ArtCache, SharedArtLru};
use crate::{forward_snapshot, ClientFeed, ProducerGate, StatusApp};

/// Internal cover URL key stripped before forwarding.
pub const ART_URL_KEY: &str = "spotify-art-url";

const MAX_ART_BYTES: u64 = 2 * 1024 * 1024;
pub(crate) type ArtFetch = Arc<dyn Fn(&str) -> Option<(Vec<u8>, &'static str)> + Send + Sync>;

/// Remove and return the internal `spotify-art-url` key from a snapshot.
pub fn take_art_url(snapshot: &mut Value) -> Option<String> {
    snapshot
        .as_object_mut()?
        .remove(ART_URL_KEY)?
        .as_str()
        .map(str::to_string)
}

fn sniff_ext(b: &[u8], ct: &str) -> &'static str {
    let webp = b.len() > 12 && b.starts_with(b"RIFF") && b[8..].starts_with(b"WEBP");
    if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "jpg"
    } else if b.starts_with(&[0x89, b'P', b'N', b'G']) || ct.starts_with("image/png") {
        "png"
    } else if webp || ct.starts_with("image/webp") {
        "webp"
    } else {
        "jpg"
    }
}

fn download_art(agent: &ureq::Agent, url: &str) -> Option<(Vec<u8>, &'static str)> {
    let resp = agent.get(url).call().ok()?;
    let hdr = resp.headers().get("content-type");
    let ct = hdr.and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let mut b = Vec::new();
    let r = resp.into_body().into_reader();
    r.take(MAX_ART_BYTES + 1).read_to_end(&mut b).ok()?;
    if b.len() as u64 > MAX_ART_BYTES {
        tracing::warn!(url, "spotify art larger than the 2 MiB cap - skipped");
        return None;
    }
    let ext = sniff_ext(&b, &ct);
    Some((b, ext))
}

/// Spotify producer pump: strips `spotify-art-url`, imports art, and forwards.
pub async fn forward_spotify<F: ClientFeed>(
    feed: Arc<F>,
    rx: Rx<Value>,
    assets: Option<Arc<AssetStore>>,
    art: Arc<SharedArtLru>,
) {
    let agent = pulpit_db::http_agent(Duration::from_secs(15), false);
    let fetch: ArtFetch = Arc::new(move |url| download_art(&agent, url));
    forward_spotify_with(feed, rx, assets, fetch, art).await;
}

pub(crate) async fn forward_spotify_with<F: ClientFeed>(
    feed: Arc<F>,
    mut rx: Rx<Value>,
    assets: Option<Arc<AssetStore>>,
    fetch: ArtFetch,
    art: Arc<SharedArtLru>,
) {
    let (memo, kind) = (VecDeque::new(), "spotify album art");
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
        let url = take_art_url(&mut snap).filter(|u| !u.is_empty());
        let hash = match url {
            Some(u) if cache.assets.is_some() => match cache.hit(&u) {
                Some(h) => Some(h),
                None => {
                    let (f, u2) = (fetch.clone(), u.clone());
                    let got = tokio::task::spawn_blocking(move || f(&u2))
                        .await
                        .ok()
                        .flatten();
                    got.and_then(|(b, ext)| cache.import(u, &b, ext))
                }
            },
            _ => None,
        };
        attach_image(&mut snap, "spotify-now-playing", hash.as_deref());
        forward_snapshot(&*feed, StatusApp::CustomValue, &mut gate, &snap).await;
    }
}

/// Snapshot pushed once when Spotify is unconfigured / disabled.
pub fn disabled_snapshot() -> Value {
    serde_json::json!({ "spotify-auth": "off" })
}

/// Push the disabled `spotify-auth: "off"` state onto every client lane.
pub async fn forward_spotify_disabled<F: ClientFeed>(feed: Arc<F>) {
    let mut gate = ProducerGate::default();
    forward_snapshot(
        &*feed,
        StatusApp::CustomValue,
        &mut gate,
        &disabled_snapshot(),
    )
    .await;
}
