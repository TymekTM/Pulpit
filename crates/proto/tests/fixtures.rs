//! Golden fixture contract: every committed wire message must parse into its typed payload
//! and re-serialize identically (envelope included), pinned alongside the Kotlin test.

use pulpit_proto::{Interaction as I, WidgetKind as W, *};
use serde_json::{json, Value};
use std::{fs, path::Path};

fn fixture(name: &str) -> (Frame, Value) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format!("{name}.json"));
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {name}: {e}"));
    let raw: Value = serde_json::from_str(&text).unwrap();
    (serde_json::from_value(raw.clone()).unwrap(), raw)
}

fn pinned<T: serde::de::DeserializeOwned + serde::Serialize>(name: &str, kind: &str) -> (Frame, T) {
    let (frame, raw) = fixture(name);
    assert_eq!((frame.v, frame.kind.as_str()), (PROTOCOL_VERSION, kind));
    let payload = frame.payload.clone().expect("payload");
    let typed: T = serde_json::from_value(payload.clone())
        .unwrap_or_else(|e| panic!("{name}: parse {kind}: {e}"));
    assert_eq!(serde_json::to_value(&typed).unwrap(), payload, "{name}");
    assert_eq!(serde_json::to_value(&frame).unwrap(), raw, "{name}");
    (frame, typed)
}

#[test]
fn handshake_and_control_frames() {
    let (f, h) = pinned::<Hello>("hello", TYPE_HELLO);
    assert_eq!((f.id.as_deref(), f.ack.as_deref()), (Some("h1"), None));
    assert_eq!(h.client, "pulpit-mobile");
    assert_eq!(h.name.as_deref(), Some("Tablet salon"));
    assert_eq!(h.capabilities, ["graph", "list"]);

    let (f, w) = pinned::<Welcome>("welcome", TYPE_WELCOME);
    assert_eq!(f.ack.as_deref(), Some("h1"));
    assert_eq!((w.protocol, w.generation), (PROTOCOL_VERSION, 7));
    assert_eq!(w.device.name, "Tablet salon");
    assert_eq!(w.channels.len(), 2);
    let cpu = &w.channels["ext.si-cpu-usage"];
    assert_eq!((cpu.shape, cpu.cap), (StateShape::Series, Some(SERIES_CAP)));
    assert_eq!(cpu.title.as_deref(), Some("CPU Load"));
    assert_eq!(cpu.suffix.as_deref(), Some("%"));
    assert_eq!(cpu.max, Some(100.0));
    let spk = &w.channels["ext.speaker-muted"];
    assert_eq!((spk.shape, spk.cap), (StateShape::Scalar, None));
    assert_eq!((spk.title.as_deref(), spk.max), (None, None));

    let (_, e) = pinned::<ErrorPayload>("error", TYPE_ERROR);
    assert_eq!(e.code, error_code::UNKNOWN_TILE);
    assert_eq!(e.message.as_deref(), Some("no tile 42"));
    let (_, open) = pinned::<BoardOpen>("board.open", TYPE_BOARD_OPEN);
    assert_eq!(open.board, 3);

    let (f, raw) = fixture("server.shutdown");
    assert_eq!(f.kind, TYPE_SERVER_SHUTDOWN);
    assert_eq!((&f.id, &f.ack), (&None, &None));
    let round: Value = serde_json::from_str(&serde_json::to_string(&f).unwrap()).unwrap();
    assert_eq!(round, raw);
}

#[test]
fn boards_sync_and_delta() {
    let (_, sync) = pinned::<BoardsSync>("boards.sync", TYPE_BOARDS_SYNC);
    assert_eq!(sync.generation, 7);
    let [board] = &sync.boards[..] else {
        panic!("one board")
    };
    assert_eq!(board.background, background_from_legacy("#2c3e50"));
    let t = &board.tiles;
    fn check(t: &Tile, id: i64, k: W, ch: &str, ints: &[I]) {
        assert_eq!((t.id, t.manifest.kind), (id, k));
        assert_eq!(t.manifest.state.as_ref().unwrap().channel, ch);
        assert_eq!(t.manifest.interactions, ints);
    }

    check(&t[0], 17, W::Button, "ext.speaker-muted", &[I::Tap]);
    let p = t[0].placement;
    assert_eq!((p.x, p.y, p.w, p.h), (0, 0, 1, 1));
    let s = t[0].manifest.style.as_ref().unwrap();
    let check_opt = |v: &Option<String>, w: &str| assert_eq!(v.as_deref(), Some(w));
    check_opt(&s.border_color, "#101010");
    check_opt(&s.border_color2, "#f0f0f0");
    check_opt(&s.icon_color, "#ffe0e0");
    check_opt(&s.icon_color2, "#1db954");
    check_opt(&s.title_color, "#ffcc00");
    check_opt(&s.title_color2, "#00ffcc");
    check_opt(&s.title_box_color, "#1c1c1c");
    check_opt(&s.title_box_color2, "#2c2c2c");
    check_opt(&s.shape2, "1");
    check_opt(&s.color2, "#ED4245");
    check_opt(&s.icon2, "\u{f028}");
    assert_eq!((s.title_position, s.title_position2), (Some(2), Some(1)));
    assert_eq!(t[0].manifest.asset_hash2.as_deref().unwrap().len(), 64);

    assert_eq!(t[1].manifest.kind, W::Slider);
    assert_eq!(t[1].manifest.interactions, [I::Slide]);

    let tool_ints = [I::Tap, I::LongPress, I::DoubleTap];
    check(&t[2], 30, W::Button, "ext.tool-30", &tool_ints);
    assert_eq!(t[2].manifest.params["widget"], "tool-timer");
    assert_eq!(t[2].manifest.params["duration"], "05:00");
    assert_eq!(t[2].manifest.params["finish_action"], "play");

    let pet_ints = [I::Tap, I::DoubleTap, I::LongPress];
    check(&t[3], 31, W::Button, "ext.pet", &pet_ints);
    assert_eq!((t[3].placement.w, t[3].placement.h), (2, 2));
    assert_eq!(t[3].manifest.params["widget"], "pet");

    check(&t[4], 22, W::List, "ext.media-now-playing", &[I::Tap]);
    check(&t[5], 23, W::Slider, "ext.media-progress", &[I::Slide]);

    let ch = "ext.user-volume_411916947773587456";
    check(&t[6], 41, W::Slider, ch, &[I::Slide, I::DoubleTap]);
    let text_ch = &t[6].manifest.text_state.as_ref().unwrap().channel;
    assert_eq!(text_ch, "ext.user-volume-label_411916947773587456");

    let (_, delta) = pinned::<BoardsDelta>("boards.delta", TYPE_BOARDS_DELTA);
    assert_eq!((delta.generation, delta.ops.len()), (8, 2));
    let BoardOp::TileSet { board, tile } = &delta.ops[0] else {
        panic!("tile-set")
    };
    assert_eq!((*board, tile.id), (3, 17));
    let hold = [I::Tap, I::PressStart, I::PressEnd];
    assert_eq!(tile.manifest.interactions, hold);
    assert_eq!(delta.ops[1], BoardOp::BoardRemove { board: 9 });
}

#[test]
fn state_and_interactions() {
    let (_, sync) = pinned::<StateSync>("state.sync", TYPE_STATE_SYNC);
    assert_eq!(sync.values["ext.speaker-muted"], "OFF");
    assert_eq!(sync.values["discord.microphone-muted"], true);
    assert_eq!(sync.values["ext.season"], "christmas");
    assert_eq!(sync.values["ext.season-countdown"], "16 dni");
    let timer = json!({
        "durationMs": 300000, "elapsedMs": 0, "finished": false,
        "running": false, "startedAtMs": 0
    });
    assert_eq!(sync.values["ext.tool-timer"], timer);
    let pet = json!({
        "activity": "idle", "ageMs": 93720000u64, "clean": 95, "food": 88, "fun": 72,
        "generations": 1, "label": "Kot · Zadowolone", "mood": "happy", "poos": 0,
        "rest": 64, "sleeping": false, "species": "cat", "stage": "adult"
    });
    assert_eq!(sync.values["ext.pet"], pet);
    assert_eq!(sync.series["ext.si-cpu-usage"], [0.1, 0.42, 0.44]);

    let (_, patch) = pinned::<StatePatch>("state.patch", TYPE_STATE_PATCH);
    assert_eq!(patch.changes.len(), 3);
    assert_eq!(patch.changes[0].channel, "discord.microphone-muted");
    assert_eq!(patch.changes[0].value, false);

    let (f, i) = pinned::<InteractionPayload>("interaction", TYPE_INTERACTION);
    assert_eq!((f.id.as_deref(), i.board, i.tile), (Some("i9"), 3, 21));
    assert_eq!((i.interaction, i.args.value), (I::Slide, Some(0.5)));

    let (f, i) = pinned::<InteractionPayload>("interaction-longpress", TYPE_INTERACTION);
    assert_eq!(
        (f.id.as_deref(), i.interaction),
        (Some("i10"), I::LongPress)
    );
    assert_eq!(i.args, InteractionArgs::default());
}
