//! Legacy Engine.IO v3 + socket.io v2 server for the stock Deckboard Android client.

pub mod editor;
pub mod hub;
pub mod mapping;
pub mod props;
pub mod service;
pub mod slides;

pub use editor::EditorBroadcaster;
pub use hub::{Hub, Session, ACCESS_KEY_PRO};
pub use mapping::{Mapper, TileMeta};
pub use props::StyleResolver;
pub use service::{origin_host_allowed, router, AppState, Backend};
pub use slides::SlideLanes;

/// Hardcoded `get_version` response replicated byte for byte from Deckboard 3.2.0.
pub const LEGACY_VERSION_PACKET: &str = r#"{"version":"1.6.0"}"#;
