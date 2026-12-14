//! Per-type button style resolution (1:1 port of Deckboard's buttonprops & FA icons).

use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

use serde_json::Value;

const BUTTONPROPS_JSON: &str = include_str!("../assets/buttonprops.json");
const ICONS_JSON: &str = include_str!("../assets/icons.json");
pub const FALLBACK_COLOR: &str = "#95a5a6";

#[derive(Debug, Clone)]
pub struct ExtInput {
    pub value: String,
    pub icon: Option<String>,
    pub color: Option<String>,
    pub font_icon: Option<String>,
    pub mode: Option<String>,
    pub command: Option<String>,
}

fn ext_inputs() -> &'static RwLock<HashMap<String, ExtInput>> {
    static INPUTS: OnceLock<RwLock<HashMap<String, ExtInput>>> = OnceLock::new();
    INPUTS.get_or_init(|| RwLock::new(HashMap::new()))
}

pub fn register_extension_input(input: ExtInput) {
    if !input.value.is_empty() {
        ext_inputs()
            .write()
            .unwrap()
            .insert(input.value.clone(), input);
    }
}

#[derive(Debug, Clone, Default)]
pub struct Props {
    pub unicode: Option<String>,
    pub color: Option<String>,
    pub prefix: Option<String>,
    pub app: Option<String>,
    pub toggle_key: Option<String>,
    pub json_key: Option<String>,
}

pub struct StyleResolver {
    basic: HashMap<String, Props>,
    playback: HashMap<String, Props>,
    stream: HashMap<String, Props>,
    icons_fas: HashMap<String, String>,
    icons_fab: HashMap<String, String>,
}

fn map_obj<T>(v: &Value, f: impl Fn(&Value) -> T) -> HashMap<String, T> {
    v.as_object()
        .map(|m| m.iter().map(|(k, v)| (k.clone(), f(v))).collect())
        .unwrap_or_default()
}

impl StyleResolver {
    pub fn global() -> &'static StyleResolver {
        static R: OnceLock<StyleResolver> = OnceLock::new();
        R.get_or_init(StyleResolver::load)
    }

    fn load() -> StyleResolver {
        let bp: Value = serde_json::from_str(BUTTONPROPS_JSON).expect("buttonprops.json");
        let ic: Value = serde_json::from_str(ICONS_JSON).expect("icons.json");
        let p = |v: &Value| {
            let s = |k| v.get(k).and_then(Value::as_str).map(str::to_string);
            Props {
                unicode: s("unicode"),
                color: s("color"),
                prefix: s("prefix"),
                app: s("app"),
                toggle_key: s("toggle_key").or_else(|| s("toggleKey")),
                json_key: s("jsonKey"),
            }
        };
        let sv = |v: &Value| v.as_str().unwrap_or("").to_string();
        StyleResolver {
            basic: map_obj(&bp["basic"], p),
            playback: map_obj(&bp["playback"], p),
            stream: map_obj(&bp["streamControl"], p),
            icons_fas: map_obj(&ic["fas"], sv),
            icons_fab: map_obj(&ic["fab"], sv),
        }
    }

    pub fn props_for(&self, kind: &str, command: Option<&str>) -> Props {
        let colored = |m: &HashMap<String, Props>, c: &str| Props {
            color: Some(c.into()),
            ..m.get(command.unwrap_or("")).cloned().unwrap_or_default()
        };
        if kind == "vol" {
            colored(&self.playback, "#F5AB35")
        } else if kind.contains("spotify-playback") {
            colored(&self.playback, "#1DB954")
        } else if kind.starts_with("slobs") && kind.contains("slobs-control") {
            colored(&self.stream, "#128079")
        } else if kind.starts_with("obs") && kind.contains("obs-control") {
            colored(&self.stream, "#2C3E50")
        } else {
            self.basic
                .get(kind)
                .cloned()
                .unwrap_or_else(|| self.ext_props(kind))
        }
    }

    fn ext_props(&self, kind: &str) -> Props {
        let Some(inp) = ext_inputs().read().unwrap().get(kind).cloned() else {
            return Props::default();
        };
        let prefix = inp.font_icon.unwrap_or_else(|| "fas".into());
        let icon = inp.icon.as_deref().unwrap_or("exclamation-circle");
        let custom = inp.mode.as_deref() == Some("custom-value");
        Props {
            unicode: self.icon_unicode(icon, &prefix),
            color: inp.color,
            prefix: Some(prefix),
            app: custom.then(|| "custom-value".into()),
            toggle_key: custom.then(|| inp.command.unwrap_or_else(|| kind.into())),
            json_key: None,
        }
    }

    pub fn icon_unicode(&self, icon: &str, prefix: &str) -> Option<String> {
        let map = if prefix == "fab" {
            &self.icons_fab
        } else {
            &self.icons_fas
        };
        let ch = u32::from_str_radix(map.get(icon)?, 16)
            .ok()
            .and_then(char::from_u32);
        Some(ch.map_or_else(String::new, |c| c.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_builtin_extension_and_picker_icons() {
        let cp = |u: Option<String>| u?.chars().next().map(|c| c as u32);
        let r = StyleResolver::global();
        let p = r.props_for("vol", Some("vol_mute"));
        let u = p.unicode.unwrap();
        assert!(p.color.as_deref() == Some("#F5AB35") && u.chars().count() == 1);
        assert!(u.chars().next().unwrap() as u32 >= 0xf000);

        let p = r.props_for("obs-control", Some("stream"));
        assert!(p.color.as_deref() == Some("#2C3E50") && p.prefix.as_deref() == Some("fab"));
        assert_eq!(r.props_for("key", None).color.as_deref(), Some("#EF4836"));
        assert_eq!(r.props_for("url", None).color.as_deref(), Some("#22A7F0"));
        let p = r.props_for("totally-custom", None);
        assert!(p.unicode.is_none() && p.color.is_none());

        for (v, i, c, f, m) in [
            (
                "si-cpu",
                Some("headphones"),
                "#8E44AD",
                Some("fas"),
                "graph",
            ),
            ("my-value", None, "#123456", None, "custom-value"),
        ] {
            register_extension_input(ExtInput {
                value: v.into(),
                icon: i.map(Into::into),
                color: Some(c.into()),
                font_icon: f.map(Into::into),
                mode: Some(m.into()),
                command: None,
            });
        }
        let p = r.props_for("si-cpu", None);
        assert!(p.color.as_deref() == Some("#8E44AD") && p.prefix.as_deref() == Some("fas"));
        assert_eq!(cp(p.unicode), Some(0xf025));
        let p = r.props_for("my-value", None);
        assert!(
            p.app.as_deref() == Some("custom-value") && p.toggle_key.as_deref() == Some("my-value")
        );
        assert_eq!(cp(p.unicode), Some(0xf06a));
        assert_eq!(
            cp(r.icon_unicode("angle-double-right", "fas")),
            Some(0xf101)
        );
        assert!(r.icon_unicode("no-such-icon", "fas").is_none());

        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../apps/desktop/src/icons.js"
        );
        let src = std::fs::read_to_string(path).expect("icons.js");
        let names: Vec<&str> = if let Some(s) = src.split("export const ALL_ICONS = w(`").nth(1) {
            s.split("`);").next().unwrap().split_whitespace().collect()
        } else {
            let s = src.split("export const ALL_ICONS = [").nth(1).unwrap();
            s.split("];")
                .next()
                .unwrap()
                .split('"')
                .skip(1)
                .step_by(2)
                .collect()
        };
        assert!(names.len() > 900);
        for &n in &names {
            let g = r.icon_unicode(n, "fas").unwrap_or_else(|| panic!("{n}"));
            assert_eq!(g.chars().count(), 1);
        }
    }
}
