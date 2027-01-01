//! Authoritative live-channel state engine: scalar values, ring-buffered series, and dirty patches.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Mutex;

use pulpit_proto::{ChannelInfo, ChannelValue, StateShape, StateSync};
use serde_json::Value;
use tokio::sync::Notify;

pub fn ext_channel(key: &str) -> String {
    format!("ext.{key}")
}

#[derive(Debug, Clone)]
pub struct ChannelMeta {
    pub shape: StateShape,
    pub cap: u32,
    pub title: Option<String>,
    pub suffix: Option<String>,
    pub max: Option<f64>,
}

#[derive(Default)]
struct Inner {
    channels: BTreeMap<String, ChannelMeta>,
    values: BTreeMap<String, Value>,
    series: BTreeMap<String, VecDeque<f64>>,
    dirty: BTreeSet<String>,
}

fn series_point(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s
            .chars()
            .take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+'))
            .collect::<String>()
            .parse()
            .ok(),
        Value::Object(map) => map.get("value").and_then(series_point),
        _ => None,
    }
}

pub struct StateEngine {
    inner: Mutex<Inner>,
    default_cap: u32,
    dirty_notify: Notify,
}

impl StateEngine {
    pub fn new(default_cap: u32) -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            default_cap,
            dirty_notify: Notify::new(),
        }
    }

    pub fn register(&self, channel: &str, shape: StateShape, cap: Option<u32>) {
        let mut inner = self.inner.lock().expect("state engine poisoned");
        let cap = cap.unwrap_or(self.default_cap);
        match inner
            .channels
            .get(channel)
            .map(|m| (m.shape, m.title.clone(), m.suffix.clone(), m.max))
        {
            Some((old, title, suffix, max)) if old == shape => {
                inner.channels.insert(
                    channel.into(),
                    ChannelMeta {
                        shape,
                        cap,
                        title,
                        suffix,
                        max,
                    },
                );
            }
            // Display metadata belongs to the producer, not to the tile. The
            // usual shape change is a `set` that landed before the first
            // `register` (unseen channels default to scalar), so only the
            // stored value migrates - stripping the labels here would send
            // the first client a welcome catalog its graphs cannot scale.
            Some((old, title, suffix, max)) => {
                inner.channels.insert(
                    channel.into(),
                    ChannelMeta {
                        shape,
                        cap,
                        title,
                        suffix,
                        max,
                    },
                );
                tracing::debug!(channel, from = ?old, to = ?shape, "channel shape changed, migrating value");
                if shape == StateShape::Series {
                    if let Some(pt) = inner.values.remove(channel).and_then(|v| v.as_f64()) {
                        inner.series.insert(channel.into(), VecDeque::from([pt]));
                    }
                } else if let Some(newest) =
                    inner.series.remove(channel).and_then(|b| b.back().copied())
                {
                    inner.values.insert(channel.into(), Value::from(newest));
                }
            }
            None => {
                inner.channels.insert(
                    channel.into(),
                    ChannelMeta {
                        shape,
                        cap,
                        title: None,
                        suffix: None,
                        max: None,
                    },
                );
            }
        }
    }

    pub fn set(&self, channel: &str, value: Value) {
        let mut inner = self.inner.lock().expect("state engine poisoned");
        let meta = inner
            .channels
            .entry(channel.into())
            .or_insert_with(|| ChannelMeta {
                shape: StateShape::Scalar,
                cap: self.default_cap,
                title: None,
                suffix: None,
                max: None,
            })
            .clone();
        if let Some(obj) = value.as_object() {
            if let Some(entry) = inner.channels.get_mut(channel) {
                if entry.title.is_none() {
                    entry.title = obj.get("title").and_then(Value::as_str).map(str::to_string);
                }
                if entry.suffix.is_none() {
                    entry.suffix = obj
                        .get("suffix")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                }
                if let Some(max) = obj.get("max").and_then(Value::as_f64) {
                    entry.max = Some(max);
                }
            }
        }
        match meta.shape {
            // A producer with no reading yet (e.g. no temperature sensor) says null.
            StateShape::Series if value.get("value").is_some_and(Value::is_null) => return,
            StateShape::Series => {
                let Some(pt) = series_point(&value) else {
                    tracing::warn!(channel, "non-numeric value for series channel dropped");
                    return;
                };
                let buf = inner.series.entry(channel.into()).or_default();
                buf.push_back(pt);
                while buf.len() > meta.cap as usize {
                    buf.pop_front();
                }
            }
            _ => {
                if inner.values.get(channel) == Some(&value) {
                    return;
                }
                inner.values.insert(channel.into(), value);
            }
        }
        inner.dirty.insert(channel.into());
        drop(inner);
        self.dirty_notify.notify_one();
    }

    pub fn catalog(&self) -> BTreeMap<String, ChannelInfo> {
        self.inner
            .lock()
            .expect("state engine poisoned")
            .channels
            .iter()
            .map(|(k, m)| {
                (
                    k.clone(),
                    ChannelInfo {
                        shape: m.shape,
                        cap: (m.shape == StateShape::Series).then_some(m.cap),
                        title: m.title.clone(),
                        suffix: m.suffix.clone(),
                        max: m.max,
                    },
                )
            })
            .collect()
    }

    pub fn snapshot(&self) -> StateSync {
        let inner = self.inner.lock().expect("state engine poisoned");
        StateSync {
            values: inner.values.clone(),
            series: inner
                .series
                .iter()
                .map(|(k, v)| (k.clone(), v.iter().copied().collect()))
                .collect(),
        }
    }

    pub fn mark_dirty<'a>(&self, channels: impl IntoIterator<Item = &'a str>) {
        let mut inner = self.inner.lock().expect("state engine poisoned");
        let mut any = false;
        for ch in channels {
            if inner.channels.contains_key(ch) {
                inner.dirty.insert(ch.into());
                any = true;
            }
        }
        drop(inner);
        if any {
            self.dirty_notify.notify_one();
        }
    }

    pub fn has_dirty(&self) -> bool {
        !self
            .inner
            .lock()
            .expect("state engine poisoned")
            .dirty
            .is_empty()
    }

    /// Sleeps with zero wakeups until at least one channel is marked dirty.
    pub async fn wait_dirty(&self) {
        loop {
            // Register the waiter before checking `dirty` so a concurrent `set()`
            // between check and await can never lose its wakeup.
            let notified = self.dirty_notify.notified();
            if self.has_dirty() {
                return;
            }
            notified.await;
        }
    }

    pub fn drain_dirty(&self) -> Vec<ChannelValue> {
        let mut inner = self.inner.lock().expect("state engine poisoned");
        let dirty = std::mem::take(&mut inner.dirty);
        dirty
            .into_iter()
            .filter_map(|channel| {
                let value = if inner.channels.get(&channel)?.shape == StateShape::Series {
                    Value::from(inner.series.get(&channel)?.back().copied()?)
                } else {
                    inner.values.get(&channel)?.clone()
                };
                Some(ChannelValue { channel, value })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shape_change_keeps_display_metadata() {
        // A producer that pushes before the first client triggers `register`
        // lands its reading on the default scalar channel. The tile's
        // `register` arrives right before the welcome catalog is built and
        // must only migrate the stored value, not strip the graph labels.
        let e = StateEngine::new(120);
        e.set(
            "ext.si-load-cpu",
            json!({"title": "CPU Load", "value": "12", "suffix": "%", "max": 100}),
        );
        assert_eq!(e.catalog()["ext.si-load-cpu"].shape, StateShape::Scalar);
        e.register("ext.si-load-cpu", StateShape::Series, None);
        let ch = &e.catalog()["ext.si-load-cpu"];
        assert_eq!(
            (ch.shape, ch.title.as_deref(), ch.suffix.as_deref(), ch.max),
            (StateShape::Series, Some("CPU Load"), Some("%"), Some(100.0))
        );
    }

    #[test]
    fn series_max_reaches_the_catalog_and_null_readings_are_skipped() {
        let e = StateEngine::new(120);
        e.register("ext.ram", StateShape::Series, None);
        e.set("ext.ram", json!({"value": "12.4", "max": 31.9}));
        e.register("ext.ram", StateShape::Series, None);
        assert_eq!(e.catalog()["ext.ram"].max, Some(31.9));
        e.drain_dirty();
        e.set("ext.ram", json!({"value": null}));
        assert_eq!(e.snapshot().series["ext.ram"], vec![12.4]);
        assert!(e.drain_dirty().is_empty());
    }

    #[test]
    fn scalars_series_metadata_migration_and_dirty_tracking() {
        let e = StateEngine::new(120);
        e.set("ext.speaker-muted", json!("OFF"));
        e.set("ext.speaker-muted", json!("ON"));
        e.set("ext.count", json!(3));
        assert_eq!(
            (
                &e.snapshot().values["ext.speaker-muted"],
                &e.snapshot().values["ext.count"]
            ),
            (&json!("ON"), &json!(3))
        );
        assert_eq!(e.drain_dirty().len(), 2);
        e.set("ext.speaker-muted", json!("ON"));
        assert!(e.drain_dirty().is_empty());
        e.set("ext.speaker-muted", json!("OFF"));
        assert_eq!(e.drain_dirty().len(), 1);
        assert_eq!(
            (e.catalog()["ext.count"].shape, e.catalog()["ext.count"].cap),
            (StateShape::Scalar, None)
        );

        let s = StateEngine::new(3);
        s.register("ext.cpu", StateShape::Series, None);
        for pt in [1.0, 2.0, 3.0, 4.0] {
            s.set("ext.cpu", json!(pt));
        }
        assert_eq!(s.snapshot().series["ext.cpu"], vec![2.0, 3.0, 4.0]);
        let ch = s.drain_dirty();
        assert_eq!((ch.len(), &ch[0].value), (1, &json!(4.0)));
        assert!(s.drain_dirty().is_empty());

        let d = StateEngine::new(120);
        d.register("ext.si-load-cpu", StateShape::Series, None);
        d.register("ext.si-load-gb-ram", StateShape::Series, None);
        for v in [
            json!({"title":"CPU Load","value":"45.2","suffix":"%"}),
            json!("31%"),
            json!(7),
            json!({"value":9.5}),
            json!("bad"),
            json!(null),
        ] {
            d.set("ext.si-load-cpu", v);
        }
        d.set(
            "ext.si-load-gb-ram",
            json!({"title":"RAM","value":18.7,"suffix":"GB"}),
        );
        assert_eq!(
            d.snapshot().series["ext.si-load-cpu"],
            vec![45.2, 31.0, 7.0, 9.5]
        );
        assert_eq!(d.snapshot().series["ext.si-load-gb-ram"], vec![18.7]);
        let cat = d.catalog();
        assert_eq!(
            (
                cat["ext.si-load-cpu"].title.as_deref(),
                cat["ext.si-load-cpu"].suffix.as_deref(),
                cat["ext.si-load-gb-ram"].suffix.as_deref()
            ),
            (Some("CPU Load"), Some("%"), Some("GB"))
        );

        let m = StateEngine::new(120);
        m.set("ext.cpu", json!(0.5));
        m.register("ext.cpu", StateShape::Series, None);
        assert_eq!(m.snapshot().series["ext.cpu"], vec![0.5]);
        assert!(!m.snapshot().values.contains_key("ext.cpu"));
        m.register("ext.cpu", StateShape::Scalar, None);
        assert_eq!(m.snapshot().values["ext.cpu"], 0.5);
        assert!(!m.snapshot().series.contains_key("ext.cpu"));

        let bad = StateEngine::new(120);
        bad.register("ext.cpu", StateShape::Series, None);
        bad.set("ext.cpu", json!("oops"));
        assert!(
            bad.snapshot()
                .series
                .get("ext.cpu")
                .is_none_or(Vec::is_empty)
                && bad.drain_dirty().is_empty()
        );
    }
}
