//! Protocol v2 transport (docs/protocol-v2.md): `/v2/ws` sessions, board
//! sync/delta, the state engine, pairing and the hashed-asset store.
//! Types live in `pulpit-proto`; the legacy protocol stays frozen in
//! `pulpit-legacy` - this crate only adds.

mod assets;
pub mod boards;
mod devices;
pub mod discovery;
mod hub;
mod service;
mod session;
mod state;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use pulpit_proto::{Frame, StatePatch, TYPE_STATE_PATCH};

pub use assets::{is_valid_hash, AssetBody, AssetStore};
pub use boards::build_tile;
pub use devices::{DeviceEntry, DeviceStore, PairError, PairRequests, Pairing, PAIR_CODE_TTL};
pub use hub::V2Hub;
pub use service::{pair_minted_message, router, Auth, V2Config, V2State};
pub use state::{ext_channel, StateEngine};

/// Milliseconds since the Unix epoch; the shared clock for session
/// watchdogs and device timestamps.
pub fn unix_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Board generation counter: one bump per committed write batch, starts
/// at 1 so generation 0 always means "no sync seen yet" client-side.
#[derive(Default)]
pub struct Generation(AtomicU64);

impl Generation {
    pub fn starting_at(value: u64) -> Generation {
        Generation(AtomicU64::new(value.max(1)))
    }

    pub fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }

    fn bump(&self) -> u64 {
        self.0.fetch_add(1, Ordering::Relaxed) + 1
    }
}

/// Brief leading-edge coalescing window when idle: lets a synchronous multi-key
/// producer update land in a single `state.patch` frame while cutting single-tap
/// feedback latency from ~50-100 ms down to ~5 ms.
const LEADING_COALESCE: Duration = Duration::from_millis(5);

/// Flushes coalesced state changes as `state.patch` frames. Spawn once
/// with the patch interval from `V2Config`.
///
/// Sleeps with zero wakeups while idle, flushes leading-edge updates after a
/// brief micro-coalesce (`<= 5 ms`), and rate-limits sustained bursts to at
/// most one frame per `interval`.
pub async fn run_flusher(engine: Arc<StateEngine>, hub: Arc<V2Hub>, interval: Duration) {
    let mut last_flush: Option<tokio::time::Instant> = None;
    let mut retry_delay = Duration::ZERO;
    loop {
        engine.wait_dirty().await;
        let wait = match last_flush {
            Some(prev) => interval.max(retry_delay).saturating_sub(prev.elapsed()),
            None => Duration::ZERO,
        };
        let delay = wait.max(interval.min(LEADING_COALESCE));
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        let changes = engine.drain_dirty();
        if !changes.is_empty() {
            let frame = Frame::push_typed(
                TYPE_STATE_PATCH,
                &StatePatch {
                    changes: changes.clone(),
                },
            );
            // A session mid-handshake must not see a patch before its
            // welcome; withhold it and re-arm the channels - the full
            // state.sync queued at welcome covers changes drained in
            // that window, later ones arrive with the next flush.
            let skipped = hub.broadcast_patch_to_welcomed(&frame);
            last_flush = Some(tokio::time::Instant::now());
            if skipped {
                retry_delay = LEADING_COALESCE;
                engine.mark_dirty(changes.iter().map(|c| c.channel.as_str()));
            } else {
                retry_delay = Duration::ZERO;
            }
        }
    }
}

/// Drops v2 sessions silent for longer than `3 * ping_interval`. The
/// session pump answers protocol pings, so a healthy client's pongs keep
/// `last_seen` fresh; three missed intervals mean the peer is gone
/// without a TCP close (the queue-bounded hub also tears down peers that
/// stop reading). Spawn once per hub with the ping interval from
/// `V2Config`; sweeps every 30 s.
pub async fn run_reaper(hub: Arc<V2Hub>, ping_interval: Duration) {
    let mut tick = tokio::time::interval(Duration::from_secs(30));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tick.tick().await; // interval ticks immediately the first time
    let max_silent = 3 * ping_interval.as_millis() as u64;
    loop {
        tick.tick().await;
        hub.reap_silent(max_silent);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generation_starts_and_grows() {
        let g = Generation::starting_at(0);
        assert_eq!(g.get(), 1); // never 0
        assert_eq!(g.bump(), 2);
        assert_eq!(g.get(), 2);
    }

    #[tokio::test]
    async fn flusher_leading_edge_coalesces_bursts_and_rate_limits() {
        use tokio::sync::mpsc;

        let engine = Arc::new(StateEngine::new(16));
        let hub = Arc::new(V2Hub::new());
        let (tx, mut rx) = mpsc::channel(16);
        let session = hub.create(tx);
        hub.attach(&session);
        session.set_welcomed();

        let interval = Duration::from_millis(250);
        let flusher = tokio::spawn(run_flusher(engine.clone(), hub.clone(), interval));
        // Yield so flusher parks on `wait_dirty()`.
        tokio::task::yield_now().await;

        // Leading edge after idle: two synchronous writes coalesce into ONE patch in ~5 ms
        // (far below the 250 ms burst interval).
        let t0 = tokio::time::Instant::now();
        engine.set("ext.vm-strip-0-Mute", serde_json::json!("ON"));
        engine.set("ext.vm-bus-1-Mute", serde_json::json!("OFF"));
        let msg = tokio::time::timeout(Duration::from_millis(120), rx.recv())
            .await
            .expect("leading-edge patch did not arrive promptly")
            .expect("channel closed");
        let first_elapsed = t0.elapsed();
        assert!(
            first_elapsed < Duration::from_millis(120),
            "expected leading-edge flush well under 250 ms, got {first_elapsed:?}"
        );
        let crate::session::WsOut::Text(raw) = msg else {
            panic!("expected text frame");
        };
        let frame: Frame = serde_json::from_str(&raw).unwrap();
        let patch: StatePatch = serde_json::from_value(frame.payload.unwrap()).unwrap();
        assert_eq!(patch.changes.len(), 2);

        // Sustained burst immediately after flush is rate-limited to `interval`.
        let t1 = tokio::time::Instant::now();
        engine.set("ext.vm-strip-0-Mute", serde_json::json!("OFF"));
        let _msg2 = tokio::time::timeout(Duration::from_secs(1), rx.recv())
            .await
            .expect("rate-limited patch did not arrive")
            .expect("channel closed");
        assert!(
            t1.elapsed() >= Duration::from_millis(180),
            "burst flush fired too early: {:?}",
            t1.elapsed()
        );

        flusher.abort();
    }
}
