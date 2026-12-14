//! Screen capture via `grim` (Wayland) or ImageMagick `import` (X11).

use std::time::Duration;

use crate::linux::clipboard::{current_backend, SessionBackend};
use crate::linux::run_tool;
use crate::{OsError, Result};

pub(crate) fn grab_screen_rgba() -> Result<image::RgbaImage> {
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
    let png = run_tool(missing, prog, args, None, Duration::from_secs(10))?;
    decode_png_rgba(&png)
}

pub(crate) fn decode_png_rgba(bytes: &[u8]) -> Result<image::RgbaImage> {
    image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .map(|img| img.to_rgba8())
        .map_err(|e| OsError::Failed(format!("decode screenshot: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_png_round_trip_and_invalid() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tiny.png");
        let px = image::Rgba([10, 20, 30, 255]);
        let rgba = image::RgbaImage::from_pixel(3, 2, px);
        image::save_buffer_with_format(
            &path,
            rgba.as_raw(),
            3,
            2,
            image::ColorType::Rgba8,
            image::ImageFormat::Png,
        )
        .unwrap();
        let decoded = decode_png_rgba(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            (decoded.dimensions(), *decoded.get_pixel(2, 1)),
            ((3, 2), px)
        );
        assert!(decode_png_rgba(b"not a png").is_err() && decode_png_rgba(&[]).is_err());
    }
}
