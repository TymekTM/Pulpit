//! Clipboard text via `wl-paste`/`wl-copy` (Wayland) or `xclip` (X11).

use crate::linux::{run_tool, run_tool_detached_output, TOOL_TIMEOUT};
use crate::{OsError, Result};

const NO_SESSION: &str = "clipboard: no display session";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionBackend {
    Wayland,
    X11,
}

pub(crate) fn session_backend(wayland: Option<&str>, x11: Option<&str>) -> Option<SessionBackend> {
    let set = |v: Option<&str>| v.is_some_and(|s| !s.trim().is_empty());
    if set(wayland) {
        Some(SessionBackend::Wayland)
    } else if set(x11) {
        Some(SessionBackend::X11)
    } else {
        None
    }
}

pub(crate) fn current_backend() -> Option<SessionBackend> {
    session_backend(
        std::env::var("WAYLAND_DISPLAY").ok().as_deref(),
        std::env::var("DISPLAY").ok().as_deref(),
    )
}

pub(crate) fn get_text() -> Result<String> {
    let (prog, args, missing): (&str, &[&str], &'static str) =
        match current_backend().ok_or(OsError::Unsupported(NO_SESSION))? {
            SessionBackend::Wayland => (
                "wl-paste",
                &["--no-newline"],
                "clipboard read: wl-paste not found",
            ),
            SessionBackend::X11 => (
                "xclip",
                &["-selection", "clipboard", "-o"],
                "clipboard read: xclip not found",
            ),
        };
    match run_tool(missing, prog, args, None, TOOL_TIMEOUT) {
        Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Err(OsError::Failed(_)) => Ok(String::new()), // empty clipboard exits non-zero
        Err(e) => Err(e),
    }
}

pub(crate) fn set_text(text: &str) -> Result<()> {
    let (prog, args, missing): (&str, &[&str], &'static str) =
        match current_backend().ok_or(OsError::Unsupported(NO_SESSION))? {
            SessionBackend::Wayland => ("wl-copy", &[], "clipboard write: wl-copy not found"),
            SessionBackend::X11 => (
                "xclip",
                &["-selection", "clipboard", "-i"],
                "clipboard write: xclip not found",
            ),
        };
    run_tool_detached_output(missing, prog, args, Some(text.as_bytes()), TOOL_TIMEOUT).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_backend_precedence() {
        assert_eq!(
            session_backend(Some("wayland-0"), Some(":0")),
            Some(SessionBackend::Wayland)
        );
        assert_eq!(
            session_backend(Some("wayland-0"), None),
            Some(SessionBackend::Wayland)
        );
        assert_eq!(session_backend(None, Some(":0")), Some(SessionBackend::X11));
        for (w, x) in [(None, None), (Some(""), Some("")), (Some("   "), None)] {
            assert_eq!(session_backend(w, x), None);
        }
    }
}
