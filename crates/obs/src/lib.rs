//! Native OBS Studio integration over obs-websocket v5.

pub mod auth;
pub mod client;
pub mod config;
pub mod protocol;
pub mod state;

pub use auth::compute_auth_response;
pub use client::{is_obs_action, parse_action, Obs, ObsAction, ObsChoices, ObsStatusInfo};
pub use config::ObsConfig;
pub use protocol::Message;
pub use state::ObsState;
