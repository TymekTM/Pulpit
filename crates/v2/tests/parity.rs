//! Wire parity: the same `ButtonRow` through legacy (`crates/legacy`) and v2 (`crates/v2`).

use pulpit_db::ButtonRow;
use pulpit_legacy::Mapper;
use pulpit_proto::{Interaction, StateShape, Style, Tile, WidgetKind};
use pulpit_v2::boards::{build_tile, hold_repeat_config};
use pulpit_v2::{AssetBody, AssetStore, StateEngine};
use std::collections::HashMap;

fn row(kind: &str, mode: &str, command: Option<&str>) -> ButtonRow {
    ButtonRow {
        id: 10,
        board_id: 1,
        kind: kind.into(),
        command: command.map(str::to_string),
        title: Some("T".into()),
        mode: mode.into(),
        x: Some(0),
        y: Some(0),
        w: 1,
        h: 1,
        ..Default::default()
    }
}

fn store() -> (AssetStore, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    (AssetStore::open(dir.path().to_path_buf()).unwrap(), dir)
}

fn both_with(row: &ButtonRow, names: &HashMap<i64, String>) -> (serde_json::Value, Tile) {
    let (assets, _dir) = store();
    let legacy = Mapper::new().shortcut_payload(row);
    let tile = build_tile(row, names, &assets, &StateEngine::new(120));
    (legacy, tile)
}

fn both(row: &ButtonRow) -> (serde_json::Value, Tile) {
    both_with(row, &HashMap::new())
}

fn style_of(tile: &Tile) -> &Style {
    tile.manifest.style.as_ref().expect("v2 style")
}

fn styled_row() -> ButtonRow {
    use base64::Engine;
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    ButtonRow {
        id: 17,
        board_id: 3,
        title: Some("Deafen".into()),
        title_position: 2,
        title_color: Some("#ffcc00".into()),
        title_box_color: Some("#1c1c1c".into()),
        color: Some("#5865f2".into()),
        icon_color: Some("#ffe0e0".into()),
        icon_color2: Some("#1db954".into()),
        border_color: Some("#101010".into()),
        shape: 1,
        icon: Some("headphones".into()),
        img: Some(format!("data:image/png;base64,{}", b64(b"face"))),
        img2: Some(format!("data:image/png;base64,{}", b64(b"face-active"))),
        icon2: Some("deaf".into()),
        color2: Some("#ED4245".into()),
        shape2: 1,
        border_color2: Some("#f0f0f0".into()),
        title_position2: 1,
        title_box_color2: Some("#2c2c2c".into()),
        title_color2: Some("#00ffcc".into()),
        ..row("toggle-headphone", "button", None)
    }
}

#[test]
fn colors_icons_title_press_modes_and_dual_states_agree() {
    use Interaction::*;
    let mut r = row("url", "button", Some("https://x.co"));
    r.color = Some("#123456".into());
    r.color2 = Some("#654321".into());
    r.icon = Some("play".into());
    r.icon2 = Some("pause".into());
    r.title = Some(" Both wires ".into());
    let (leg, tile) = both(&r);
    let s = style_of(&tile);
    assert_eq!(s.color.as_deref(), leg["color"].as_str());
    assert_eq!(s.color2.as_deref(), leg["color2"].as_str());
    assert_eq!(s.icon.as_deref(), leg["unicode"].as_str());
    assert_eq!(s.icon2.as_deref(), leg["unicode2"].as_str());
    assert_eq!(s.icon_family.as_deref(), leg["prefix"].as_str());
    assert_eq!(s.title.as_deref(), leg["title"].as_str());

    let (leg, tile) = both(&row("clock-display-time", "button", None));
    assert_eq!(style_of(&tile).color.as_deref(), leg["color"].as_str());
    assert_eq!(leg["color2"].as_str(), Some(""));
    assert!(style_of(&tile).color2.is_none());

    // color2 falls back to type default like legacy
    let mut r = row("vol", "button", Some("vol_up"));
    r.color = Some("#123456".into());
    let (leg, tile) = both(&r);
    let s = style_of(&tile);
    assert_eq!(leg["color2"].as_str(), Some("#F5AB35"));
    assert_eq!(s.color2.as_deref(), leg["color2"].as_str());
    assert_ne!(s.color2.as_deref(), Some("#123456"));

    // press modes & hold config
    let hold = r#"{"hold":{"repeat":{"delay_ms":400,"interval_ms":120}}}"#;
    let press = vec![Tap, PressStart, PressEnd];
    let mut hold_vol = row("vol", "button", Some("vol_down"));
    hold_vol.options = Some(hold.into());
    for (r, want) in [
        (row("url", "button", Some("https://x.co")), vec![Tap]),
        (row("key", "button", Some("A")), press.clone()),
        (row("advance-key", "button", Some("SHIFT")), press.clone()),
        (hold_vol, press),
        (row("volume", "slider", None), vec![Slide]),
        (row("volume", "knob", None), vec![Slide]),
        (row("si-cpu", "graph", None), vec![]),
    ] {
        assert_eq!(both(&r).1.manifest.interactions, want);
    }

    // dual state semantics
    let (leg, tile) = both(&row("vol", "button", Some("vol_mute")));
    assert_eq!(leg["app"], "custom-value");
    assert_eq!(leg["extra"], "speaker-muted");
    assert_eq!(tile.manifest.kind, WidgetKind::Toggle);
    assert_eq!(tile.manifest.state.unwrap().channel, "ext.speaker-muted");
    assert_eq!(tile.manifest.interactions, vec![Tap]);

    let (leg, tile) = both(&row("url", "button", Some("https://x.co")));
    assert!(leg.get("app").is_none());
    assert!(tile.manifest.kind == WidgetKind::Button && tile.manifest.state.is_none());

    let (leg, tile) = both(&row("si-cpu", "graph", None));
    let st = tile.manifest.state.unwrap();
    assert!(leg["mode"] == "graph" && tile.manifest.kind == WidgetKind::Graph);
    assert_eq!(
        st.channel,
        format!("ext.{}", leg["extra"].as_str().unwrap())
    );
    assert_eq!(st.shape, StateShape::Series);

    for (opts, want) in [
        (hold, Some((400, 120))),
        (
            r#"{"hold":{"repeat":{"delay_ms":0,"interval_ms":0}}}"#,
            None,
        ),
    ] {
        let mut r = row("vol", "button", Some("vol_down"));
        r.options = Some(opts.into());
        let (leg, tile) = both(&r);
        let lo: serde_json::Value = serde_json::from_str(leg["options"].as_str().unwrap()).unwrap();
        assert_eq!(hold_repeat_config(&lo), want);
        assert_eq!(hold_repeat_config(&tile.manifest.params), want);
    }
}

#[test]
fn shared_style_fields_zero_defaults_and_state2_images_agree() {
    let sr = styled_row();
    let (leg, tile) = both(&sr);
    let s = style_of(&tile);
    let gs = |k: &str| {
        leg.get(k)
            .and_then(|v| v.as_str())
            .filter(|v| !v.is_empty())
    };
    let gi = |k: &str| leg.get(k).and_then(|v| v.as_i64());

    for (k, v) in [
        ("color", s.color.as_deref()),
        ("color2", s.color2.as_deref()),
        ("border_color", s.border_color.as_deref()),
        ("border_color2", s.border_color2.as_deref()),
        ("icon_color", s.icon_color.as_deref()),
        ("icon_color2", s.icon_color2.as_deref()),
        ("title_color", s.title_color.as_deref()),
        ("title_color2", s.title_color2.as_deref()),
        ("title_box_color", s.title_box_color.as_deref()),
        ("title_box_color2", s.title_box_color2.as_deref()),
        ("unicode", s.icon.as_deref()),
        ("unicode2", s.icon2.as_deref()),
        ("prefix", s.icon_family.as_deref()),
        ("title", s.title.as_deref()),
    ] {
        assert_eq!(gs(k), v, "{k}");
    }
    assert_eq!(gi("title_position").map(|v| v as u8), s.title_position);
    assert_eq!(gi("title_position2").map(|v| v as u8), s.title_position2);
    assert_eq!(gi("shape2").map(|v| v.to_string()), s.shape2);
    assert_eq!(tile.manifest.kind, WidgetKind::Button);

    let mut r = row("url", "button", Some("https://x.co"));
    r.title_box_color = Some(String::new());
    let (leg, tile) = both(&r);
    let s = style_of(&tile);
    assert!(leg["title_position"] == 0 && leg["title_position2"] == 0 && leg["shape2"] == 0);
    assert!(s.title_position.is_none() && s.title_position2.is_none());
    assert!(s.title_box_color.is_none() && s.shape2.is_none());

    assert!(!Mapper::new().shortcut_payload(&sr)["img2"]
        .as_str()
        .unwrap_or("")
        .is_empty());
    let (assets, _dir) = store();
    let tile = build_tile(&sr, &HashMap::new(), &assets, &StateEngine::new(120));
    let h1 = tile.manifest.asset_hash.as_ref().unwrap();
    let h2 = tile.manifest.asset_hash2.as_ref().unwrap();
    assert_eq!(
        assets.read_for_serving(h1, None).unwrap(),
        AssetBody::Full(b"face".to_vec())
    );
    assert_eq!(
        assets.read_for_serving(h2, None).unwrap(),
        AssetBody::Full(b"face-active".to_vec())
    );
}

#[test]
fn spotify_and_untitled_board_tiles_agree() {
    use Interaction::*;
    let (leg, tile) = both(&row("spotify-playback", "button", Some("play")));
    assert!(leg["app"] == "custom-value" && leg["extra"] == "spotify-playing");
    assert_eq!(tile.manifest.kind, WidgetKind::Toggle);
    assert_eq!(tile.manifest.interactions, vec![Tap]);
    assert_eq!(
        tile.manifest.state.as_ref().unwrap().channel,
        "ext.spotify-playing"
    );
    assert_eq!(style_of(&tile).color.as_deref(), Some("#1DB954"));

    let (leg, tile) = both(&row("spotify-playback", "button", Some("next")));
    assert!(leg.get("app").is_none() && tile.manifest.kind == WidgetKind::Button);
    assert!(tile.manifest.state.is_none());

    for (kind, key) in [
        ("spotify-shuffle", "spotify-shuffle"),
        ("spotify-repeat", "spotify-repeat-on"),
        ("spotify-like", "spotify-liked"),
    ] {
        let (leg, tile) = both(&row(kind, "button", None));
        assert!(leg["app"] == "custom-value" && leg["extra"] == key);
        assert_eq!(leg["toggle_key"].as_str(), Some(key));
        assert_eq!(tile.manifest.kind, WidgetKind::Toggle);
        assert_eq!(
            tile.manifest.state.as_ref().unwrap().channel,
            format!("ext.{key}")
        );
        assert_eq!(style_of(&tile).color.as_deref(), Some("#1db954"));
    }

    for kind in ["spotify-tracks", "spotify-add"] {
        let (leg, tile) = both(&row(kind, "button", None));
        assert!(leg.get("app").is_none() && tile.manifest.kind == WidgetKind::Button);
        assert!(tile.manifest.state.is_none());
    }
    let (leg, tile) = both(&row(
        "spotify-device",
        "button",
        Some(r#"{"device":"Kitchen"}"#),
    ));
    assert!(leg["command"] == "Kitchen" && leg["extra"] == "spotify-device");
    assert_eq!(tile.manifest.kind, WidgetKind::Button);
    assert_eq!(tile.manifest.interactions, vec![Tap]);
    assert_eq!(style_of(&tile).color.as_deref(), Some("#1db954"));

    for (kind, key, ch, want) in [
        (
            "spotify-volume",
            "spotify-volume",
            "spotify-volume-level",
            vec![Slide, DoubleTap],
        ),
        (
            "spotify-seek",
            "spotify-progress",
            "spotify-progress",
            vec![Slide],
        ),
    ] {
        let (leg, tile) = both(&row(kind, "slider", None));
        assert!(leg["mode"] == "slider" && leg["extra"] == key);
        assert_eq!(tile.manifest.kind, WidgetKind::Slider);
        assert_eq!(tile.manifest.interactions, want);
        let st = tile.manifest.state.as_ref().unwrap();
        assert_eq!(st.channel, format!("ext.{ch}"));
        assert_eq!(st.shape, StateShape::Scalar);
    }

    let (leg, tile) = both(&row("spotify-now-playing", "status", None));
    assert!(leg["mode"] == "status" && leg["extra"] == "");
    assert_eq!(tile.manifest.kind, WidgetKind::List);
    assert!(tile.manifest.interactions.is_empty());
    assert_eq!(
        tile.manifest.state.as_ref().unwrap().channel,
        "ext.spotify-now-playing"
    );
    assert_eq!(style_of(&tile).color.as_deref(), Some("#1db954"));

    let names = HashMap::from([(2, "Media".to_string())]);
    let check = |k: &str, cmd: &str, title: Option<&str>| {
        let mut r = row(k, "button", Some(cmd));
        r.title = title.map(str::to_string);
        both_with(&r, &names)
    };
    let (leg, tile) = check("board", r#"{"id": 2}"#, None);
    assert_eq!(leg["title"].as_str(), None);
    assert_eq!(style_of(&tile).title.as_deref(), Some("Media"));
    assert_eq!(
        style_of(&check("board", r#"{"id": 2}"#, Some("T")).1)
            .title
            .as_deref(),
        Some("T")
    );
    assert_eq!(
        style_of(&check("board", r#"{"id": 9}"#, None).1).title,
        None
    );
    assert_eq!(style_of(&check("board", "not json", None).1).title, None);
    assert_eq!(style_of(&check("url", "https://x.co", None).1).title, None);
}

#[test]
fn voicemeeter_toggles_and_sliders_agree() {
    use Interaction::*;

    for (kind, cmd, want_key) in [
        (
            "vm-toggle-strip",
            r#"{"number":0,"param":"Mute"}"#,
            "vm-strip-0-Mute",
        ),
        (
            "vm-toggle-bus",
            r#"{"number":2,"param":"EQ.on"}"#,
            "vm-bus-2-EQ.on",
        ),
    ] {
        let (leg, tile) = both(&row(kind, "button", Some(cmd)));
        assert_eq!(leg["app"], "custom-value");
        assert_eq!(leg["extra"], want_key);
        assert_eq!(tile.manifest.kind, WidgetKind::Toggle);
        assert_eq!(tile.manifest.interactions, vec![Tap]);
        let st = tile.manifest.state.as_ref().expect("toggle state");
        assert_eq!(st.channel, format!("ext.{want_key}"));
        assert_eq!(st.shape, StateShape::Scalar);
    }

    for (kind, cmd, want_key) in [
        (
            "vm-slider-strip",
            r#"{"number":1,"param":"Gain"}"#,
            "vm-strip-1-Gain",
        ),
        (
            "vm-slider-bus",
            r#"{"number":0,"param":"Gain"}"#,
            "vm-bus-0-Gain",
        ),
    ] {
        let (leg, tile) = both(&row(kind, "slider", Some(cmd)));
        assert_eq!(leg["mode"], "slider");
        assert_eq!(leg["extra"], want_key);
        assert_eq!(tile.manifest.kind, WidgetKind::Slider);
        assert_eq!(tile.manifest.interactions, vec![Slide, DoubleTap]);
        let st = tile.manifest.state.as_ref().expect("slider state");
        assert_eq!(st.channel, format!("ext.{want_key}"));
        assert_eq!(st.shape, StateShape::Scalar);
    }

    // Unconfigured Voicemeeter tiles do not bind a bogus channel.
    for (kind, mode) in [
        ("vm-toggle-strip", "button"),
        ("vm-toggle-bus", "button"),
        ("vm-slider-strip", "slider"),
        ("vm-slider-bus", "slider"),
    ] {
        let (leg, tile) = both(&row(kind, mode, None));
        assert_eq!(leg["extra"], "");
        assert!(tile.manifest.state.is_none());
    }
}
