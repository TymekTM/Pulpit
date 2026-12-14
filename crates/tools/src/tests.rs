use super::{state::*, *};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

struct FakeClock(AtomicU64);
impl FakeClock {
    fn new(ms: u64) -> Self {
        Self(AtomicU64::new(ms))
    }
    fn adv(&self, d: u64) {
        self.0.fetch_add(d, Ordering::SeqCst);
    }
}
impl Clock for FakeClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

fn manager(
    clock: Arc<FakeClock>,
) -> (
    Arc<ToolManager>,
    UnboundedReceiver<Value>,
    tempfile::TempDir,
) {
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = unbounded_channel();
    (
        Arc::new(ToolManager::new(dir.path().join("tools.json"), clock, tx)),
        rx,
        dir,
    )
}

#[test]
fn timer_stopwatch_counter_and_duration_parsing() {
    let c = FakeClock::new(10_000);
    let now = || c.now_ms();
    let mut t = TimerState::new(60_000, FinishAction::Play("alert.mp3".into()));
    assert_eq!(
        (t.remaining_ms(now()), t.format_legacy(now())),
        (60_000, "01:00".into())
    );
    t.tap(now());
    c.adv(15_000);
    assert_eq!(
        (t.remaining_ms(now()), t.format_legacy(now()), t.tick(now())),
        (45_000, "00:45".into(), None)
    );
    t.tap(now());
    c.adv(30_000);
    assert_eq!(t.remaining_ms(now()), 45_000);
    t.tap(now());
    c.adv(40_000);
    assert_eq!((t.remaining_ms(now()), t.tick(now())), (5_000, None));
    c.adv(6_000);
    assert_eq!(t.tick(now()), Some(FinishAction::Play("alert.mp3".into())));
    assert!(t.finished && !t.running && t.tick(now()).is_none());
    t.tap(now());
    assert!(t.running && !t.finished && t.remaining_ms(now()) == 60_000);
    t.reset();
    assert!(!t.running && !t.finished && t.elapsed_ms == 0 && t.remaining_ms(now()) == 60_000);

    let mut sw = StopwatchState::default();
    sw.tap(now());
    c.adv(25_000);
    assert_eq!(
        (sw.elapsed_total_ms(now()), sw.format_legacy(now())),
        (25_000, "00:25".into())
    );
    sw.tap(now());
    c.adv(10_000);
    assert_eq!(sw.elapsed_total_ms(now()), 25_000);
    sw.tap(now());
    c.adv(40_000);
    assert_eq!(
        (sw.elapsed_total_ms(now()), sw.format_legacy(now())),
        (65_000, "01:05".into())
    );
    sw.reset();
    assert!(!sw.running && sw.elapsed_total_ms(now()) == 0);

    let mut cnt = CounterState::new(5, 10, "Bilety".into());
    cnt.tap();
    cnt.tap();
    cnt.double_tap();
    assert_eq!((cnt.count, cnt.format_legacy()), (15, "15".into()));
    cnt.reset();
    assert_eq!(cnt.count, 10);

    for (s, w) in [
        ("05:00", Some(300_000)),
        ("1:30", Some(90_000)),
        ("45", Some(45_000)),
        ("1:00:00", Some(3_600_000)),
        ("invalid", None),
    ] {
        assert_eq!(parse_duration_ms(s), w);
    }
}

#[test]
fn disk_store_gestures_and_next_timer_wait() {
    use ToolGesture::*;
    let clock = Arc::new(FakeClock::new(1_000));
    let (mgr, mut rx, dir) = manager(clock.clone());
    let ex = |id, k, cmd, g| mgr.execute(id, k, cmd, g);
    assert!(ex(
        42,
        "tool-counter",
        Some(r#"{"step":3,"start_value":0}"#),
        Tap
    ));
    assert_eq!(rx.try_recv().unwrap()["tool-42"]["count"], 3);
    assert!(ex(42, "tool-counter", None, DoubleTap));
    assert_eq!(rx.try_recv().unwrap()["tool-42"]["count"], 0);
    let file = dir.path().join("tools.json");
    let rt = DiskStore::load(&file);
    assert!(rt.tools.contains_key("42"));
    rt.save(&dir.path().join("copy.json")).unwrap();
    assert_eq!(rt, DiskStore::load(&dir.path().join("copy.json")));

    assert_eq!(mgr.next_timer_wait(), None);
    ex(1, "tool-timer", Some(r#"{"duration":60}"#), Tap);
    ex(2, "tool-timer", Some(r#"{"duration":20}"#), Tap);
    ex(3, "tool-stopwatch", None, Tap);
    ex(4, "tool-timer", Some(r#"{"duration":5}"#), Reset);
    assert_eq!(mgr.next_timer_wait(), Some(Duration::from_millis(20_000)));
    clock.adv(5_000);
    assert_eq!(mgr.next_timer_wait(), Some(Duration::from_millis(15_000)));
    ex(2, "tool-timer", None, Tap);
    assert_eq!(mgr.next_timer_wait(), Some(Duration::from_millis(55_000)));
    ex(1, "tool-timer", None, Reset);
    assert_eq!(mgr.next_timer_wait(), None);
}

#[tokio::test(start_paused = true)]
async fn finish_loop_deadlines_and_pause_cancel() {
    let clock = Arc::new(FakeClock::new(0));
    let (mgr, mut rx, _dir) = manager(clock.clone());
    tokio::spawn(mgr.clone().run_timer_loop());

    tokio::time::sleep(Duration::from_secs(3600)).await;
    assert!(rx.try_recv().is_err());

    mgr.execute(7, "tool-timer", Some(r#"{"duration":1}"#), ToolGesture::Tap);
    assert_eq!(rx.recv().await.unwrap()["tool-7"]["running"], true);
    clock.adv(999);
    tokio::time::sleep(Duration::from_millis(999)).await;
    assert!(rx.try_recv().is_err());
    clock.adv(1);
    tokio::time::sleep(Duration::from_millis(1)).await;
    let done = rx.recv().await.unwrap();
    assert_eq!(done["tool-7"]["finished"], true);
    assert_eq!(done["tool-7"]["running"], false);
    tokio::time::sleep(Duration::from_secs(3600)).await;
    assert!(rx.try_recv().is_err() && mgr.next_timer_wait().is_none());

    mgr.execute(8, "tool-timer", Some(r#"{"duration":1}"#), ToolGesture::Tap);
    rx.recv().await.unwrap();
    clock.adv(400);
    tokio::time::sleep(Duration::from_millis(400)).await;
    mgr.execute(8, "tool-timer", None, ToolGesture::Tap);
    assert_eq!(rx.recv().await.unwrap()["tool-8"]["running"], false);
    clock.adv(5_000);
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(rx.try_recv().is_err());
}
