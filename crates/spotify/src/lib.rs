//! Native Spotify Web API integration: PKCE login, playback controls, live-state poller, typed errors.

mod auth;
mod client;
pub mod http;
mod poller;

pub use auth::{login, REDIRECT_URI};
pub use client::{input_declarations, is_spotify_action, Device, Plan, Playlist, Spotify};
pub use poller::{build_snapshot, spawn_push, AuthState};

use std::io::{self, ErrorKind};
use std::path::Path;

use pulpit_i18n::tr;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SpotifyError {
    #[error("Log in to Spotify in Pulpit settings")]
    NeedsLogin,
    #[error("Spotify Premium required")]
    PremiumRequired,
    #[error("Open Spotify on a device first")]
    NoActiveDevice,
    #[error("Spotify rate limit - retry in {retry_after_secs}s")]
    RateLimited { retry_after_secs: u32 },
    #[error("Spotify error: {0}")]
    Api(String),
    #[error("network unreachable for Spotify ({0})")]
    Network(&'static str),
    #[error("bad tile payload for {0}: {1}")]
    BadPayload(&'static str, String),
    #[error("Spotify login failed: {0}")]
    Login(String),
    #[error(transparent)]
    Io(#[from] io::Error),
}

pub type Result<T> = std::result::Result<T, SpotifyError>;

pub fn user_message(err: &SpotifyError) -> String {
    match err {
        SpotifyError::NeedsLogin => tr(
            "Log in to Spotify in Pulpit settings",
            "Zaloguj się do Spotify w ustawieniach Pulpit",
        )
        .into(),
        SpotifyError::PremiumRequired => {
            tr("Spotify Premium required", "Wymagane Spotify Premium").into()
        }
        SpotifyError::NoActiveDevice => tr(
            "Open Spotify on a device first",
            "Najpierw otwórz Spotify na jakimś urządzeniu",
        )
        .into(),
        _ => err.to_string(),
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct SpotifyConfig {
    pub client_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub product: Option<String>,
}

impl std::fmt::Debug for SpotifyConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let rt = self.refresh_token.as_ref().map(|_| "<redacted>");
        write!(
            f,
            "SpotifyConfig {{ client_id: {:?}, access_token: \"<redacted>\", refresh_token: {rt:?}, expires_at: {:?}, user: {:?}, product: {:?} }}",
            self.client_id, self.expires_at, self.user, self.product
        )
    }
}

impl SpotifyConfig {
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(s) => serde_json::from_str(&s).map_err(|e| {
                SpotifyError::Io(io::Error::new(
                    ErrorKind::InvalidData,
                    format!("invalid JSON: {e}"),
                ))
            }),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(SpotifyError::Io(e)),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let j = serde_json::to_string_pretty(self)
            .map_err(|e| SpotifyError::Io(io::Error::other(e)))?;
        Ok(pulpit_db::write_atomic(path, j.as_bytes())?)
    }

    pub fn has_login(&self) -> bool {
        self.refresh_token.as_deref().is_some_and(|t| !t.is_empty())
    }
}

pub fn logout(path: &Path) -> Result<()> {
    SpotifyConfig {
        client_id: SpotifyConfig::load(path)?.client_id,
        ..Default::default()
    }
    .save(path)
}

pub(crate) fn jstr<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k)?.as_str()
}
pub(crate) fn jbool(v: &Value, k: &str) -> bool {
    v.get(k).and_then(Value::as_bool).unwrap_or(false)
}
pub(crate) fn pstr<'a>(v: &'a Value, p: &str) -> &'a str {
    v.pointer(p).and_then(Value::as_str).unwrap_or_default()
}
pub(crate) fn pu64(v: &Value, p: &str) -> Option<u64> {
    v.pointer(p)?.as_u64()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_logout_redaction_and_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("spotify.json");
        assert!(!SpotifyConfig::load(&path).unwrap().has_login());
        let cfg = SpotifyConfig {
            client_id: "cid".into(),
            access_token: "SEC-AT".into(),
            refresh_token: Some("SEC-RT".into()),
            expires_at: Some(1_800_000_000),
            user: Some("Tymek".into()),
            product: Some("premium".into()),
        };
        let dbg = format!("{cfg:?}");
        assert!(dbg.contains("client_id") && dbg.contains("<redacted>") && !dbg.contains("SEC-"));
        cfg.save(&path).unwrap();
        assert!(SpotifyConfig::load(&path).unwrap().has_login());
        logout(&path).unwrap();
        let a = SpotifyConfig::load(&path).unwrap();
        assert!(
            a.client_id == "cid"
                && a.access_token.is_empty()
                && a.refresh_token.is_none()
                && a.user.is_none()
        );
        std::fs::write(&path, "bad").unwrap();
        assert!(SpotifyConfig::load(&path).is_err());

        assert!(user_message(&SpotifyError::NeedsLogin).contains("Spotify"));
        assert!(user_message(&SpotifyError::PremiumRequired).contains("Premium"));
        assert!(user_message(&SpotifyError::NoActiveDevice).contains("Spotify"));
        for (err, want) in [
            (
                SpotifyError::RateLimited {
                    retry_after_secs: 7,
                },
                "Spotify rate limit - retry in 7s",
            ),
            (SpotifyError::Api("x".into()), "Spotify error: x"),
            (
                SpotifyError::Network("dns"),
                "network unreachable for Spotify (dns)",
            ),
            (
                SpotifyError::BadPayload("k", "m".into()),
                "bad tile payload for k: m",
            ),
            (SpotifyError::Login("p".into()), "Spotify login failed: p"),
            (
                SpotifyError::from(io::Error::new(ErrorKind::PermissionDenied, "locked")),
                "locked",
            ),
        ] {
            assert_eq!(err.to_string(), want);
        }
    }
}
