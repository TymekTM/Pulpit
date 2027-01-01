//! Board/shortcut payload mapping (1:1 port of Deckboard's wire schema).

use std::collections::HashMap;

use pulpit_db::{clamp_placement, BoardRow, ButtonRow, MAX_BOARD_DIM};
use serde_json::{json, Value};

use crate::props::{Props, StyleResolver, FALLBACK_COLOR};

const RAW_CMDS: &[&str] = &[
    "board",
    "obs-control",
    "slobs-control",
    "xsplit-control",
    "vol",
    "media-control",
];

fn opt<'a>(v: &'a Option<String>, d: &'a str) -> &'a str {
    v.as_deref().unwrap_or(d)
}

pub struct Mapper {
    resolver: &'static StyleResolver,
}

/// What the payload derives from a button's kind and the style resolver:
/// everything except the row's own fields and its two base64 images. The v2
/// tile builder needs only this, so it never copies multi-megabyte `img`/
/// `img2` strings nor allocates a JSON tree per tile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileMeta {
    pub command: String,
    pub app: Option<String>,
    pub toggle_key: Option<String>,
    pub extra: String,
    pub color: String,
    pub color2: String,
    pub unicode: String,
    pub unicode2: String,
    pub prefix: String,
}

impl Default for Mapper {
    fn default() -> Self {
        Self::new()
    }
}

impl Mapper {
    pub fn new() -> Mapper {
        Mapper {
            resolver: StyleResolver::global(),
        }
    }

    pub fn board_payload(&self, board: &BoardRow, buttons: &[ButtonRow], pro: bool) -> Value {
        let (w, h) = (
            board.width.clamp(1, MAX_BOARD_DIM),
            board.height.clamp(1, MAX_BOARD_DIM),
        );
        json!({
            "id": board.id, "name": board.name, "background": board.background,
            "layout": board.layout, "image": board.image, "sort": board.sort,
            "type": board.kind, "args": board.args, "order": board.order,
            "width": w, "height": h, "converted": board.converted, "staggered": true,
            "shortcuts": self.shortcuts_payload(w, h, buttons, pro),
        })
    }

    fn shortcuts_payload(&self, w: i64, h: i64, buttons: &[ButtonRow], pro: bool) -> Vec<Value> {
        let placed: Vec<_> = buttons
            .iter()
            .map(|b| clamp_placement(b.x.unwrap_or(0), b.y.unwrap_or(0), b.w, b.h, w, h))
            .collect();
        let mut out: Vec<Value> = buttons
            .iter()
            .zip(&placed)
            .map(|(b, &(x, y, bw, bh))| {
                let mut v = self.shortcut_payload(b);
                (v["x"], v["y"], v["w"], v["h"]) = (json!(x), json!(y), json!(bw), json!(bh));
                v
            })
            .collect();
        for y in 0..h {
            for x in 0..w {
                let hit = placed
                    .iter()
                    .any(|&(bx, by, bw, bh)| x >= bx && x < bx + bw && y >= by && y < by + bh);
                if !hit {
                    out.push(json!({ "id": null, "x": x, "y": y, "w": 1, "h": 1 }));
                }
            }
        }
        out.sort_by_key(|v| (v["y"].as_i64().unwrap_or(0), v["x"].as_i64().unwrap_or(0)));
        out.into_iter()
            .filter_map(|mut v| {
                let (x, y) = (v["x"].as_i64().unwrap_or(0), v["y"].as_i64().unwrap_or(0));
                if pro {
                    return (x < w && y < h).then_some(v);
                }
                if x >= 4 || y >= 3 {
                    return None;
                }
                v["w"] = json!(v["w"].as_i64().unwrap_or(1).min(4 - x));
                v["h"] = json!(v["h"].as_i64().unwrap_or(1).min(3 - y));
                Some(v)
            })
            .collect()
    }

    pub fn app_value(&self, b: &ButtonRow) -> Option<String> {
        let props = self.resolver.props_for(&b.kind, b.command.as_deref());
        let cmd = transform_command(&b.kind, b.command.as_deref(), &props);
        app_value(&b.kind, b.command.as_deref(), &cmd, &props)
    }

    /// `shortcut_payload`'s resolved half on its own; see [`TileMeta`].
    pub fn tile_meta(&self, b: &ButtonRow) -> TileMeta {
        let (kind, command) = (b.kind.as_str(), b.command.as_deref());
        let props = self.resolver.props_for(kind, command);
        let cmd = transform_command(kind, command, &props);
        let extra = match kind {
            "vol" if cmd == "vol_mute" => "speaker-muted".into(),
            "tool-timer" | "tool-stopwatch" | "tool-counter" => format!("tool-{}", b.id),
            "pet" => "pet".into(),
            _ => extra_listener(kind, command, &b.mode, &props),
        };
        let def_u = props.unicode.as_deref().unwrap_or("");
        let icon_u = |i: &str| self.resolver.icon_unicode(i, "fas");
        let (unicode, unicode2, prefix) = match b.icon.as_deref().filter(|s| !s.is_empty()) {
            Some(i) => {
                let i2 = b
                    .icon2
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .and_then(icon_u);
                (
                    icon_u(i).unwrap_or_default(),
                    i2.unwrap_or_else(|| def_u.into()),
                    "fas".into(),
                )
            }
            None => (
                def_u.into(),
                def_u.into(),
                props.prefix.clone().unwrap_or_else(|| "fas".into()),
            ),
        };
        let pc = props.color.as_deref();
        let (color, color2) = (
            b.color.as_deref().or(pc).unwrap_or(FALLBACK_COLOR),
            b.color2.as_deref().or(pc).unwrap_or(""),
        );
        TileMeta {
            app: app_value(kind, command, &cmd, &props),
            command: cmd,
            toggle_key: props.toggle_key,
            extra,
            color: color.into(),
            color2: color2.into(),
            unicode,
            unicode2,
            prefix,
        }
    }

    pub fn shortcut_payload(&self, b: &ButtonRow) -> Value {
        let m = self.tile_meta(b);
        let mut val = json!({
            "id": b.id, "board_id": b.board_id, "type": b.kind, "command": m.command,
            "color": m.color, "color2": m.color2,
            "img": opt(&b.img, ""), "img2": opt(&b.img2, ""),
            "icon_color": opt(&b.icon_color, ""), "icon_color2": opt(&b.icon_color2, ""),
            "position": b.position, "title": b.title,
            "title_position": b.title_position, "title_position2": b.title_position2,
            "title_color": opt(&b.title_color, "#ffffff"), "title_color2": opt(&b.title_color2, "#ffffff"),
            "title_box_color": opt(&b.title_box_color, ""), "title_box_color2": opt(&b.title_box_color2, ""),
            "border_color": opt(&b.border_color, ""), "border_color2": opt(&b.border_color2, ""),
            "options": b.options, "shape": b.shape, "shape2": b.shape2,
            "action": "", "target": "",
            "x": b.x.unwrap_or(0), "y": b.y.unwrap_or(0), "w": b.w, "h": b.h,
            "mode": b.mode, "unicode": m.unicode, "unicode2": m.unicode2, "prefix": m.prefix, "extra": m.extra,
        });
        let obj = val.as_object_mut().unwrap();
        if let Some(a) = m.app {
            obj.insert("app".into(), json!(a));
        }
        if let Some(tk) = m.toggle_key {
            obj.insert("toggle_key".into(), json!(tk));
        }
        val
    }
}

pub(crate) fn boards_payload(
    boards: &[BoardRow],
    buttons: &HashMap<i64, Vec<ButtonRow>>,
    mapper: &Mapper,
    pro: bool,
) -> Vec<Value> {
    boards
        .iter()
        .map(|b| mapper.board_payload(b, buttons.get(&b.id).map_or(&[], Vec::as_slice), pro))
        .collect()
}

fn parsed(raw: &str, key: &str) -> String {
    serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|v| v.get(key)?.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn transform_command(kind: &str, command: Option<&str>, props: &Props) -> String {
    let raw = command.unwrap_or_default();
    if RAW_CMDS.contains(&kind) {
        return raw.into();
    }
    props
        .json_key
        .as_deref()
        .map(|k| parsed(raw, k))
        .unwrap_or_default()
}

fn vm_state_key(kind: &str, raw: &str) -> Option<String> {
    let is_bus = match kind {
        "vm-toggle-strip" | "vm-slider-strip" => false,
        "vm-toggle-bus" | "vm-slider-bus" => true,
        _ => return None,
    };
    let obj = serde_json::from_str::<Value>(raw).ok()?;
    let n = obj
        .get("number")
        .and_then(|v| v.as_i64().or_else(|| v.as_str()?.trim().parse().ok()))?;
    let param = obj.get("param")?.as_str()?.trim();
    if !(0..=32).contains(&n)
        || param.is_empty()
        || !param
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_'))
    {
        return None;
    }
    Some(format!(
        "vm-{}-{n}-{param}",
        if is_bus { "bus" } else { "strip" }
    ))
}

fn app_value(kind: &str, command: Option<&str>, cmd: &str, props: &Props) -> Option<String> {
    let custom = (kind == "vol" && cmd == "vol_mute")
        || (kind == "spotify-playback" && command == Some("play"))
        || matches!(
            kind,
            "tool-timer"
                | "tool-stopwatch"
                | "tool-counter"
                | "pet"
                | "vm-toggle-strip"
                | "vm-toggle-bus"
        );
    if custom {
        Some("custom-value".into())
    } else {
        props.app.clone()
    }
}

fn extra_listener(kind: &str, command: Option<&str>, mode: &str, props: &Props) -> String {
    let raw = command.unwrap_or_default();
    let p = |k| parsed(raw, k);
    match (kind, raw) {
        ("spotify-playback", "play") => return "spotify-playing".into(),
        ("spotify-repeat", _) => return "spotify-repeat-on".into(),
        ("spotify-like", _) => return "spotify-liked".into(),
        ("spotify-seek", _) => return "spotify-progress".into(),
        ("media-seek", _) => return "media-progress".into(),
        ("obs-scene", _) => return raw.into(),
        ("obs-source", _) => return format!("{}::{}", p("scene"), p("source")),
        ("obs-filter", _) => return format!("{}::{}::{}", p("scene"), p("source"), p("filter")),
        ("obs-device-audio", _) => {
            let s = p("source");
            return if s.is_empty() { p("device") } else { s };
        }
        ("obs-studio-mode" | "obs-record" | "obs-stream", _) => return kind.into(),
        ("user-volume" | "user-mute", _) => {
            let uid = p("user_id");
            let uid = uid.trim();
            return if uid.is_empty() {
                kind.into()
            } else {
                format!("{kind}_{uid}")
            };
        }
        ("vm-toggle-strip" | "vm-toggle-bus" | "vm-slider-strip" | "vm-slider-bus", _) => {
            return vm_state_key(kind, raw).unwrap_or_default();
        }
        _ => {}
    }
    if props.json_key.is_some() {
        return kind.into();
    }
    if mode == "graph" {
        return if raw.is_empty() { kind } else { raw }.into();
    }
    match kind {
        "slobs-scene" | "twitch-chat-box" => raw.into(),
        "slobs-source" | "slobs-device-audio" => p("source"),
        _ if mode == "slider" => {
            if raw.is_empty() {
                kind.into()
            } else {
                format!("{kind}_{raw}")
            }
        }
        _ if matches!(props.app.as_deref(), Some("custom-value" | "third-party")) => {
            if raw.is_empty() { kind } else { raw }.into()
        }
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::props::{register_extension_input, ExtInput};

    fn brd(id: i64, name: &str, width: i64, height: i64) -> BoardRow {
        BoardRow {
            id,
            name: name.into(),
            width,
            height,
            layout: 6,
            converted: 1,
            ..Default::default()
        }
    }

    fn btn(
        kind: &str,
        cmd: Option<&str>,
        mode: &str,
        (x, y, w, h): (i64, i64, i64, i64),
    ) -> ButtonRow {
        ButtonRow {
            id: 10,
            board_id: 1,
            kind: kind.into(),
            command: cmd.map(Into::into),
            title: Some("T".into()),
            mode: mode.into(),
            x: Some(x),
            y: Some(y),
            w,
            h,
            ..Default::default()
        }
    }

    #[test]
    fn board_fillers_crop_clamp_and_oversized() {
        let (m, b) = (Mapper::new(), brd(1, "My Board", 6, 5));
        let u = |xywh| btn("url", Some("https://x.co"), "button", xywh);

        let p = m.board_payload(&b, &[u((0, 0, 1, 1))], true);
        let sc = p["shortcuts"].as_array().unwrap();
        assert_eq!(sc.iter().filter(|s| s["id"].is_null()).count(), 29);
        assert!(p["staggered"] == true && sc[0]["x"] == 0 && sc[0]["y"] == 0);

        let basic = m.board_payload(
            &b,
            &[u((0, 0, 1, 1)), u((3, 2, 4, 4)), u((5, 4, 1, 1))],
            false,
        );
        let bsc = basic["shortcuts"].as_array().unwrap();
        let crop = bsc.iter().find(|s| s["id"] == 10 && s["x"] == 2).unwrap();
        assert!(crop["w"] == 2 && crop["h"] == 2 && bsc.len() == 9);

        let pro = m.board_payload(&b, &[u((5, 4, 3, 2)), u((9, 0, 1, 1))], true);
        let psc = pro["shortcuts"].as_array().unwrap();
        let g = |s: &Value, k| s[k].as_i64().unwrap();
        let placed: Vec<_> = psc
            .iter()
            .filter(|s| !s["id"].is_null())
            .map(|s| (g(s, "x"), g(s, "y"), g(s, "w"), g(s, "h")))
            .collect();
        assert_eq!(placed, [(5, 0, 1, 1), (3, 3, 3, 2)]);
        assert_eq!(psc.iter().filter(|s| s["id"].is_null()).count(), 23);

        let big = brd(1, "Big", 100, 100);
        let p = m.board_payload(&big, &[], true);
        assert!(
            p["width"] == 32
                && p["height"] == 32
                && p["shortcuts"].as_array().unwrap().len() == 1024
        );
        let bp = m.board_payload(&big, &[], false);
        assert!(bp["width"] == 32 && bp["shortcuts"].as_array().unwrap().len() == 12);

        let bs = [brd(2, "B", 2, 2), brd(1, "A", 2, 2)];
        let out = boards_payload(&bs, &HashMap::new(), &m, true);
        assert!(out.len() == 2 && out[0]["name"] == "B" && out[1]["name"] == "A");
        assert!(boards_payload(&[], &HashMap::new(), &m, false).is_empty());
    }

    #[test]
    fn shortcut_listener_command_app_and_defaults() {
        let m = Mapper::new();
        for row in [
            "twitch-follower-count||graph||twitch-follower-count|custom-value",
            "custom-metric|my-key|graph||my-key|",
            r#"http-request|{"method":"POST","url":"http://ha.local/api"}|button|||"#,
            "tool-timer||button||tool-10|custom-value",
            "tool-stopwatch||button||tool-10|custom-value",
            "tool-counter||button||tool-10|custom-value",
            "tool-clock||button|||",
            "pet||button||pet|custom-value",
            "vol|vol_mute|button|vol_mute|speaker-muted|custom-value",
            "vol|play|button|play||",
            r#"speaker-device|{"speaker":"dev-1"}|button|dev-1|speaker-device|third-party"#,
            "type|hello|button|||",
            r#"user-volume|{"user_id":"411916947773587456"}|slider||user-volume_411916947773587456|"#,
            r#"user-mute|{"user_id":"456"}|button||user-mute_456|"#,
            "user-volume||slider||user-volume|",
            r#"obs-scene|{"scene":"Game"}|button||{"scene":"Game"}|obs"#,
            "obs-studio-mode||button||obs-studio-mode|obs",
            "obs-record||button||obs-record|",
            "obs-stream||button||obs-stream|",
            r#"obs-source|{"scene":"S","source":"C","group":null}|button||S::C|obs"#,
            r#"obs-source|{"source":"Webcam"}|button||::Webcam|obs"#,
            r#"obs-filter|{"filter":"Blur"}|button||::::Blur|obs"#,
            r#"obs-filter|{"source":"Webcam","filter":"Blur"}|button||::Webcam::Blur|obs"#,
            r#"obs-device-audio|{"device":"Mic"}|button||Mic|obs"#,
            r#"obs-audio-slider|{"device":"Mic"}|slider||obs-audio-slider_{"device":"Mic"}|obs"#,
            "obs-transition||button|||",
            "spotify-playback|play|button||spotify-playing|custom-value",
            "spotify-playback|next|button|||",
            "spotify-repeat||button||spotify-repeat-on|custom-value",
            "spotify-like||button||spotify-liked|custom-value",
            "spotify-shuffle||button||spotify-shuffle|custom-value",
            "spotify-volume||slider||spotify-volume|",
            "spotify-seek||slider||spotify-progress|",
            r#"spotify-device|{"device":"Kitchen"}|button|Kitchen|spotify-device|"#,
            "spotify-now-playing||status|||",
            "media-seek||slider||media-progress|",
            "media-control|play-pause|button|play-pause||",
            "media-now-playing||status|||",
        ] {
            let c: Vec<&str> = row.split('|').collect();
            let cmd = (!c[1].is_empty()).then_some(c[1]);
            let s = m.shortcut_payload(&btn(c[0], cmd, c[2], (0, 0, 1, 1)));
            assert!(s["type"] == c[0] && s["mode"] == c[2], "{row}");
            assert!(s["command"] == c[3] && s["extra"] == c[4], "{row}");
            let app = (!c[5].is_empty()).then_some(c[5]);
            assert_eq!(s.get("app").and_then(Value::as_str), app, "{row}");
        }

        let sp = m.shortcut_payload(&btn(
            "spotify-playback",
            Some("play"),
            "button",
            (0, 0, 1, 1),
        ));
        assert!(sp["color"] == "#1DB954" && !sp["unicode"].as_str().unwrap().is_empty());
        for (k, tk) in [
            ("spotify-repeat", "spotify-repeat-on"),
            ("spotify-like", "spotify-liked"),
        ] {
            let s = m.shortcut_payload(&btn(k, None, "button", (0, 0, 1, 1)));
            assert!(s["toggle_key"] == tk && s["color"] == "#1db954");
        }
        let d = m.shortcut_payload(&btn("key", Some("CTRL + K"), "button", (0, 0, 1, 1)));
        assert!(d["color"] == "#EF4836" && d["title_color"] == "#ffffff" && d["action"] == "");
        assert!(d["prefix"] == "fas" && !d["unicode"].as_str().unwrap().is_empty());
    }

    #[test]
    fn tile_meta_matches_shortcut_payload_field_for_field() {
        // An extension-declared kind covers the resolver's external table:
        // custom-value app, toggle_key and a non-default font prefix.
        register_extension_input(ExtInput {
            value: "parity-custom".into(),
            icon: Some("bolt".into()),
            color: Some("#123456".into()),
            font_icon: Some("fab".into()),
            mode: Some("custom-value".into()),
            command: Some("parity".into()),
        });
        let at = (0, 0, 1, 1);
        let mut rows: Vec<_> = [
            btn("url", Some("https://x.co"), "button", at),
            btn("key", Some("CTRL + K"), "button", at),
            btn("vol", Some("vol_mute"), "button", at),
            btn("vol", Some("vol_up"), "button", at),
            btn("spotify-playback", Some("play"), "button", at),
            btn("spotify-playback", Some("next"), "button", at),
            btn("spotify-repeat", None, "button", at),
            btn("spotify-like", None, "button", at),
            btn("tool-timer", Some(r#"{"duration":"05:00"}"#), "button", at),
            btn("tool-stopwatch", None, "button", at),
            btn("tool-counter", None, "button", at),
            btn("pet", None, "button", at),
            btn("tool-clock", None, "button", at),
            btn("board", Some(r#"{"id":3}"#), "button", at),
            btn("obs-scene", Some(r#"{"scene":"Game"}"#), "button", at),
            btn(
                "obs-source",
                Some(r#"{"scene":"S","source":"C"}"#),
                "button",
                at,
            ),
            btn("obs-control", Some("stream"), "button", at),
            btn(
                "speaker-device",
                Some(r#"{"speaker":"dev-1"}"#),
                "button",
                at,
            ),
            btn("user-volume", Some(r#"{"user_id":"456"}"#), "slider", at),
            btn("user-mute", None, "button", at),
            btn("media-seek", None, "slider", at),
            btn("media-control", Some("play-pause"), "button", at),
            btn("twitch-follower-count", None, "graph", at),
            btn("custom-metric", Some("my-key"), "graph", at),
            btn("parity-custom", None, "button", at),
            btn("totally-unknown", Some("raw thing"), "button", at),
            btn("totally-unknown", Some("raw thing"), "slider", at),
        ]
        .to_vec();
        let mut dual = btn("toggle-headphone", None, "button", at);
        (dual.icon, dual.icon2) = (Some("headphones".into()), Some("deaf".into()));
        (dual.color, dual.color2) = (Some("#111111".into()), Some("#ED4245".into()));
        rows.push(dual);
        let mut one = btn("url", Some("https://x.co"), "button", at);
        (one.icon, one.icon2) = (Some("link".into()), Some("no-such-icon".into()));
        rows.push(one);
        let mut blank = btn("url", Some("https://x.co"), "button", at);
        (blank.icon, blank.icon2) = (Some(String::new()), Some(String::new()));
        blank.color = Some(String::new());
        rows.push(blank);
        for r in &mut rows {
            r.img = Some("data:image/png;base64,AAA".into());
            r.img2 = Some("data:image/png;base64,BBB".into());
        }

        let m = Mapper::new();
        for row in &rows {
            let meta = m.tile_meta(row);
            let full = m.shortcut_payload(row);
            let field = |k: &str| full[k].as_str().map(str::to_string);
            assert_eq!(field("command"), Some(meta.command.clone()), "{row:?}");
            assert_eq!(field("extra"), Some(meta.extra.clone()), "{row:?}");
            assert_eq!(field("color"), Some(meta.color.clone()), "{row:?}");
            assert_eq!(field("color2"), Some(meta.color2.clone()), "{row:?}");
            assert_eq!(field("unicode"), Some(meta.unicode.clone()), "{row:?}");
            assert_eq!(field("unicode2"), Some(meta.unicode2.clone()), "{row:?}");
            assert_eq!(field("prefix"), Some(meta.prefix.clone()), "{row:?}");
            assert_eq!(
                full.get("app").and_then(Value::as_str),
                meta.app.as_deref(),
                "{row:?}"
            );
            assert_eq!(
                full.get("toggle_key").and_then(Value::as_str),
                meta.toggle_key.as_deref(),
                "{row:?}"
            );
            assert_eq!(m.app_value(row), meta.app, "{row:?}");
            // The row's own fields still come from the row, untouched.
            assert!(full["img"] == "data:image/png;base64,AAA" && full["id"] == 10);
        }
        let dual = rows.iter().find(|r| r.kind == "toggle-headphone").unwrap();
        let meta = m.tile_meta(dual);
        assert_eq!(
            (
                meta.prefix.as_str(),
                meta.color.as_str(),
                meta.color2.as_str()
            ),
            ("fas", "#111111", "#ED4245")
        );
        assert!(m.tile_meta(&rows[0]).unicode.chars().count() == 1);
        let ext = rows.iter().find(|r| r.kind == "parity-custom").unwrap();
        let meta = m.tile_meta(ext);
        assert_eq!(
            (
                meta.prefix.as_str(),
                meta.toggle_key.as_deref(),
                meta.app.as_deref()
            ),
            ("fab", Some("parity"), Some("custom-value"))
        );
    }
}
