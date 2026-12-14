//! In-memory OBS state, event/response reducer, and snapshot builder.

use std::collections::HashMap;
use std::hash::Hash;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Debug, PartialEq)]
pub enum QueryCtx {
    None,
    Input(String),
    Scene(String),
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ObsState {
    pub connected: bool,
    pub auth_failed: bool,
    pub obs_version: Option<String>,
    pub current_scene: Option<String>,
    pub scenes: Vec<String>,
    pub studio_mode: bool,
    pub recording: bool,
    pub streaming: bool,
    pub replay_buffer_active: bool,
    pub scene_items: HashMap<(String, String), bool>,
    pub scene_item_ids: HashMap<(String, String), String>,
    pub input_mutes: HashMap<String, bool>,
    pub input_volumes: HashMap<String, f64>,
    pub source_filters: HashMap<(String, String), bool>,
}

fn set_val<T: PartialEq>(slot: &mut T, next: T) -> bool {
    (*slot != next).then(|| *slot = next).is_some()
}
fn set_map<K: Eq + Hash, V: PartialEq>(m: &mut HashMap<K, V>, k: K, v: V) -> bool {
    (m.get(&k) != Some(&v)).then(|| m.insert(k, v)).is_some()
}
pub(crate) fn jstr<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k)?.as_str()
}
pub(crate) fn jbool(v: &Value, k: &str) -> Option<bool> {
    v.get(k)?.as_bool()
}
pub(crate) fn ji64(v: &Value, k: &str) -> Option<i64> {
    v.get(k)?.as_i64()
}

fn set_bool(slot: &mut bool, d: &Value, k: &str, def: bool) -> Option<bool> {
    Some(set_val(slot, jbool(d, k).or_else(|| def.then_some(false))?))
}

impl ObsState {
    pub fn reset_connection(&mut self) {
        (self.connected, self.auth_failed, self.obs_version) = (false, false, None);
    }
    pub fn set_connected(&mut self, ver: String) {
        (self.connected, self.auth_failed, self.obs_version) = (true, false, Some(ver));
    }
    pub fn set_auth_failed(&mut self) {
        (self.connected, self.auth_failed) = (false, true);
    }
    pub fn clear_session(&mut self) {
        let (c, a, v) = (self.connected, self.auth_failed, self.obs_version.take());
        *self = Self {
            connected: c,
            auth_failed: a,
            obs_version: v,
            ..Default::default()
        };
    }
    pub fn knows_scene_item(&self, scene: &str, id: &str) -> bool {
        self.scene_item_ids.contains_key(&(scene.into(), id.into()))
    }
    fn set_item(&mut self, sc: &str, id: &str, src: &str, en: bool) -> bool {
        let a = set_map(&mut self.scene_item_ids, (sc.into(), id.into()), src.into());
        set_map(&mut self.scene_items, (sc.into(), src.into()), en) || a
    }
    fn set_scene(&mut self, d: &Value, k: &str) -> Option<bool> {
        Some(set_val(&mut self.current_scene, Some(jstr(d, k)?.into())))
    }
    pub fn handle_event(&mut self, ev: &str, d: &Value) -> bool {
        self.apply(ev, &QueryCtx::None, d, false).unwrap_or(false)
    }
    pub fn handle_response(&mut self, req: &str, ctx: &QueryCtx, d: &Value) -> bool {
        self.apply(req, ctx, d, true).unwrap_or(false)
    }

    fn apply(&mut self, op: &str, ctx: &QueryCtx, d: &Value, resp: bool) -> Option<bool> {
        let inp = || match ctx {
            QueryCtx::Input(i) if resp => Some(i.as_str()),
            _ if !resp => jstr(d, "inputName"),
            _ => None,
        };
        match op {
            "CurrentProgramSceneChanged" => self.set_scene(d, "sceneName"),
            "GetCurrentProgramScene" => self.set_scene(d, "currentProgramSceneName"),
            "SceneListChanged" | "GetSceneList" => {
                let sc = d.get("scenes").and_then(Value::as_array).map(|a| {
                    a.iter()
                        .filter_map(|s| jstr(s, "sceneName").map(Into::into))
                        .collect()
                });
                let a = sc.is_some_and(|s| set_val(&mut self.scenes, s));
                let b = resp
                    && self
                        .set_scene(d, "currentProgramSceneName")
                        .unwrap_or(false);
                Some(a || b)
            }
            "SceneItemEnableStateChanged" => {
                let (sc, id) = (jstr(d, "sceneName")?, ji64(d, "sceneItemId")?.to_string());
                let src = self.scene_item_ids.get(&(sc.into(), id.clone()))?.clone();
                Some(self.set_item(sc, &id, &src, jbool(d, "sceneItemEnabled")?))
            }
            "GetSceneItemList" => {
                let QueryCtx::Scene(sc) = ctx else {
                    return None;
                };
                let mut ch = false;
                for it in d.get("sceneItems")?.as_array()? {
                    if let (Some(id), Some(src)) = (ji64(it, "sceneItemId"), jstr(it, "sourceName"))
                    {
                        let en = jbool(it, "sceneItemEnabled").unwrap_or(false);
                        ch |= self.set_item(sc, &id.to_string(), src, en);
                    }
                }
                Some(ch)
            }
            "InputMuteStateChanged" | "GetInputMute" => {
                let m = jbool(d, "inputMuted").or_else(|| resp.then_some(false))?;
                Some(set_map(&mut self.input_mutes, inp()?.into(), m))
            }
            "InputVolumeStateChanged" | "GetInputVolume" => {
                let v = (d.get("inputVolumeMul")?.as_f64()? * 1e3).round() / 1e3;
                Some(set_map(&mut self.input_volumes, inp()?.into(), v))
            }
            "SourceFilterEnableStateChanged" => {
                let key = (jstr(d, "sourceName")?.into(), jstr(d, "filterName")?.into());
                Some(set_map(
                    &mut self.source_filters,
                    key,
                    jbool(d, "filterEnabled")?,
                ))
            }
            "GetSourceFilterList" => {
                let QueryCtx::Input(src) = ctx else {
                    return None;
                };
                let mut ch = false;
                for f in d.get("filters")?.as_array()? {
                    if let (Some(n), Some(e)) = (jstr(f, "filterName"), jbool(f, "filterEnabled")) {
                        ch |= set_map(&mut self.source_filters, (src.clone(), n.into()), e);
                    }
                }
                Some(ch)
            }
            "StudioModeStateChanged" | "GetStudioModeEnabled" => {
                set_bool(&mut self.studio_mode, d, "studioModeEnabled", resp)
            }
            "RecordStateChanged" | "GetRecordStatus" => {
                set_bool(&mut self.recording, d, "outputActive", resp)
            }
            "StreamStateChanged" | "GetStreamStatus" => {
                set_bool(&mut self.streaming, d, "outputActive", resp)
            }
            "ReplayBufferStateChanged" => {
                set_bool(&mut self.replay_buffer_active, d, "outputActive", false)
            }
            _ => None,
        }
    }

    pub fn to_snapshot(&self) -> Value {
        let cur = self.current_scene.as_deref();
        let (mut srcs, mut mutes, mut flts) = (Vec::new(), Vec::new(), Vec::new());
        let mut m = serde_json::Map::new();
        for s in &self.scenes {
            let k = json!({"scene": s}).to_string();
            m.insert(k, json!(Some(s.as_str()) == cur));
        }
        for ((s, src), &en) in &self.scene_items {
            if cur == Some(s.as_str()) {
                m.insert(format!("::{src}"), json!(en));
                if en {
                    srcs.push(src.as_str());
                }
            }
        }
        for (i, &b) in &self.input_mutes {
            m.insert(i.clone(), json!(b));
            if b {
                mutes.push(i.as_str());
            }
        }
        for (i, &v) in &self.input_volumes {
            m.insert(format!("obs-audio-slider_{i}"), json!(v));
            let k = format!("obs-audio-slider_{}", json!({"device": i}));
            m.insert(k, json!(v));
        }
        for ((s, f), &en) in &self.source_filters {
            m.insert(format!("::::{f}"), json!(en));
            m.insert(format!("::{s}::{f}"), json!(en));
            if en && !flts.contains(&f.as_str()) {
                flts.push(f.as_str());
            }
        }
        let base = json!({
            "obs-scene": cur.unwrap_or_default(), "obs-studio-mode": self.studio_mode,
            "obs-record": self.recording, "obs-stream": self.streaming,
            "obs-source": srcs, "obs-device-audio": mutes, "obs-filter": flts,
        });
        m.extend(base.as_object().unwrap().clone());
        Value::Object(m)
    }

    pub fn take_reset_snapshot(&mut self) -> Value {
        let mut snap = self.to_snapshot();
        if let Some(obj) = snap.as_object_mut() {
            for v in obj.values_mut() {
                *v = match v {
                    Value::String(_) => json!(""),
                    Value::Array(_) => json!([]),
                    Value::Bool(_) => json!(false),
                    Value::Number(_) => json!(0.0),
                    _ => continue,
                };
            }
        }
        self.clear_session();
        snap
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn j(s: &str) -> Value {
        serde_json::from_str(s).unwrap()
    }

    fn seed() -> ObsState {
        let mut s = ObsState {
            scenes: vec!["Intro".into(), "Game".into()],
            current_scene: Some("Game".into()),
            ..Default::default()
        };
        let it = r#"{"sceneItems":[{"sceneItemId":7,"sourceName":"Webcam","sceneItemEnabled":true},{"sceneItemId":8,"sourceName":"Overlay","sceneItemEnabled":false}]}"#;
        s.handle_response("GetSceneItemList", &QueryCtx::Scene("Game".into()), &j(it));
        s
    }

    macro_rules! check_tbl {
        (ev $s:expr; $($k:literal => $d:literal = $w:expr;)*) => { $(assert_eq!($s.handle_event($k, &j($d)), $w);)* };
        (rp $s:expr; $($k:literal, $c:expr => $d:literal;)*) => { $(assert!($s.handle_response($k, $c, &j($d)));)* };
    }

    #[test]
    fn reducer_events_and_responses() {
        let mut s = seed();
        assert!(s.knows_scene_item("Game", "7") && !s.knows_scene_item("Game", "99"));
        check_tbl! { ev s;
            "CurrentProgramSceneChanged" => r#"{"sceneName":"Intro"}"# = true;
            "CurrentProgramSceneChanged" => r#"{"sceneName":"Intro"}"# = false;
            "StudioModeStateChanged" => r#"{"studioModeEnabled":true}"# = true;
            "RecordStateChanged" => r#"{"outputActive":true}"# = true;
            "InputMuteStateChanged" => r#"{"inputName":"Mic","inputMuted":true}"# = true;
            "InputVolumeStateChanged" => r#"{"inputName":"Mic","inputVolumeMul":0.75}"# = true;
            "SourceFilterEnableStateChanged" => r#"{"sourceName":"Webcam","filterName":"CC","filterEnabled":true}"# = true;
            "SceneItemEnableStateChanged" => r#"{"sceneName":"Game","sceneItemId":7,"sceneItemEnabled":false}"# = true;
            "SceneItemEnableStateChanged" => r#"{"sceneName":"Game","sceneItemId":99,"sceneItemEnabled":true}"# = false;
        }
        assert!(s.current_scene.as_deref() == Some("Intro") && s.studio_mode && s.recording);
        assert!(
            s.input_mutes["Mic"]
                && s.input_volumes["Mic"] == 0.75
                && !s.scene_items[&("Game".into(), "Webcam".into())]
        );

        let mut i = ObsState::default();
        let (no, mic, cam) = (
            QueryCtx::None,
            QueryCtx::Input("Mic".into()),
            QueryCtx::Input("Cam".into()),
        );
        check_tbl! { rp i;
            "GetCurrentProgramScene", &no => r#"{"currentProgramSceneName":"Game"}"#;
            "GetSceneList", &no => r#"{"scenes":[{"sceneName":"Game"}]}"#;
            "GetStudioModeEnabled", &no => r#"{"studioModeEnabled":true}"#;
            "GetRecordStatus", &no => r#"{"outputActive":true}"#;
            "GetInputMute", &mic => r#"{"inputMuted":true}"#;
            "GetInputVolume", &mic => r#"{"inputVolumeMul":0.5}"#;
            "GetSourceFilterList", &cam => r#"{"filters":[{"filterName":"Blur","filterEnabled":false}]}"#;
        }
        assert!(
            i.scenes == ["Game"]
                && i.input_mutes["Mic"]
                && i.input_volumes["Mic"] == 0.5
                && !i.source_filters[&("Cam".into(), "Blur".into())]
        );
    }

    #[test]
    fn snapshot_and_reset_keys() {
        let mut s = seed();
        (s.studio_mode, s.recording) = (true, true);
        s.input_mutes.insert("Mic".into(), true);
        s.input_volumes.insert("Mic".into(), 0.75);
        s.source_filters
            .insert(("Webcam".into(), "Blur".into()), true);

        let snap = s.to_snapshot();
        let want = json!({
            "obs-scene": "Game", "obs-source": ["Webcam"], "obs-device-audio": ["Mic"],
            "obs-filter": ["Blur"], r#"{"scene":"Game"}"#: true, "::Webcam": true,
            "obs-audio-slider_Mic": 0.75, r#"obs-audio-slider_{"device":"Mic"}"#: 0.75,
            "::::Blur": true, "::Webcam::Blur": true,
        });
        for (k, v) in want.as_object().unwrap() {
            assert_eq!(&snap[k], v, "{k}");
        }
        let r = s.take_reset_snapshot();
        let rw = json!({
            "obs-scene": "", "obs-source": [], "obs-record": false,
            "::Webcam": false, "Mic": false, "obs-audio-slider_Mic": 0.0,
        });
        for (k, v) in rw.as_object().unwrap() {
            assert_eq!(&r[k], v, "reset {k}");
        }
        assert!(s.scenes.is_empty() && s.scene_items.is_empty() && !s.recording);
    }
}
