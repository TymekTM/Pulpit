//! Integration tests for `pulpit-ext`: lazy reload, runtime exit/retirement, and wedged isolation.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use pulpit_ext::{ExtEvent, ExtManager};
use serde_json::json;
use tokio::sync::mpsc::UnboundedReceiver;

fn write_ext(dir: &Path, name: &str, js: &str) {
    let pkg = dir.join(name);
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::write(pkg.join("index.js"), js).unwrap();
}

fn ext_js(name: &str, action: &str, init: &str, exec: &str) -> String {
    format!(
        "module.exports={{name:'{name}',inputs:[{{value:'{action}',label:'Act'}}],initExtension:function(){{{init}}},execute:function(){{{exec}}}}};"
    )
}

fn eventually(what: &str, mut ok: impl FnMut() -> bool) {
    let dl = Instant::now() + Duration::from_secs(10);
    while !ok() {
        assert!(Instant::now() < dl, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn load_one(
    pkg: &str,
    act: &str,
    init: &str,
    exec: &str,
) -> (
    tempfile::TempDir,
    Arc<ExtManager>,
    UnboundedReceiver<ExtEvent>,
) {
    let dir = tempfile::tempdir().unwrap();
    write_ext(dir.path(), pkg, &ext_js(pkg, act, init, exec));
    let (mgr, evs) = ExtManager::load(dir.path(), &json!(null), &[]);
    (dir, mgr, evs)
}

#[cfg(target_os = "linux")]
fn ext_threads(pkg: &str) -> Vec<std::path::PathBuf> {
    let mut want = format!("ext-{pkg}");
    want.truncate(15);
    std::fs::read_dir("/proc/self/task")
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| std::fs::read_to_string(p.join("comm")).is_ok_and(|c| c.trim_end() == want))
        .collect()
}

#[test]
fn stateless_stays_warm_until_idle_ttl_and_timed_persists() {
    let dir = tempfile::tempdir().unwrap();
    let body = "c+=1;__pending_set_values.push({calls:c,inits:inits});";
    let init_counter = |file: &Path| {
        let fjs = serde_json::to_string(&file.to_string_lossy()).unwrap();
        format!(
            "var n=Number(__host_read_file({fjs})||'0')+1;__host_write_file({fjs},String(n));inits=n;"
        )
    };
    let s_inits = dir.path().join("s-inits.txt");
    let l_inits = dir.path().join("l-inits.txt");
    write_ext(
        dir.path(),
        "s",
        &format!(
            "var c=0;var inits=0;{}",
            ext_js("S", "lazy-echo", &init_counter(&s_inits), body)
        ),
    );
    write_ext(
        dir.path(),
        "l",
        &format!(
            "var c=0;var inits=0;{}",
            ext_js(
                "L",
                "live-echo",
                &format!(
                    "{}setInterval(function(){{}},1000);",
                    init_counter(&l_inits)
                ),
                body
            )
        ),
    );
    let (mgr, mut evs) = ExtManager::load_with_options(
        dir.path(),
        &json!(null),
        &[],
        Duration::from_secs(30),
        Duration::from_millis(300),
    );
    assert!(mgr.has_action("lazy-echo") && mgr.has_action("live-echo"));

    let mut next_ev = || {
        let dl = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(ExtEvent::SetValue(v)) = evs.try_recv() {
                return (v["calls"].as_u64().unwrap(), v["inits"].as_u64().unwrap());
            }
            assert!(Instant::now() < dl, "no event arrived");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    // Probe ran init once for lazy extension (s), and once for resident (l).
    mgr.execute("lazy-echo", None).unwrap();
    assert_eq!(next_ev(), (1, 2));
    // Consecutive execute within idle TTL reuses the same warm Boa context (no re-init).
    mgr.execute("lazy-echo", None).unwrap();
    assert_eq!(next_ev(), (2, 2));
    assert_eq!(mgr.resident_count(), 2);

    // Wait for lazy idle TTL to expire: lazy worker exits while resident stays alive.
    #[cfg(target_os = "linux")]
    eventually("lazy thread exit", || ext_threads("s").is_empty());
    eventually("lazy retire", || mgr.resident_count() == 1);

    // Next execute transparently boots a fresh Boa context.
    mgr.execute("lazy-echo", None).unwrap();
    assert_eq!(next_ev(), (1, 3));

    mgr.execute("live-echo", None).unwrap();
    assert_eq!(next_ev(), (1, 1));
    mgr.execute("live-echo", None).unwrap();
    assert_eq!(next_ev(), (2, 1));
}

#[test]
fn classification_parking_retirement_and_race() {
    let (_d1, m1, _) = load_one("exit-onesho", "a1", "setTimeout(function(){},0);", "");
    assert_eq!(m1.resident_count(), 0);
    #[cfg(target_os = "linux")]
    eventually("probe end", || ext_threads("exit-onesho").is_empty());

    let (_d2, m2, _) = load_one(
        "exit-onesh-iv",
        "a2",
        "setTimeout(function(){setInterval(function(){},60000);},0);",
        "",
    );
    assert_eq!(m2.resident_count(), 1);

    let (_d3, m3, _) = load_one("exit-pinned", "a3", "process.nextTick(function(){});", "");
    assert_eq!(m3.resident_count(), 1);
    std::thread::sleep(Duration::from_millis(500));
    #[cfg(target_os = "linux")]
    {
        let switches = |ts: &[std::path::PathBuf]| -> u64 {
            ts.iter()
                .filter_map(|t| {
                    std::fs::read_to_string(t.join("status"))
                        .ok()?
                        .lines()
                        .find_map(|l| {
                            l.strip_prefix("voluntary_ctxt_switches:")?
                                .trim()
                                .parse::<u64>()
                                .ok()
                        })
                })
                .sum()
        };
        let ts = ext_threads("exit-pinned");
        assert_eq!(ts.len(), 1);
        let before = switches(&ts);
        std::thread::sleep(Duration::from_millis(3500));
        assert_eq!(
            switches(&ts) - before,
            0,
            "drained pinned runtime woke while idle"
        );
    }
    m3.execute("a3", None).unwrap();
    assert_eq!(m3.resident_count(), 1);

    let (_d4, m4, _) = load_one("exit-liveone", "a4", "setInterval(function(){},60000);", "");
    assert_eq!(m4.resident_count(), 1);
    m4.execute("a4", None).unwrap();
    #[cfg(target_os = "linux")]
    assert_eq!(ext_threads("exit-liveone").len(), 1);

    // Stateless stays warm briefly, then retires after idle TTL and respawns on demand
    let d5 = tempfile::tempdir().unwrap();
    write_ext(
        d5.path(),
        "exit-stateless",
        &ext_js(
            "exit-stateless",
            "a5",
            "",
            "__pending_set_values.push({ran:true});",
        ),
    );
    let (m5, mut evs) = ExtManager::load_with_options(
        d5.path(),
        &json!(null),
        &[],
        Duration::from_secs(30),
        Duration::from_millis(200),
    );
    assert_eq!(m5.resident_count(), 0);
    m5.execute("a5", None).unwrap();
    #[cfg(target_os = "linux")]
    eventually("thread exit", || ext_threads("exit-stateless").is_empty());
    eventually("retire", || m5.resident_count() == 0);
    assert!(evs.try_recv().is_ok());
    m5.execute("a5", None).unwrap();

    // Rapid concurrent executes across idle-TTL expiry boundary lose zero presses
    let d6 = tempfile::tempdir().unwrap();
    write_ext(
        d6.path(),
        "exit-race",
        &ext_js("exit-race", "a6", "", "__pending_set_values.push({ok:1});"),
    );
    let (race, mut race_evs) = ExtManager::load_with_options(
        d6.path(),
        &json!(null),
        &[],
        Duration::from_secs(30),
        Duration::from_millis(20),
    );
    let total_presses = 4 * 15;
    let ws: Vec<_> = (0..4)
        .map(|tid| {
            let m = Arc::clone(&race);
            std::thread::spawn(move || {
                for i in 0..15 {
                    m.execute("a6", None).unwrap();
                    let pause = match (tid + i) % 4 {
                        0 => 0,
                        1 => 18,
                        2 => 20,
                        _ => 24,
                    };
                    if pause > 0 {
                        std::thread::sleep(Duration::from_millis(pause));
                    }
                }
            })
        })
        .collect();
    for w in ws {
        w.join().unwrap();
    }
    let mut got = 0usize;
    while race_evs.try_recv().is_ok() {
        got += 1;
    }
    assert_eq!(
        got, total_presses,
        "lost execute events across idle expiry race"
    );
}

#[test]
fn wedged_dispatch_and_wedged_spawn() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("wedged.marker");
    let mjs = serde_json::to_string(&marker.to_string_lossy()).unwrap();
    let exec = format!("__host_write_file({mjs},'1');while(true){{}}");
    write_ext(
        dir.path(),
        "wedged-test",
        &ext_js("W", "w-act", "setInterval(function(){},60000);", &exec),
    );
    let (mgr, _) = ExtManager::load(dir.path(), &json!(null), &[]);
    let stuck = Arc::clone(&mgr);
    std::thread::spawn(move || {
        let _ = stuck.execute("w-act", None);
    });
    eventually("marker", || marker.exists());

    let t0 = Instant::now();
    let summary = mgr.summary();
    assert_eq!((summary.len(), summary[0].0.as_str()), (1, "wedged-test"));
    assert!(t0.elapsed() < Duration::from_secs(5));

    let dir2 = tempfile::tempdir().unwrap();
    write_ext(
        dir2.path(),
        "wload",
        &ext_js("WL", "wl-act", "", "return 'ok';"),
    );
    let (m2, _) = ExtManager::load_with_spawn_timeout(
        dir2.path(),
        &json!(null),
        &[],
        Duration::from_millis(200),
    );
    std::fs::write(dir2.path().join("wload/index.js"), "while(true){}").unwrap();

    let t1 = Instant::now();
    assert!(m2.execute("wl-act", None).is_err() && t1.elapsed() >= Duration::from_millis(200));
    let t2 = Instant::now();
    assert!(m2
        .execute("wl-act", None)
        .unwrap_err()
        .to_string()
        .contains("is disabled"));
    assert!(t2.elapsed() < Duration::from_millis(200));
}
