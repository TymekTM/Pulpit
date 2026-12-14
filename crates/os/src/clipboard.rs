//! Clipboard text access for paste-based unicode typing.

#[cfg(not(target_os = "linux"))]
use crate::OsError;
use crate::Result;

pub fn sequence_number() -> u32 {
    #[cfg(windows)]
    return unsafe { windows::Win32::System::DataExchange::GetClipboardSequenceNumber() };
    #[cfg(not(windows))]
    0
}

#[cfg(windows)]
fn nul_bounded_len(ptr: *const u16, max_units: usize) -> usize {
    let mut len = 0;
    while len < max_units && unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    len
}

#[cfg(windows)]
unsafe fn with_clipboard<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    use windows::Win32::{
        Foundation::HWND,
        System::DataExchange::{CloseClipboard, OpenClipboard},
    };
    OpenClipboard(HWND::default()).map_err(crate::fail("open clipboard"))?;
    let res = f();
    let _ = CloseClipboard();
    res
}

pub fn get_text() -> Result<String> {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::{
            Foundation::HGLOBAL,
            System::DataExchange::{GetClipboardData, IsClipboardFormatAvailable},
            System::Memory::{GlobalLock, GlobalSize, GlobalUnlock},
        };
        with_clipboard(|| {
            if IsClipboardFormatAvailable(13).is_err() {
                return Ok(String::new());
            }
            let h = GetClipboardData(13).map_err(crate::fail("get clipboard"))?;
            let ptr = if h.0.is_null() {
                std::ptr::null()
            } else {
                GlobalLock(HGLOBAL(h.0)).cast::<u16>()
            };
            if ptr.is_null() {
                return Ok(String::new());
            }
            let len = nul_bounded_len(ptr, GlobalSize(HGLOBAL(h.0)) / 2);
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
            let _ = GlobalUnlock(HGLOBAL(h.0));
            Ok(text)
        })
    }
    #[cfg(target_os = "linux")]
    return crate::linux::clipboard::get_text();
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = OsError::Unsupported("clipboard read");
        Ok(String::new())
    }
}

pub fn set_text(text: &str) -> Result<()> {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::{
            Foundation::{GlobalFree, HANDLE},
            System::DataExchange::{EmptyClipboard, SetClipboardData},
            System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE},
        };
        with_clipboard(|| {
            EmptyClipboard().map_err(crate::fail("empty clipboard"))?;
            let w = crate::win::wide(text);
            let h =
                GlobalAlloc(GMEM_MOVEABLE, w.len() * 2).map_err(crate::fail("clipboard alloc"))?;
            let ptr = GlobalLock(h);
            if ptr.is_null() {
                let _ = GlobalFree(h);
                return Err(OsError::Failed("clipboard lock failed".into()));
            }
            std::ptr::copy_nonoverlapping(w.as_ptr(), ptr.cast::<u16>(), w.len());
            let _ = GlobalUnlock(h);
            if let Err(e) = SetClipboardData(13, HANDLE(h.0)) {
                let _ = GlobalFree(h);
                return Err(OsError::Failed(format!("set clipboard: {e}")));
            }
            Ok(())
        })
    }
    #[cfg(target_os = "linux")]
    return crate::linux::clipboard::set_text(text);
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = text;
        Err(OsError::Unsupported("clipboard write"))
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    #[test]
    fn nul_scan_never_passes_allocation_bound() {
        let t: [u16; 4] = [0x68, 0x69, 0, 0x78];
        assert_eq!(
            (
                nul_bounded_len(t.as_ptr(), 4),
                nul_bounded_len(t.as_ptr(), 1),
                nul_bounded_len(t.as_ptr(), 0)
            ),
            (2, 1, 0)
        );
        assert_eq!(nul_bounded_len([0x61u16, 0x62].as_ptr(), 2), 2);
    }
}
