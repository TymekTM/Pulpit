//! Screen capture via `grim` (Wayland) or ImageMagick `import` (X11).

use std::path::Path;
use std::time::Duration;

use crate::linux::clipboard::{current_backend, SessionBackend};
use crate::linux::run_tool;
use crate::{OsError, Result};

/// PNG bytes of the primary screen, straight from the capture tool.
pub(crate) fn grab_screen_png() -> Result<Vec<u8>> {
    let backend =
        current_backend().ok_or(OsError::Unsupported("screen capture: no display session"))?;
    let (prog, args, missing): (&str, &[&str], &'static str) = match backend {
        SessionBackend::Wayland => ("grim", &["-"], "screen capture: grim not found"),
        SessionBackend::X11 => (
            "import",
            &["-window", "root", "png:-"],
            "screen capture: import not found",
        ),
    };
    run_tool(missing, prog, args, None, Duration::from_secs(10))
}

/// Reject tool output that is not PNG before it lands in `Pictures`. Both tools emit PNG,
/// so the screenshot is published without decoding every pixel to RGBA only to re-encode
/// the same image; the signature check still catches a tool that printed an error or
/// nothing where the image should be.
pub(crate) fn ensure_png(bytes: &[u8]) -> Result<()> {
    match image::guess_format(bytes) {
        Ok(image::ImageFormat::Png) => Ok(()),
        Ok(_) => Err(OsError::Failed("decode screenshot: not a PNG".into())),
        Err(e) => Err(OsError::Failed(format!("decode screenshot: {e}"))),
    }
}

/// Publish the captured screen as PNG at `path`.
pub(crate) fn write_screen_png(path: &Path) -> Result<()> {
    let png = grab_screen_png()?;
    ensure_png(&png)?;
    crate::capture::write_png_bytes_atomic(path, &png)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_png_accepts_the_signature_and_rejects_everything_else() {
        assert!(ensure_png(b"\x89PNG\r\n\x1a\nbody").is_ok());
        assert!(ensure_png(b"").is_err());
        assert!(ensure_png(&[0xFF, 0xD8, 0xFF, 0xE0]).is_err()); // JPEG
        assert!(ensure_png(b"RIFF\0\0\0\0WEBPVP8 ").is_err());
        assert!(ensure_png(&[0x89, b'P', b'N']).is_err()); // truncated signature
        let err = ensure_png(b"grim: failed to screenshot").unwrap_err();
        assert!(matches!(err, OsError::Failed(m) if m.starts_with("decode screenshot:")));
    }
}
