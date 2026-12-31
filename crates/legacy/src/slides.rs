//! Per-tile ordered slider lanes: latest waiting value wins while a worker runs, panic-safe.

use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

type Job = Box<dyn FnOnce() + Send + 'static>;

#[derive(Default)]
pub struct SlideLanes {
    lanes: Mutex<HashMap<i64, Option<Job>>>,
}

impl SlideLanes {
    pub fn submit(self: &Arc<Self>, tile: i64, job: impl FnOnce() + Send + 'static) {
        let mut lanes = self.lanes.lock().expect("slide lanes poisoned");
        match lanes.entry(tile) {
            Entry::Occupied(mut waiting) => {
                waiting.insert(Some(Box::new(job)));
                return;
            }
            Entry::Vacant(lane) => {
                lane.insert(None);
            }
        }
        drop(lanes);
        let runner = self.clone();
        tokio::task::spawn_blocking(move || runner.run_lane(tile, Box::new(job)));
    }

    pub fn is_idle(&self) -> bool {
        self.lanes.lock().expect("slide lanes poisoned").is_empty()
    }

    fn run_lane(self: &Arc<Self>, tile: i64, mut job: Job) {
        struct Guard(Arc<SlideLanes>, i64, bool);
        impl Drop for Guard {
            fn drop(&mut self) {
                if self.2 {
                    self.0
                        .lanes
                        .lock()
                        .expect("slide lanes poisoned")
                        .remove(&self.1);
                }
            }
        }
        let mut guard = Guard(self.clone(), tile, true);
        loop {
            job();
            let next = {
                let mut lanes = self.lanes.lock().expect("slide lanes poisoned");
                match lanes.get_mut(&tile).and_then(Option::take) {
                    Some(n) => Some(n),
                    None => {
                        lanes.remove(&tile);
                        None
                    }
                }
            };
            match next {
                Some(n) => job = n,
                None => {
                    guard.2 = false;
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    async fn wait_idle(lanes: &SlideLanes) {
        let end = tokio::time::Instant::now() + Duration::from_secs(5);
        while !lanes.is_idle() {
            assert!(
                tokio::time::Instant::now() < end,
                "slide lanes did not drain"
            );
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn latest_wins_per_tile_isolated_and_panic_safe() {
        let lanes = Arc::new(SlideLanes::default());
        let record = Arc::new(Mutex::new(Vec::new()));
        let (st_tx, st_rx) = std::sync::mpsc::channel();
        let (rel_tx, rel_rx) = std::sync::mpsc::channel();
        let r1 = record.clone();
        lanes.submit(7, move || {
            st_tx.send(()).unwrap();
            rel_rx.recv().unwrap();
            r1.lock().unwrap().push(1);
        });
        st_rx.recv().unwrap();
        let (r2, r3) = (record.clone(), record.clone());
        lanes.submit(7, move || r2.lock().unwrap().push(2));
        lanes.submit(7, move || r3.lock().unwrap().push(3));

        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        lanes.submit(2, move || {
            let _ = done_tx.send(());
        });
        tokio::time::timeout(Duration::from_secs(5), done_rx)
            .await
            .unwrap()
            .unwrap();

        rel_tx.send(()).unwrap();
        wait_idle(&lanes).await;
        assert_eq!(*record.lock().unwrap(), vec![1, 3]);

        lanes.submit(9, || panic!("backend exploded"));
        wait_idle(&lanes).await;
        let (tx, rx) = tokio::sync::oneshot::channel();
        lanes.submit(9, move || {
            let _ = tx.send(());
        });
        tokio::time::timeout(Duration::from_secs(5), rx)
            .await
            .unwrap()
            .unwrap();
        wait_idle(&lanes).await;
    }
}
