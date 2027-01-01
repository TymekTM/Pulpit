//! Primary-screen PNG capture (`Pulpit_<UTC timestamp>.png`).

use crate::{OsError, Result};
use std::path::{Path, PathBuf};

pub(crate) fn screenshot_filename(stamp: chrono::DateTime<chrono::Utc>) -> String {
    format!("Pulpit_{}.png", stamp.format("%Y%m%d%H%M%S"))
}

fn unique_screenshot_path(dir: &Path, stamp: chrono::DateTime<chrono::Utc>) -> PathBuf {
    let name = screenshot_filename(stamp);
    let path = dir.join(&name);
    if !path.exists() {
        return path;
    }
    let stem = name.trim_end_matches(".png");
    (2u32..)
        .map(|n| dir.join(format!("{stem}_{n}.png")))
        .find(|p| !p.exists())
        .unwrap()
}

fn default_dir() -> Result<PathBuf> {
    #[cfg(windows)]
    {
        use windows::Win32::{
            Foundation::HANDLE,
            UI::Shell::{FOLDERID_Pictures, SHGetKnownFolderPath, KNOWN_FOLDER_FLAG},
        };
        let p = unsafe {
            SHGetKnownFolderPath(&FOLDERID_Pictures, KNOWN_FOLDER_FLAG(0), HANDLE::default())
        }
        .map_err(crate::fail("pictures folder"))?;
        Ok(PathBuf::from(unsafe { crate::win::take_pwstr(p) }))
    }
    #[cfg(not(windows))]
    {
        if let Some(d) = std::env::var_os("XDG_PICTURES_DIR") {
            return Ok(PathBuf::from(d));
        }
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join("Pictures"))
            .ok_or(OsError::Unsupported("screenshot: no home directory"))
    }
}

pub fn screenshot_to_dir(dir: &str) -> Result<PathBuf> {
    let target = if dir.trim().is_empty() {
        default_dir()?
    } else {
        PathBuf::from(dir)
    };
    std::fs::create_dir_all(&target)
        .map_err(|e| OsError::Failed(format!("screenshot dir {}: {e}", target.display())))?;
    let path = unique_screenshot_path(&target, chrono::Utc::now());
    write_screen_png(&path)?;
    Ok(path)
}

/// Linux capture tools (`grim`, ImageMagick `import`) already emit PNG, so their bytes are
/// published as-is instead of decoding every pixel to RGBA only to re-encode the same image.
#[cfg(target_os = "linux")]
fn write_screen_png(path: &Path) -> Result<()> {
    crate::linux::capture::write_screen_png(path)
}

/// Elsewhere the pixels come from a GDI blit and are encoded here.
#[cfg(not(target_os = "linux"))]
fn write_screen_png(path: &Path) -> Result<()> {
    write_png_atomic(path, &grab_screen_rgba()?)
}

fn partial_path(path: &Path) -> PathBuf {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".partial");
    PathBuf::from(tmp)
}

/// Land `tmp` on `path` by rename when `res` succeeded; drop the partial file otherwise.
fn publish_partial(tmp: &Path, path: &Path, res: Result<()>) -> Result<()> {
    let res = res.and_then(|()| {
        std::fs::rename(tmp, path).map_err(|e| {
            OsError::Failed(format!(
                "png rename {} -> {}: {e}",
                tmp.display(),
                path.display()
            ))
        })
    });
    if res.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    res
}

/// Encode `rgba` to PNG at `path` through a `.partial` sibling.
#[cfg(any(not(target_os = "linux"), test))]
fn write_png_atomic(path: &Path, rgba: &image::RgbaImage) -> Result<()> {
    let tmp = partial_path(path);
    let res = image::save_buffer_with_format(
        &tmp,
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
        image::ColorType::Rgba8,
        image::ImageFormat::Png,
    )
    .map_err(|e| OsError::Failed(format!("png write {}: {e}", tmp.display())));
    publish_partial(&tmp, path, res)
}

/// [`write_png_atomic`] for bytes that are already PNG.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn write_png_bytes_atomic(path: &Path, png: &[u8]) -> Result<()> {
    let tmp = partial_path(path);
    let res = std::fs::write(&tmp, png)
        .map_err(|e| OsError::Failed(format!("png write {}: {e}", tmp.display())));
    publish_partial(&tmp, path, res)
}

#[cfg(windows)]
fn grab_screen_rgba() -> Result<image::RgbaImage> {
    use windows::Win32::{
        Foundation::HWND,
        Graphics::Gdi::*,
        UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN},
    };
    unsafe {
        let screen = GetDC(HWND::default());
        let (w, h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let (mem, bmp) = (
            CreateCompatibleDC(screen),
            CreateCompatibleBitmap(screen, w, h),
        );
        let old = SelectObject(mem, bmp);
        let blit = BitBlt(mem, 0, 0, w, h, screen, 0, 0, SRCCOPY | CAPTUREBLT);
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        (
            bmi.bmiHeader.biWidth,
            bmi.bmiHeader.biHeight,
            bmi.bmiHeader.biPlanes,
            bmi.bmiHeader.biBitCount,
        ) = (w, -h, 1, 32);
        let mut buf = vec![0u8; (w.max(0) as usize) * (h.max(0) as usize) * 4];
        let lines = GetDIBits(
            mem,
            bmp,
            0,
            h as u32,
            Some(buf.as_mut_ptr().cast()),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        SelectObject(mem, old);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(mem);
        ReleaseDC(HWND::default(), screen);
        if blit.is_err() || lines == 0 {
            return Err(OsError::Failed("screen bit copy failed".into()));
        }
        for px in buf.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
            px[3] = 255;
        }
        image::RgbaImage::from_raw(w as u32, h as u32, buf)
            .ok_or_else(|| OsError::Failed("screen buffer size mismatch".into()))
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn grab_screen_rgba() -> Result<image::RgbaImage> {
    Err(OsError::Unsupported("screen capture"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unique_names_and_atomic_png_write() {
        let (dir, stamp) = (tempfile::tempdir().unwrap(), chrono::Utc::now());
        let p1 = unique_screenshot_path(dir.path(), stamp);
        assert_eq!(p1, dir.path().join(screenshot_filename(stamp)));
        std::fs::write(&p1, b"png").unwrap();
        let p2 = unique_screenshot_path(dir.path(), stamp);
        assert!(p2 != p1 && p2.to_string_lossy().ends_with("_2.png"));
        std::fs::write(&p2, b"png").unwrap();
        let p3 = unique_screenshot_path(dir.path(), stamp);
        assert!(p3 != p2 && p3 != p1);

        let out = dir.path().join("Pulpit_20260922000000.png");
        let rgba = image::RgbaImage::from_pixel(4, 3, image::Rgba([1, 2, 3, 255]));
        write_png_atomic(&out, &rgba).unwrap();
        assert_eq!(&std::fs::read(&out).unwrap()[..8], b"\x89PNG\r\n\x1a\n");
        let mut partial = out.into_os_string();
        partial.push(".partial");
        assert!(!Path::new(&partial).exists());
        let gone = dir.path().join("removed/Pulpit_x.png");
        assert!(write_png_atomic(&gone, &rgba).is_err() && !gone.exists());
    }

    #[test]
    fn pre_encoded_png_bytes_are_published_verbatim() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("Pulpit_20260922000001.png");
        let png = b"\x89PNG\r\n\x1a\nalready-encoded";
        write_png_bytes_atomic(&out, png).unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), png);
        let mut partial = out.into_os_string();
        partial.push(".partial");
        assert!(!Path::new(&partial).exists());

        let gone = dir.path().join("removed/Pulpit_x.png");
        assert!(write_png_bytes_atomic(&gone, png).is_err() && !gone.exists());
    }
}
