//! Desktop OS integration: playback audio, screen capture, clipboard, and media controls.

pub mod capture;
pub mod clipboard;
pub mod media;
pub mod play;
pub use play::play_audio;

#[cfg(target_os = "linux")]
pub(crate) mod linux;
#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) mod unsupported;
#[cfg(windows)]
pub(crate) mod win;

#[derive(Debug, thiserror::Error)]
pub enum OsError {
    #[error("unsupported on this platform: {0}")]
    Unsupported(&'static str),
    #[error("os call failed: {0}")]
    Failed(String),
}
pub type Result<T> = std::result::Result<T, OsError>;

#[allow(dead_code)]
pub(crate) fn fail<E: std::fmt::Display>(ctx: &'static str) -> impl FnOnce(E) -> OsError {
    move |e| OsError::Failed(format!("{ctx}: {e}"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

pub trait Speaker: Send {
    fn volume(&mut self) -> Result<f32>;
    fn muted(&mut self) -> Result<bool>;
    fn set_volume(&mut self, percent: f32) -> Result<()>;
    fn devices(&mut self) -> Result<Vec<AudioDevice>>;
    fn active_device(&mut self) -> Result<String>;
    fn set_active_device(&mut self, id: &str) -> Result<()>;
    fn status(&mut self, want_device: bool) -> Result<(f32, bool, Option<String>)> {
        Ok((
            self.volume()?,
            self.muted()?,
            want_device.then(|| self.active_device().ok()).flatten(),
        ))
    }
}

pub fn platform_speaker() -> impl Speaker {
    #[cfg(windows)]
    return win::WinSpeaker::new();
    #[cfg(target_os = "linux")]
    return linux::speaker::LinuxSpeaker;
    #[cfg(not(any(windows, target_os = "linux")))]
    return unsupported::StubSpeaker;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn screenshot_filename_matches_original_shape() {
        let dt = chrono::DateTime::parse_from_rfc3339("2026-09-14T14:22:33Z").unwrap();
        assert_eq!(
            capture::screenshot_filename(dt.into()),
            "Pulpit_20260914142233.png"
        );
    }
}
