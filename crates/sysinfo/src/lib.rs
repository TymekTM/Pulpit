//! Native System Info source (replaces `deckboard-system-info`).

use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

type S = &'static str;
type Times = (u64, u64, u64);

const TICK: Duration = Duration::from_secs(2);
/// Short first measurement, so a real load is out before clients connect.
const WARMUP: Duration = Duration::from_millis(250);
/// How often to re-check for consumers while nobody listens. One atomic read,
/// so it stays short: a tablet that connects sees fresh numbers within ~1 s.
const IDLE_TICK: Duration = Duration::from_secs(1);
/// CPU load is averaged over this many ticks: calm enough to read, still live.
const WINDOW: usize = 3;
/// Binary gigabytes, labelled "GB" the way Task Manager does.
const GB: f64 = (1u64 << 30) as f64;

pub fn input_declarations() -> Vec<(S, S, S, S, S)> {
    ["si-cpu", "si-ram"]
        .into_iter()
        .map(|k| (k, "headphones", "fas", "#8E44AD", "graph"))
        .collect()
}
pub fn is_sysinfo_action(kind: &str) -> bool {
    matches!(kind, "si-cpu" | "si-ram")
}
pub fn execute(kind: &str) {
    tracing::debug!(kind, "system-info action accepted (no-op)");
}
pub fn spawn_push(
    consumers: Arc<dyn Fn() -> usize + Send + Sync + 'static>,
) -> UnboundedReceiver<Value> {
    let (tx, rx) = mpsc::unbounded_channel();
    std::thread::Builder::new()
        .name("sysinfo-push".into())
        .spawn(move || {
            push_loop(tx, consumers, os::cpu_brand(), IDLE_TICK, || {
                (os::cpu_times(), os::mem_info())
            })
        })
        .expect("spawn sysinfo thread");
    rx
}

/// Sample every [`TICK`] while somebody listens; with nobody listening, look
/// again every `idle_tick`. Waking up re-baselines the CPU counters first:
/// the delta against a reading from before the nap would be an average over
/// the whole nap, not the load right now.
fn push_loop<R: FnMut() -> (Times, (u64, u64))>(
    tx: UnboundedSender<Value>,
    consumers: Arc<dyn Fn() -> usize + Send + Sync>,
    brand: String,
    idle_tick: Duration,
    mut read: R,
) {
    let mut window = VecDeque::new();
    let mut live = false;
    loop {
        if consumers() == 0 {
            if tx.is_closed() {
                return;
            }
            std::thread::sleep(idle_tick);
            live = false;
            continue;
        }
        if !live {
            window = VecDeque::from([read().0]);
            std::thread::sleep(WARMUP);
            live = true;
        }
        let (times, mem) = read();
        if !send(&tx, &brand, windowed_load(&mut window, times), mem) {
            return;
        }
        std::thread::sleep(TICK);
    }
}

/// Mean load between the oldest reading in the window and `next`.
fn windowed_load(window: &mut VecDeque<Times>, next: Times) -> f64 {
    let load = window.front().map_or(0.0, |&old| cpu_load_pct(old, next));
    window.push_back(next);
    while window.len() > WINDOW {
        window.pop_front();
    }
    load
}

/// `max` is the full scale of a graph: without it clients can only stretch the
/// recent samples to the tile, which turns idle noise into cliffs.
fn send(tx: &UnboundedSender<Value>, brand: &str, load: f64, (tot, avail): (u64, u64)) -> bool {
    let used = tot.saturating_sub(avail) as f64;
    let pct = if tot == 0 {
        0.0
    } else {
        100.0 * used / tot as f64
    };
    let total_gb: f64 = format!("{:.1}", tot as f64 / GB).parse().unwrap_or(0.0);
    tx.send(json!({
        "si-load-cpu": {"title": "CPU Load", "description": brand, "value": format!("{load:.0}"), "suffix": "%", "max": 100},
        "si-temperature-cpu": {"title": "CPU Temperature", "description": brand, "value": null, "suffix": "°C"},
        "si-load-p-ram": {"title": "RAM Usage", "value": format!("{pct:.0}"), "suffix": "%", "max": 100},
        "si-load-gb-ram": {"title": "RAM Usage", "value": format!("{:.1}", used / GB), "suffix": "GB", "max": total_gb},
    }))
    .is_ok()
}

fn cpu_load_pct(a: Times, b: Times) -> f64 {
    let s = |x: u64, y: u64| x.saturating_sub(y);
    let (i, k, u) = (s(b.0, a.0), s(b.1, a.1), s(b.2, a.2));
    if u + k == 0 {
        return 0.0;
    }
    100.0 * (u + k).saturating_sub(i) as f64 / (u + k) as f64
}

#[cfg(windows)]
mod os {
    use std::{mem::size_of, ptr::null_mut};
    #[repr(C)]
    #[derive(Default)]
    struct Filetime(u32, u32);
    #[repr(C)]
    #[derive(Default)]
    struct MemStat {
        len: u32,
        _load: u32,
        tot_p: u64,
        av_p: u64,
        _rest: [u64; 5],
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemTimes(i: *mut Filetime, k: *mut Filetime, u: *mut Filetime) -> i32;
        fn GlobalMemoryStatusEx(buf: *mut MemStat) -> i32;
    }
    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueA(
            k: usize,
            s: *const u8,
            v: *const u8,
            f: u32,
            t: *mut u32,
            d: *mut u8,
            l: *mut u32,
        ) -> i32;
    }
    pub fn cpu_times() -> (u64, u64, u64) {
        let (mut i, mut k, mut u) = Default::default();
        if unsafe { GetSystemTimes(&mut i, &mut k, &mut u) } == 0 {
            return (0, 0, 0);
        }
        let r = |f: Filetime| ((f.1 as u64) << 32) | f.0 as u64;
        (r(i), r(k), r(u))
    }
    pub fn mem_info() -> (u64, u64) {
        let mut b = MemStat {
            len: size_of::<MemStat>() as u32,
            ..Default::default()
        };
        if unsafe { GlobalMemoryStatusEx(&mut b) } != 0 {
            (b.tot_p, b.av_p)
        } else {
            (0, 0)
        }
    }
    pub fn cpu_brand() -> String {
        let (mut buf, mut len) = ([0u8; 256], 256u32);
        let sub = c"HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0"
            .as_ptr()
            .cast();
        let val = c"ProcessorNameString".as_ptr().cast();
        let ok = unsafe {
            RegGetValueA(
                0x8000_0002,
                sub,
                val,
                2,
                null_mut(),
                buf.as_mut_ptr(),
                &mut len,
            )
        };
        if ok == 0 {
            let end = buf.iter().position(|&b| b == 0).unwrap_or(256);
            let s = String::from_utf8_lossy(&buf[..end]).trim().to_string();
            if !s.is_empty() {
                return s;
            }
        }
        "CPU".into()
    }
}

#[cfg(target_os = "linux")]
mod os {
    fn read(p: &str) -> String {
        std::fs::read_to_string(p).unwrap_or_default()
    }
    pub fn cpu_times() -> (u64, u64, u64) {
        parse_proc_stat(&read("/proc/stat")).unwrap_or_default()
    }
    pub fn parse_proc_stat(stat: &str) -> Option<(u64, u64, u64)> {
        let mut it = stat.lines().next()?.split_whitespace();
        it.next()?;
        let f: Vec<u64> = it.map(str::parse).collect::<Result<_, _>>().ok()?;
        let g = |i| f.get(i).copied().unwrap_or(0);
        let idle = g(3) + g(4);
        (f.len() >= 4).then(|| (idle, g(2) + g(5) + g(6) + g(7) + idle, g(0) + g(1)))
    }
    pub fn mem_info() -> (u64, u64) {
        parse_meminfo(&read("/proc/meminfo"))
    }
    fn mem_kb(info: &str, key: &str) -> Option<u64> {
        let l = info.lines().find(|l| l.starts_with(key))?;
        let kb: u64 = l.split_whitespace().nth(1)?.parse().ok()?;
        Some(kb.saturating_mul(1024))
    }
    pub fn parse_meminfo(info: &str) -> (u64, u64) {
        let av = mem_kb(info, "MemAvailable:").or_else(|| mem_kb(info, "MemFree:"));
        (mem_kb(info, "MemTotal:").unwrap_or(0), av.unwrap_or(0))
    }
    pub fn cpu_brand() -> String {
        parse_cpu_brand(&read("/proc/cpuinfo"))
    }
    pub fn parse_cpu_brand(info: &str) -> String {
        info.lines()
            .filter_map(|l| l.strip_prefix("model name")?.split_once(':'))
            .map(|(_, v)| v.trim())
            .find(|v| !v.is_empty())
            .unwrap_or("CPU")
            .into()
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod os {
    pub fn cpu_times() -> (u64, u64, u64) {
        (0, 0, 0)
    }
    pub fn mem_info() -> (u64, u64) {
        (0, 0)
    }
    pub fn cpu_brand() -> String {
        "CPU".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn one(load: f64, mem: (u64, u64)) -> Value {
        let (tx, mut rx) = mpsc::unbounded_channel();
        assert!(send(&tx, "Ryzen 7", load, mem));
        rx.try_recv().unwrap()
    }
    #[test]
    fn payload_load_channel_and_declarations() {
        let (tx, rx) = mpsc::unbounded_channel();
        drop(rx);
        assert!(!send(&tx, "CPU", 1.0, (8, 4)));
        let p = one(12.345, (8 << 30, 2 << 30));
        let mut keys: Vec<_> = p.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        let want = [
            "si-load-cpu",
            "si-load-gb-ram",
            "si-load-p-ram",
            "si-temperature-cpu",
        ];
        assert_eq!(keys, want);
        assert_eq!(p["si-load-cpu"]["value"], "12");
        assert_eq!(p["si-load-cpu"]["description"], "Ryzen 7");
        assert!(p["si-temperature-cpu"]["value"].is_null());
        assert_eq!(p["si-load-p-ram"]["value"], "75");
        assert_eq!(p["si-load-gb-ram"]["value"], "6.0");
        assert_eq!(p["si-load-cpu"]["max"], 100);
        assert_eq!(p["si-load-p-ram"]["max"], 100);
        assert_eq!(p["si-load-gb-ram"]["max"], 8.0);
        assert_eq!(one(0.0, (0, 0))["si-load-p-ram"]["value"], "0");
        assert_eq!(one(0.0, (1_000, 5_000))["si-load-p-ram"]["value"], "0");
        for (a, b, pct) in [
            ((0, 0, 0), (50, 60, 40), 50.0),
            ((100, 100, 0), (200, 200, 0), 0.0),
            ((0, 0, 0), (0, 30, 70), 100.0),
            ((5, 5, 5), (5, 5, 5), 0.0),
            ((100, 100, 100), (0, 0, 0), 0.0),
        ] {
            assert_eq!(cpu_load_pct(a, b), pct);
        }
        let decls = input_declarations();
        assert_eq!(decls.len(), 2);
        for (v, _, f, c, m) in decls {
            assert!(is_sysinfo_action(v) && f == "fas" && c.len() == 7 && m == "graph");
        }
        assert!(!is_sysinfo_action("si-load-cpu") && !is_sysinfo_action(""));
        let (b, (tot, av), (i, k, u)) = (os::cpu_brand(), os::mem_info(), os::cpu_times());
        assert!(!b.is_empty() && b == b.trim() && (av <= tot || tot == 0));
        assert!(i <= k || (i, k, u) == (0, 0, 0));
    }
    #[test]
    fn load_is_averaged_over_the_window() {
        // One fully busy tick between idle ones is spread, not spiked to 100 %.
        let mut w = VecDeque::from([(0, 0, 0)]);
        let mut at = |idle, user| windowed_load(&mut w, (idle, idle, user));
        assert_eq!(at(100, 0), 0.0);
        assert_eq!(at(100, 100), 50.0);
        assert_eq!(at(200, 100).round(), 33.0);
        assert_eq!(at(300, 100).round(), 33.0);
        assert_eq!(at(400, 100), 0.0);
    }
    #[tokio::test]
    async fn spawn_push_delivers_initial_sample() {
        let mut rx = spawn_push(Arc::new(|| 1usize));
        let p = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        let load: f64 = p["si-load-cpu"]["value"].as_str().unwrap().parse().unwrap();
        assert!((0.0..=100.0).contains(&load));
        assert!(p["si-load-gb-ram"]["value"].is_string());
    }
    #[tokio::test]
    async fn gated_poller_sleeps_without_consumers_and_rebaselines_on_wake() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering::Relaxed},
            Mutex,
        };
        use std::time::Instant;
        let consumers = Arc::new(AtomicUsize::new(0));
        // Counters driven by the clock: 100 % busy until `flip`, 50 % after.
        // Whatever moment the poller samples, a fresh delta is exactly 50 %
        // while one stretched across `flip` reads higher.
        let (start, flip) = (Instant::now(), Arc::new(Mutex::new(None::<Duration>)));
        let read = {
            let flip = flip.clone();
            move || {
                let t = start.elapsed().as_micros() as u64;
                let f = flip.lock().unwrap().map_or(t, |f| f.as_micros() as u64);
                let busy = f + (t - f) / 2;
                ((t - busy, t - busy, busy), (8 << 30, 4 << 30))
            }
        };
        let counting = {
            let n = consumers.clone();
            Arc::new(move || n.load(Relaxed)) as Arc<dyn Fn() -> usize + Send + Sync>
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        std::thread::spawn(move || {
            push_loop(tx, counting, "CPU".into(), Duration::from_millis(5), read)
        });
        // Nobody listens: a live poller would have sent by now (WARMUP).
        std::thread::sleep(WARMUP + Duration::from_millis(100));
        assert!(matches!(
            rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        // A tablet connects.
        *flip.lock().unwrap() = Some(start.elapsed());
        consumers.store(1, Relaxed);
        let p = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(p["si-load-cpu"]["value"], "50");
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_proc_parsers() {
        let (s, m, b) = (os::parse_proc_stat, os::parse_meminfo, os::parse_cpu_brand);
        let raw = "cpu  74608 2520 24433 1117073 6176 0 1292 0 0 0\ncpu0 1 2 3 4\n";
        assert_eq!(s(raw), Some((1_123_249, 1_148_974, 77_128)));
        assert_eq!(s("cpu  10 0 20 70\n"), Some((70, 90, 10)));
        let (s1, s2) = (
            s("cpu 100 0 0 300 0 0 0 0\n").unwrap(),
            s("cpu 150 0 50 600 0 0 0 0\n").unwrap(),
        );
        assert_eq!(cpu_load_pct(s1, s2), 25.0);
        for bad in ["", "cpu\n", "intr 0\ncpu 1 2 3 4\n"] {
            assert!(s(bad).is_none());
        }
        let m1 = "MemTotal: x kB\nMemFree: 1000 kB\nMemAvailable: 9000 kB\n";
        assert_eq!(m(m1), (0, 9000 * 1024));
        assert_eq!(
            m("MemTotal: 16090 kB\nMemFree: 1000 kB\n"),
            (16_090 * 1024, 1000 * 1024)
        );
        assert_eq!(b("processor\t: 0\nmodel name\t: Intel i7\n"), "Intel i7");
        assert_eq!(b(""), "CPU");
    }
}
