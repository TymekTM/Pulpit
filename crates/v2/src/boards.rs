//! DB rows -> protocol v2 boards, manifests, state channels, and imported assets.

use std::collections::HashMap;

use pulpit_db::{BoardRow, ButtonRow, MAX_BOARD_DIM};
use pulpit_legacy::{Backend, Mapper, TileMeta};
use pulpit_proto::{
    background_from_legacy, Board, Interaction, Placement, StateRef, StateShape, Style, Tile,
    WidgetKind, WidgetManifest,
};
use serde_json::Value;

use crate::assets::AssetStore;
use crate::state::{ext_channel, StateEngine};

pub fn build_boards(
    backend: &dyn Backend,
    assets: &AssetStore,
    engine: &StateEngine,
) -> Vec<Board> {
    // One `Boards` read: the image blobs it carries are the expensive part.
    let boards = backend.get_boards();
    let buttons = backend.all_buttons_by_board();
    let names = boards.iter().map(|b| (b.id, b.name.clone())).collect();
    boards
        .iter()
        .map(|b| {
            let rows = buttons.get(&b.id).map(Vec::as_slice).unwrap_or(&[]);
            build_board(b, rows, &names, assets, engine)
        })
        .collect()
}

pub fn board_names(backend: &dyn Backend) -> HashMap<i64, String> {
    backend.get_board_names()
}

pub fn build_board(
    board: &BoardRow,
    buttons: &[ButtonRow],
    names: &HashMap<i64, String>,
    assets: &AssetStore,
    engine: &StateEngine,
) -> Board {
    let background = (!board.image.is_empty())
        .then(|| assets.import_data_url(&board.image))
        .flatten()
        .map(|hash| pulpit_proto::Background::Asset { hash })
        .or_else(|| background_from_legacy(&board.background));
    Board {
        id: board.id,
        name: board.name.clone(),
        width: board.width.clamp(1, MAX_BOARD_DIM) as u32,
        height: board.height.clamp(1, MAX_BOARD_DIM) as u32,
        order: board.order.max(0) as u32,
        background,
        tiles: buttons
            .iter()
            .map(|r| {
                let mut t = build_tile(r, names, assets, engine);
                clamp_tile_to_board(&mut t, board.width, board.height);
                t
            })
            .collect(),
    }
}

pub fn clamp_tile_to_board(tile: &mut Tile, board_width: i64, board_height: i64) {
    let p = &tile.placement;
    let (x, y, w, h) = pulpit_db::clamp_placement(
        i64::from(p.x),
        i64::from(p.y),
        i64::from(p.w),
        i64::from(p.h),
        board_width,
        board_height,
    );
    tile.placement = Placement {
        x: x as u32,
        y: y as u32,
        w: w as u32,
        h: h as u32,
    };
}

fn parse_options(row: &ButtonRow) -> Value {
    row.options
        .as_deref()
        .and_then(|o| serde_json::from_str(o).ok())
        .unwrap_or(Value::Null)
}

fn import_opt_img(img: Option<&str>, assets: &AssetStore) -> Option<String> {
    img.filter(|s| !s.is_empty())
        .and_then(|s| assets.import_data_url(s))
}

pub fn build_tile(
    row: &ButtonRow,
    names: &HashMap<i64, String>,
    assets: &AssetStore,
    engine: &StateEngine,
) -> Tile {
    let meta = Mapper::new().tile_meta(row);
    let mut params = parse_options(row);
    let (kind, interactions) = widget_kind_for(row, meta.app.as_deref(), &params);
    let state = state_ref(row, &meta, engine);
    let text_state = text_state_ref(row, engine);
    apply_implicit_params(row, &mut params);
    Tile {
        id: row.id,
        placement: Placement {
            x: row.x.unwrap_or(0).max(0) as u32,
            y: row.y.unwrap_or(0).max(0) as u32,
            w: row.w.max(1) as u32,
            h: row.h.max(1) as u32,
        },
        manifest: WidgetManifest {
            kind,
            params,
            state,
            text_state,
            interactions,
            style: Some(style(row, &meta, names)),
            web_package: None,
            asset_hash: import_opt_img(row.img.as_deref(), assets),
            asset_hash2: import_opt_img(row.img2.as_deref(), assets),
        },
    }
}

pub fn allowed_interactions(row: &ButtonRow) -> Vec<Interaction> {
    let app = Mapper::new().app_value(row);
    widget_kind_for(row, app.as_deref(), &parse_options(row)).1
}

pub fn hold_repeat_config(params: &Value) -> Option<(u64, u64)> {
    let repeat = params.get("hold")?.get("repeat")?;
    let (d, i) = (
        repeat.get("delay_ms")?.as_u64()?,
        repeat.get("interval_ms")?.as_u64()?,
    );
    (d > 0 && i > 0).then_some((d.clamp(50, 60_000), i.clamp(50, 60_000)))
}

pub fn slider_reset_value(kind: &str, command: Option<&str>, params: &Value) -> Option<f64> {
    params
        .get("slider_default")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && (0.0..=1.0).contains(v))
        .or(match kind {
            "vm-slider-strip" | "vm-slider-bus" => {
                let is_zero = command
                    .and_then(|c| serde_json::from_str::<Value>(c).ok())
                    .and_then(|v| v.get("param")?.as_str().map(str::to_string))
                    .is_some_and(|p| {
                        p.eq_ignore_ascii_case("Comp") || p.eq_ignore_ascii_case("Gate")
                    });
                Some(if is_zero { 0.0 } else { 60.0 / 72.0 })
            }
            "spotify-volume" | "user-volume" => Some(0.5),
            _ => None,
        })
}

fn ensure_obj(params: &mut Value) -> &mut serde_json::Map<String, Value> {
    if !params.is_object() {
        *params = Value::Object(serde_json::Map::new());
    }
    params.as_object_mut().expect("object")
}

fn apply_implicit_params(row: &ButtonRow, params: &mut Value) {
    if pulpit_tools::is_tool_action(&row.kind) {
        let obj = ensure_obj(params);
        obj.insert("widget".into(), Value::String(row.kind.clone()));
        if let Some(Value::Object(cmd_obj)) = row
            .command
            .as_deref()
            .and_then(|c| serde_json::from_str::<Value>(c).ok())
        {
            for (k, v) in cmd_obj {
                obj.entry(k).or_insert(v);
            }
        }
    }
    if pulpit_tools::is_pet_action(&row.kind) {
        ensure_obj(params).insert("widget".into(), Value::String(row.kind.clone()));
    }
    if row.kind == "clock-display-time" {
        let obj = ensure_obj(params);
        obj.insert("widget".into(), Value::String("clock".into()));
        let fmt = if row.command.as_deref() == Some("clock-12h") {
            "12h"
        } else {
            "24h"
        };
        obj.insert("clock_format".into(), Value::String(fmt.into()));
    }
    if let Some(windows) = windows_filter(row.options.as_deref()) {
        ensure_obj(params).entry("windows").or_insert(Value::Array(
            windows.into_iter().map(Value::String).collect(),
        ));
    }
}

pub fn windows_filter(options: Option<&str>) -> Option<Vec<String>> {
    let token = options?.split(';').find(|p| p.starts_with("windows:"))?;
    Some(
        token["windows:".len()..]
            .split(',')
            .map(str::trim)
            .filter(|w| !w.is_empty())
            .map(str::to_string)
            .collect(),
    )
}

fn widget_kind_for(
    row: &ButtonRow,
    app: Option<&str>,
    params: &Value,
) -> (WidgetKind, Vec<Interaction>) {
    let (kind, mut interactions) = match row.mode.as_str() {
        "slider" | "knob" => {
            let base = if row.mode == "slider" {
                WidgetKind::Slider
            } else {
                WidgetKind::Knob
            };
            let mut ix = vec![Interaction::Slide];
            if slider_reset_value(&row.kind, row.command.as_deref(), params).is_some() {
                ix.push(Interaction::DoubleTap);
            }
            (base, ix)
        }
        "graph" => (WidgetKind::Graph, vec![]),
        "list" | "status" => (WidgetKind::List, vec![]),
        _ if row.kind == "tool-clock" => (WidgetKind::Button, vec![]),
        _ if matches!(row.kind.as_str(), "tool-timer" | "tool-stopwatch") => (
            WidgetKind::Button,
            vec![
                Interaction::Tap,
                Interaction::LongPress,
                Interaction::DoubleTap,
            ],
        ),
        _ if matches!(row.kind.as_str(), "tool-counter" | "pet") => (
            WidgetKind::Button,
            vec![
                Interaction::Tap,
                Interaction::DoubleTap,
                Interaction::LongPress,
            ],
        ),
        _ if app == Some("custom-value") => (WidgetKind::Toggle, vec![Interaction::Tap]),
        _ => {
            let mut ix = vec![Interaction::Tap];
            if matches!(row.kind.as_str(), "key" | "advance-key")
                || hold_repeat_config(params).is_some()
            {
                ix.extend([Interaction::PressStart, Interaction::PressEnd]);
            }
            (WidgetKind::Button, ix)
        }
    };
    if row.kind == "media-now-playing" && !interactions.contains(&Interaction::Tap) {
        interactions.insert(0, Interaction::Tap);
    }
    if !matches!(row.mode.as_str(), "slider" | "knob") {
        for g in declared_gestures(params) {
            if !interactions.contains(&g) {
                interactions.push(g);
            }
        }
    }
    (kind, interactions)
}

pub fn declared_gestures(params: &Value) -> Vec<Interaction> {
    const KNOWN: &[(&str, Interaction)] = &[
        ("long-press", Interaction::LongPress),
        ("double-tap", Interaction::DoubleTap),
        ("swipe-left", Interaction::SwipeLeft),
        ("swipe-right", Interaction::SwipeRight),
    ];
    let Some(list) = params.get("gestures").and_then(Value::as_array) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(Value::as_str)
        .filter_map(|n| KNOWN.iter().find(|(k, _)| *k == n).map(|(_, i)| *i))
        .collect()
}

pub fn gesture_action_override(params: &Value, gesture: &str) -> Option<(String, Option<String>)> {
    let action = params.get("gesture_actions")?.get(gesture)?;
    let kind = action.get("type")?.as_str()?;
    let command = match action.get("command") {
        Some(Value::String(s)) => Some(s.clone()),
        Some(other) if !other.is_null() => Some(other.to_string()),
        _ => None,
    };
    Some((kind.to_string(), command))
}

fn state_ref(row: &ButtonRow, meta: &TileMeta, engine: &StateEngine) -> Option<StateRef> {
    let mut key = meta.extra.clone();
    if key.is_empty() && row.mode == "status" {
        key = row.kind.clone();
    }
    if key == "spotify-volume" && row.mode == "slider" {
        key = "spotify-volume-level".into();
    }
    if key.is_empty()
        && matches!(
            row.kind.as_str(),
            "tool-timer" | "tool-stopwatch" | "tool-counter"
        )
    {
        key = format!("tool-{}", row.id);
    }
    if key.is_empty() && pulpit_tools::is_pet_action(&row.kind) {
        key = "pet".into();
    }
    if key.is_empty() {
        return None;
    }
    let shape = if row.mode == "graph" {
        StateShape::Series
    } else {
        StateShape::Scalar
    };
    let channel = ext_channel(&key);
    engine.register(&channel, shape, None);
    Some(StateRef { channel, shape })
}

fn text_state_ref(row: &ButtonRow, engine: &StateEngine) -> Option<StateRef> {
    if !matches!(row.kind.as_str(), "user-volume" | "user-mute") {
        return None;
    }
    let uid = row
        .command
        .as_deref()
        .and_then(|c| serde_json::from_str::<Value>(c).ok())
        .and_then(|v| v.get("user_id")?.as_str().map(|s| s.trim().to_string()))
        .unwrap_or_default();
    if uid.is_empty() {
        return None;
    }
    let channel = ext_channel(&format!("user-volume-label_{uid}"));
    engine.register(&channel, StateShape::Scalar, None);
    Some(StateRef {
        channel,
        shape: StateShape::Scalar,
    })
}

fn non_empty(v: Option<&str>) -> Option<String> {
    v.filter(|s| !s.is_empty()).map(str::to_string)
}

fn non_zero_u8(v: i64) -> Option<u8> {
    u8::try_from(v).ok().filter(|&n| n != 0)
}

fn style(row: &ButtonRow, meta: &TileMeta, names: &HashMap<i64, String>) -> Style {
    let lstr = |s: &str| non_empty(Some(s));
    Style {
        color: lstr(&meta.color),
        color2: lstr(&meta.color2),
        icon: lstr(&meta.unicode),
        icon2: lstr(&meta.unicode2),
        icon_family: lstr(&meta.prefix),
        title: tile_title(row, names),
        shape: (row.shape != 0).then(|| row.shape.to_string()),
        border_color: non_empty(row.border_color.as_deref()),
        border_color2: non_empty(row.border_color2.as_deref()),
        icon_color: non_empty(row.icon_color.as_deref()),
        icon_color2: non_empty(row.icon_color2.as_deref()),
        title_color: non_empty(row.title_color.as_deref()),
        title_color2: non_empty(row.title_color2.as_deref()),
        title_position: non_zero_u8(row.title_position),
        title_position2: non_zero_u8(row.title_position2),
        title_box_color: non_empty(row.title_box_color.as_deref()),
        title_box_color2: non_empty(row.title_box_color2.as_deref()),
        shape2: (row.shape2 != 0).then(|| row.shape2.to_string()),
    }
}

/// Whether `tile_title` consults the board-name map: a board-switch tile
/// with no title of its own. Callers skip the `Boards` read for every other tile.
pub fn needs_board_names(row: &ButtonRow) -> bool {
    row.kind == "board" && non_empty(row.title.as_deref()).is_none()
}

fn tile_title(row: &ButtonRow, names: &HashMap<i64, String>) -> Option<String> {
    if let Some(title) = non_empty(row.title.as_deref()) {
        return Some(title);
    }
    if !needs_board_names(row) {
        return None;
    }
    row.command
        .as_deref()
        .and_then(|c| serde_json::from_str::<Value>(c).ok())
        .and_then(|cmd| cmd.get("id")?.as_i64())
        .and_then(|id| names.get(&id))
        .filter(|n| !n.is_empty())
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use serde_json::json;

    fn row(kind: &str, mode: &str, command: Option<&str>) -> ButtonRow {
        ButtonRow {
            id: 10,
            board_id: 1,
            kind: kind.into(),
            command: command.map(str::to_string),
            title: Some("T".into()),
            mode: mode.into(),
            x: Some(2),
            y: Some(1),
            w: 2,
            h: 1,
            ..Default::default()
        }
    }
    fn board_row(width: i64, height: i64) -> BoardRow {
        BoardRow {
            id: 1,
            name: "Big".into(),
            background: "#2c3e50".into(),
            layout: 6,
            kind: "buttons".into(),
            width,
            height,
            converted: 1,
            ..Default::default()
        }
    }
    fn store() -> (AssetStore, StateEngine, tempfile::TempDir) {
        let d = tempfile::tempdir().unwrap();
        (
            AssetStore::open(d.path().into()).unwrap(),
            StateEngine::new(120),
            d,
        )
    }

    #[test]
    fn interactions_gestures_resets_and_overrides() {
        use Interaction::*;
        let (assets, engine, _d) = store();
        let bt = |r: &ButtonRow| build_tile(r, &HashMap::new(), &assets, &engine);
        for (k, m, c) in [
            ("vol", "button", Some("vol_mute")),
            ("vol", "button", Some("vol_up")),
            ("url", "button", Some("https://e")),
            ("volume", "slider", None),
            ("ai-tokens-hour", "graph", None),
        ] {
            let r = row(k, m, c);
            let leg = Mapper::new().shortcut_payload(&r);
            let app = leg.get("app").and_then(Value::as_str);
            assert_eq!(
                allowed_interactions(&r),
                widget_kind_for(&r, app, &parse_options(&r)).1
            );
        }

        let mut r = row("vol", "button", Some("vol_mute"));
        r.options = Some(r#"{"gestures":["long-press","swipe-left","not-a-gesture"]}"#.into());
        let set = allowed_interactions(&r);
        assert_eq!(set, vec![Tap, LongPress, SwipeLeft]);
        assert_eq!(bt(&r).manifest.interactions, set);

        let mut sl = row("volume", "slider", None);
        sl.options = Some(r#"{"gestures":["long-press"]}"#.into());
        assert_eq!(allowed_interactions(&sl), vec![Slide]);

        assert_eq!(
            slider_reset_value("speaker-volume", None, &json!({"slider_default": 0.4})),
            Some(0.4)
        );
        for junk in [
            json!({"slider_default": 1.5}),
            json!({"slider_default": -0.1}),
            json!({"slider_default": "x"}),
            json!({}),
        ] {
            assert_eq!(slider_reset_value("spotify-volume", None, &junk), Some(0.5));
        }
        assert!(
            (slider_reset_value("vm-slider-strip", None, &Value::Null).unwrap() - 60.0 / 72.0)
                .abs()
                < 1e-9
        );
        assert_eq!(
            slider_reset_value(
                "vm-slider-strip",
                Some(r#"{"number":0,"param":"Gain"}"#),
                &Value::Null
            ),
            Some(60.0 / 72.0)
        );
        assert_eq!(
            slider_reset_value(
                "vm-slider-strip",
                Some(r#"{"number":0,"param":"Comp"}"#),
                &Value::Null
            ),
            Some(0.0)
        );
        assert_eq!(
            slider_reset_value(
                "vm-slider-strip",
                Some(r#"{"number":0,"param":"Gate"}"#),
                &Value::Null
            ),
            Some(0.0)
        );
        assert_eq!(
            slider_reset_value(
                "vm-slider-strip",
                Some(r#"{"number":0,"param":"Comp"}"#),
                &json!({"slider_default": 0.3})
            ),
            Some(0.3)
        );
        assert_eq!(
            slider_reset_value("vm-slider-bus", None, &Value::Null),
            Some(60.0 / 72.0)
        );
        assert_eq!(
            slider_reset_value("user-volume", None, &Value::Null),
            Some(0.5)
        );
        assert_eq!(
            slider_reset_value("speaker-volume", None, &Value::Null),
            None
        );
        assert_eq!(slider_reset_value("media-seek", None, &Value::Null), None);

        assert_eq!(
            allowed_interactions(&row("vm-slider-strip", "slider", None)),
            vec![Slide, DoubleTap]
        );
        assert_eq!(
            allowed_interactions(&row("speaker-volume", "slider", None)),
            vec![Slide]
        );
        let mut s_opt = row("speaker-volume", "slider", None);
        s_opt.options = Some(r#"{"slider_default": 0.4}"#.into());
        let st = bt(&s_opt);
        assert_eq!(st.manifest.interactions, vec![Slide, DoubleTap]);
        assert_eq!(st.manifest.params["slider_default"], json!(0.4));
        let mut k = row("vm-knob", "knob", None);
        k.options = Some(r#"{"slider_default": 1}"#.into());
        assert_eq!(allowed_interactions(&k), vec![Slide, DoubleTap]);

        let p = json!({"gesture_actions":{"long-press":{"type":"media","command":"play"},"double-tap":{"type":"key","command":""},"swipe-left":{"type":"vol"}}});
        assert_eq!(
            gesture_action_override(&p, "long-press"),
            Some(("media".into(), Some("play".into())))
        );
        assert_eq!(
            gesture_action_override(&p, "double-tap"),
            Some(("key".into(), Some("".into())))
        );
        assert_eq!(
            gesture_action_override(&p, "swipe-left"),
            Some(("vol".into(), None))
        );
        assert_eq!(gesture_action_override(&p, "swipe-right"), None);
        for bad in [
            Value::Null,
            Value::String("--f".into()),
            json!({"windows":"5h"}),
            json!({"gesture_actions":{}}),
            json!({"gesture_actions":{"long-press":{"command":"x"}}}),
        ] {
            assert_eq!(gesture_action_override(&bad, "long-press"), None);
        }
        let num = json!({"gesture_actions":{"double-tap":{"type":"vol","command":5}}});
        assert_eq!(
            gesture_action_override(&num, "double-tap"),
            Some(("vol".into(), Some("5".into())))
        );
    }

    #[test]
    fn tile_kinds_channels_styles_and_assets() {
        use Interaction::*;
        let (assets, engine, _d) = store();
        let bt = |r: &ButtonRow| build_tile(r, &HashMap::new(), &assets, &engine);
        let uid = r#"{"user_id":"411916947773587456"}"#;
        let dv = bt(&row("user-volume", "slider", Some(uid)));
        assert_eq!(
            dv.manifest.state.unwrap().channel,
            "ext.user-volume_411916947773587456"
        );
        assert_eq!(
            dv.manifest.text_state.unwrap().channel,
            "ext.user-volume-label_411916947773587456"
        );
        assert_eq!(dv.manifest.interactions, vec![Slide, DoubleTap]);
        assert_eq!(
            text_state_ref(&row("user-mute", "button", Some(uid)), &engine)
                .unwrap()
                .channel,
            "ext.user-volume-label_411916947773587456"
        );
        assert!(text_state_ref(&row("user-volume", "slider", None), &engine).is_none());
        assert!(text_state_ref(&row("user-volume", "slider", Some("bad")), &engine).is_none());

        let timer = bt(&row(
            "tool-timer",
            "button",
            Some(r#"{"duration":"05:00","finish_action":"play"}"#),
        ));
        assert_eq!(timer.manifest.kind, WidgetKind::Button);
        assert_eq!(timer.manifest.params["widget"], "tool-timer");
        assert_eq!(timer.manifest.params["duration"], "05:00");
        assert_eq!(timer.manifest.state.unwrap().channel, "ext.tool-10");
        assert_eq!(timer.manifest.interactions, vec![Tap, LongPress, DoubleTap]);
        assert_eq!(
            allowed_interactions(&row("tool-counter", "button", None)),
            vec![Tap, DoubleTap, LongPress]
        );
        let clk = bt(&row("tool-clock", "button", None));
        assert_eq!(clk.manifest.params["widget"], "tool-clock");
        assert!(clk.manifest.interactions.is_empty());

        let pet = bt(&row("pet", "button", None));
        assert_eq!(pet.manifest.params["widget"], "pet");
        assert_eq!(pet.manifest.state.unwrap().channel, "ext.pet");
        assert_eq!(pet.manifest.interactions, vec![Tap, DoubleTap, LongPress]);

        let vm = bt(&row("vol", "button", Some("vol_mute")));
        assert_eq!(
            vm.placement,
            Placement {
                x: 2,
                y: 1,
                w: 2,
                h: 1
            }
        );
        assert_eq!(vm.manifest.kind, WidgetKind::Toggle);
        assert_eq!(vm.manifest.style.unwrap().color.as_deref(), Some("#F5AB35"));
        assert_eq!(vm.manifest.state.unwrap().channel, "ext.speaker-muted");

        pulpit_legacy::props::register_extension_input(pulpit_legacy::props::ExtInput {
            value: "run-command".into(),
            icon: Some("terminal".into()),
            color: Some("#34495e".into()),
            font_icon: None,
            mode: None,
            command: None,
        });
        let rc = row(
            "run-command",
            "button",
            Some(r#"{"commandAction":"calc.exe"}"#),
        );
        let leg = Mapper::new().shortcut_payload(&rc);
        assert_eq!(
            (&leg["color"], &leg["prefix"]),
            (&json!("#34495e"), &json!("fas"))
        );
        let icon = bt(&rc).manifest.style.unwrap().icon.unwrap();
        assert_eq!(
            icon.chars().map(|c| c as u32).collect::<Vec<_>>(),
            vec![0xf120]
        );

        for (v, i, c, m) in pulpit_season::input_declarations() {
            pulpit_legacy::props::register_extension_input(pulpit_legacy::props::ExtInput {
                value: v.into(),
                icon: Some(i.into()),
                color: Some(c.into()),
                font_icon: Some("fas".into()),
                mode: m.map(Into::into),
                command: None,
            });
        }
        let sc = bt(&row("season-countdown", "button", None));
        assert_eq!(sc.manifest.kind, WidgetKind::Toggle);
        assert_eq!(sc.manifest.state.unwrap().channel, "ext.season-countdown");

        let hr = bt(&row(
            "http-request",
            "button",
            Some(r#"{"method":"POST","url":"http://ha"}"#),
        ));
        assert_eq!(hr.manifest.kind, WidgetKind::Button);
        assert_eq!(hr.manifest.interactions, vec![Tap]);
        assert!(hr.manifest.state.is_none());

        let gr = bt(&row("si-cpu", "graph", Some("cpu-key")));
        assert_eq!(gr.manifest.kind, WidgetKind::Graph);
        assert_eq!(gr.manifest.state.unwrap().shape, StateShape::Series);
        assert_eq!(engine.catalog()["ext.cpu-key"].cap, Some(120));

        assert_eq!(
            bt(&row("key", "button", Some("A"))).manifest.interactions,
            vec![Tap, PressStart, PressEnd]
        );
        let mut hold = row("vol", "button", Some("vol_down"));
        hold.options = Some(r#"{"hold":{"repeat":{"delay_ms":400,"interval_ms":120}}}"#.into());
        assert!(bt(&hold).manifest.interactions.contains(&PressStart));

        let mut c12 = row("clock-display-time", "button", Some("clock-12h"));
        c12.title = None;
        let tc12 = bt(&c12);
        assert_eq!(tc12.manifest.params["widget"], "clock");
        assert_eq!(tc12.manifest.params["clock_format"], "12h");

        let mut pl = row("ai-plan-limits", "status", Some(""));
        pl.options = Some("windows: 5h, week".into());
        let tpl = bt(&pl);
        assert_eq!(tpl.manifest.params["windows"], json!(["5h", "week"]));
        assert_eq!(tpl.manifest.state.unwrap().channel, "ext.ai-plan-limits");
        assert_eq!(windows_filter(Some("other:x;windows:")), Some(vec![]));
        assert_eq!(windows_filter(Some("windows:5h")), Some(vec!["5h".into()]));
        assert_eq!(windows_filter(Some("xwindows:5h")), None);

        let mut dual = row("toggle-headphone", "button", None);
        dual.icon = Some("headphones".into());
        dual.icon2 = Some("deaf".into());
        dual.color2 = Some("#ED4245".into());
        let sdual = bt(&dual).manifest.style.unwrap();
        assert_eq!(sdual.icon_family.as_deref(), Some("fas"));
        assert!(sdual.icon2.is_some());
        assert_eq!(sdual.color2.as_deref(), Some("#ED4245"));

        let mut img = row("url", "button", Some("https://x.co"));
        let b64 = base64::engine::general_purpose::STANDARD.encode(b"img-bytes");
        img.img = Some(format!("data:image/png;base64,{b64}"));
        let h = bt(&img).manifest.asset_hash.unwrap();
        assert_eq!(assets.get(&h).unwrap(), b"img-bytes");

        let np = bt(&row("media-now-playing", "status", None));
        assert_eq!(np.manifest.kind, WidgetKind::List);
        assert_eq!(np.manifest.interactions, vec![Tap]);
        assert_eq!(np.manifest.state.unwrap().channel, "ext.media-now-playing");
        let ms = bt(&row("media-seek", "slider", None));
        assert_eq!(ms.manifest.kind, WidgetKind::Slider);
        assert_eq!(ms.manifest.state.unwrap().channel, "ext.media-progress");
        let mc = bt(&row("media-control", "button", Some("play-pause")));
        assert!(mc.manifest.kind == WidgetKind::Button && mc.manifest.state.is_none());
    }

    #[test]
    fn board_clamping_and_untitled_switch_labels() {
        let (assets, engine, _d) = store();
        let empty = HashMap::new();
        let big = build_board(
            &board_row(1_000_000, 1_000_000),
            &[],
            &empty,
            &assets,
            &engine,
        );
        assert_eq!((big.width, big.height), (32, 32));
        let deg = build_board(&board_row(-5, 0), &[], &empty, &assets, &engine);
        assert_eq!((deg.width, deg.height), (1, 1));

        let hangs = ButtonRow {
            x: Some(5),
            y: Some(3),
            ..row("url", "button", Some("https://e"))
        };
        let huge = ButtonRow {
            id: 11,
            x: Some(2),
            y: Some(2),
            w: 20,
            h: 2,
            ..row("url", "button", Some("https://e"))
        };
        let b = build_board(&board_row(4, 3), &[hangs, huge], &empty, &assets, &engine);
        assert_eq!(
            b.tiles[0].placement,
            Placement {
                x: 2,
                y: 2,
                w: 2,
                h: 1
            }
        );
        assert_eq!(
            b.tiles[1].placement,
            Placement {
                x: 0,
                y: 1,
                w: 4,
                h: 2
            }
        );

        struct NamesBackend(Vec<BoardRow>, Vec<ButtonRow>);
        impl Backend for NamesBackend {
            fn get_boards(&self) -> Vec<BoardRow> {
                self.0.clone()
            }
            fn get_board(&self, id: i64) -> Option<BoardRow> {
                self.0.iter().find(|b| b.id == id).cloned()
            }
            fn get_buttons_by_board(&self, id: i64) -> Vec<ButtonRow> {
                self.1
                    .iter()
                    .filter(|b| b.board_id == id)
                    .cloned()
                    .collect()
            }
            fn get_button(&self, _: i64) -> Option<ButtonRow> {
                None
            }
            fn exec(&self, _: ButtonRow, _: bool, _: &mut dyn pulpit_actions::EventSink) {}
            fn slider(&self, _: ButtonRow, _: f64) {}
        }
        let sw = ButtonRow {
            title: None,
            board_id: 7,
            ..row("board", "button", Some(r#"{"id": 2}"#))
        };
        let home = BoardRow {
            id: 7,
            name: "Home".into(),
            ..board_row(4, 3)
        };
        let media = BoardRow {
            id: 2,
            name: "Media".into(),
            ..board_row(2, 2)
        };
        let boards = build_boards(&NamesBackend(vec![home, media], vec![sw]), &assets, &engine);
        assert_eq!(
            boards[0].tiles[0]
                .manifest
                .style
                .as_ref()
                .unwrap()
                .title
                .as_deref(),
            Some("Media")
        );
    }
}
