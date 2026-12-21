//! Protocol v2 wire types (ADR-004). TS bindings export to `bindings/` via `cargo test`;
//! golden fixtures in `tests/fixtures/` pin the JSON shared with the Kotlin client.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use ts_rs::TS;

pub const PROTOCOL_VERSION: u32 = 2;
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;
pub const SERIES_CAP: u32 = 120;
pub const SERVER_CAPABILITIES: &[&str] =
    &["series", "state.patch", "assets", "assets2", "gestures"];

macro_rules! str_consts {
    ($($name:ident = $val:expr),* $(,)?) => {
        $(pub const $name: &str = $val;)*
    };
}

str_consts! {
    TYPE_HELLO = "hello", TYPE_WELCOME = "welcome", TYPE_ERROR = "error",
    TYPE_BOARDS_SYNC = "boards.sync", TYPE_BOARDS_DELTA = "boards.delta",
    TYPE_BOARD_OPEN = "board.open", TYPE_STATE_SYNC = "state.sync",
    TYPE_STATE_PATCH = "state.patch", TYPE_INTERACTION = "interaction",
    TYPE_WIDGET_EVENT = "widget.event", TYPE_BOARDS_WRITE = "boards.write",
    TYPE_SERVER_SHUTDOWN = "server.shutdown",
}

pub mod error_code {
    str_consts! {
        UNAUTHORIZED = "unauthorized", PAIR_INVALID = "pair-invalid",
        PAIR_EXPIRED = "pair-expired", OUTDATED_CLIENT = "outdated-client",
        UNKNOWN_TYPE = "unknown-type", BAD_FRAME = "bad-frame", TOO_LARGE = "too-large",
        UNKNOWN_TILE = "unknown-tile", UNSUPPORTED_INTERACTION = "unsupported-interaction",
        INTERNAL = "internal",
    }
}

macro_rules! wire {
    ($($item:item)*) => {
        $(#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, TS)] #[ts(export)] $item)*
    };
}

macro_rules! wire_enum {
    ($($name:ident { $($v:ident),+ $(,)? })*) => {
        $(
            #[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, TS)]
            #[ts(export)]
            #[serde(rename_all = "kebab-case")]
            pub enum $name { $($v,)+ #[serde(other)] Other }
        )*
    };
}

macro_rules! opt_struct {
    ($(#[$m:meta])* pub struct $name:ident { $($field:ident : $ty:ty),* $(,)? }) => {
        #[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, TS)]
        #[ts(export)]
        $(#[$m])*
        pub struct $name {
            $(#[serde(skip_serializing_if = "Option::is_none")] pub $field: Option<$ty>,)*
        }
    };
}

wire_enum! {
    WidgetKind { Button, Toggle, Slider, Knob, Graph, List, Web, Photo, Video }
    Interaction { Tap, PressStart, PressEnd, Slide, LongPress, DoubleTap, SwipeLeft, SwipeRight, Wheel, Drag }
    StateShape { Scalar, Series, Toggle, List }
}

wire! {
    pub struct Frame {
        pub v: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub ack: Option<String>,
        #[serde(rename = "type")]
        pub kind: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub payload: Option<Value>,
    }

    pub struct Hello {
        pub client: String,
        pub version: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub name: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub capabilities: Vec<String>,
    }

    pub struct Device {
        pub id: String,
        pub name: String,
    }

    pub struct ChannelInfo {
        pub shape: StateShape,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub cap: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub title: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub suffix: Option<String>,
        /// Full scale of a bounded series (graphs then plot 0..max).
        #[serde(skip_serializing_if = "Option::is_none")]
        pub max: Option<f64>,
    }

    pub struct Welcome {
        pub protocol: u32,
        pub desktop_version: String,
        pub min_client: String,
        #[ts(type = "number")]
        pub generation: u64,
        pub device: Device,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        pub channels: BTreeMap<String, ChannelInfo>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub token: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub capabilities: Vec<String>,
    }

    pub struct ErrorPayload {
        pub code: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub message: Option<String>,
    }

    #[serde(tag = "kind", rename_all = "kebab-case")]
    pub enum Background {
        Color { color: String },
        Asset { hash: String },
    }

    pub struct Board {
        pub id: i64,
        pub name: String,
        pub width: u32,
        pub height: u32,
        pub order: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub background: Option<Background>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub tiles: Vec<Tile>,
    }

    pub struct BoardsSync {
        #[ts(type = "number")]
        pub generation: u64,
        pub boards: Vec<Board>,
    }

    #[serde(tag = "op", rename_all = "kebab-case")]
    pub enum BoardOp {
        BoardSet { board: Board },
        BoardRemove { board: i64 },
        TileSet { board: i64, tile: Box<Tile> },
        TileRemove { board: i64, tile: i64 },
        TileClear { board: i64 },
    }

    pub struct BoardsDelta {
        #[ts(type = "number")]
        pub generation: u64,
        pub ops: Vec<BoardOp>,
    }

    pub struct BoardOpen {
        pub board: i64,
    }

    pub struct StateSync {
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        pub values: BTreeMap<String, Value>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        pub series: BTreeMap<String, Vec<f64>>,
    }

    pub struct ChannelValue {
        pub channel: String,
        pub value: Value,
    }

    pub struct StatePatch {
        pub changes: Vec<ChannelValue>,
    }

    pub struct InteractionPayload {
        pub board: i64,
        pub tile: i64,
        pub interaction: Interaction,
        #[serde(default)]
        pub args: InteractionArgs,
    }

    #[derive(Copy, Default)]
    pub struct Ack {}

    pub struct WidgetManifest {
        pub kind: WidgetKind,
        #[serde(default)]
        pub params: Value,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub state: Option<StateRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub text_state: Option<StateRef>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub interactions: Vec<Interaction>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub style: Option<Style>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub web_package: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub asset_hash: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub asset_hash2: Option<String>,
    }

    pub struct StateRef {
        pub channel: String,
        pub shape: StateShape,
    }

    #[derive(Copy)]
    pub struct Placement {
        pub x: u32,
        pub y: u32,
        pub w: u32,
        pub h: u32,
    }

    #[ts(type = "Placement & WidgetManifest")]
    pub struct Tile {
        pub id: i64,
        #[serde(flatten)]
        pub placement: Placement,
        #[serde(flatten)]
        pub manifest: WidgetManifest,
    }
}

opt_struct! {
    #[derive(Copy)]
    pub struct InteractionArgs {
        value: f64, delta: f64, dx: f64, dy: f64,
    }
}

opt_struct! {
    pub struct Style {
        color: String, color2: String, icon: String, icon2: String, icon_family: String,
        title: String, shape: String, border_color: String, border_color2: String,
        icon_color: String, icon_color2: String, title_color: String, title_color2: String,
        title_position: u8, title_position2: u8, title_box_color: String, title_box_color2: String,
        shape2: String,
    }
}

impl Frame {
    fn new(kind: &str, id: Option<&str>, payload: Option<Value>) -> Frame {
        Frame {
            v: PROTOCOL_VERSION,
            id: id.map(str::to_string),
            ack: None,
            kind: kind.to_string(),
            payload,
        }
    }
    pub fn request(kind: &str, id: &str, payload: Value) -> Frame {
        Self::new(kind, Some(id), Some(payload))
    }
    pub fn push(kind: &str, payload: Value) -> Frame {
        Self::new(kind, None, Some(payload))
    }
    pub fn push_typed<T: Serialize>(kind: &str, payload: &T) -> Frame {
        Self::push(kind, serde_json::to_value(payload).unwrap_or(Value::Null))
    }
    pub fn bare(kind: &str) -> Frame {
        Self::new(kind, None, None)
    }
}

pub fn background_from_legacy(raw: &str) -> Option<Background> {
    (!raw.is_empty()).then(|| Background::Color {
        color: raw.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_evolution_and_helpers() {
        let m: WidgetManifest = serde_json::from_str(r#"{"kind":"party-confetti"}"#).unwrap();
        assert_eq!(m.kind, WidgetKind::Other);
        let web: WidgetManifest = serde_json::from_str(
            r#"{"kind":"web","web_package":"weather-animated","state":{"channel":"weather.temp","shape":"scalar"},"interactions":["tap"]}"#,
        )
        .unwrap();
        assert_eq!(
            (web.kind, web.web_package.as_deref()),
            (WidgetKind::Web, Some("weather-animated"))
        );
        assert_eq!(
            serde_json::to_value(Interaction::PressStart).unwrap(),
            "press-start"
        );
        assert_eq!(
            serde_json::to_value(Interaction::PressEnd).unwrap(),
            "press-end"
        );
        let i: Interaction = serde_json::from_str("\"press-hold\"").unwrap();
        assert_eq!(i, Interaction::Other);
        let r: StateRef = serde_json::from_str(r#"{"channel":"x","shape":"spiral"}"#).unwrap();
        assert_eq!(r.shape, StateShape::Other);
        let bg = Some(Background::Color {
            color: "#2c3e50".into(),
        });
        assert_eq!(background_from_legacy("#2c3e50"), bg);
        assert_eq!(background_from_legacy(""), None);
    }
}
