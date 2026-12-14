//! Local audio playback for "Play Audio" tiles (restarts previous clip on fresh press).

#[cfg(windows)]
mod win_play {
    use std::sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    };
    use windows::core::PCWSTR;

    static LAST_ALIAS: Mutex<Option<String>> = Mutex::new(None);
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    #[link(name = "winmm")]
    extern "system" {
        fn mciSendStringW(cmd: PCWSTR, ret: *mut u16, len: u32, cb: *mut core::ffi::c_void) -> u32;
    }
    pub(super) fn next_alias() -> String {
        format!("pulpit_play_{}", COUNTER.fetch_add(1, Ordering::Relaxed))
    }
    fn mci(s: &str) -> u32 {
        let w = crate::win::wide(s);
        unsafe {
            mciSendStringW(
                PCWSTR(w.as_ptr()),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
            )
        }
    }
    pub(super) fn play_audio(path: &str) -> Result<(), String> {
        if path.trim().is_empty() {
            return Ok(());
        }
        let mut prev = LAST_ALIAS.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(last) = prev.take() {
            let _ = mci(&format!("close {last}"));
        }
        let (alias, q) = (next_alias(), path.replace('"', "'"));
        let opened = mci(&format!("open \"{q}\" type mpegvideo alias {alias}")) == 0
            || mci(&format!("open \"{q}\" alias {alias}")) == 0;
        if !opened {
            let _ = mci(&format!("close {alias}"));
            return Err(format!("cannot open audio file: {path}"));
        }
        if mci(&format!("play {alias}")) != 0 {
            let _ = mci(&format!("close {alias}"));
            return Err(format!("cannot play audio file: {path}"));
        }
        *prev = Some(alias);
        Ok(())
    }
}

pub fn play_audio(path: &str) -> Result<(), String> {
    #[cfg(windows)]
    return win_play::play_audio(path);
    #[cfg(target_os = "linux")]
    return crate::linux::play::play_audio(path);
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = path;
        Err("audio playback is Windows-only".into())
    }
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn alias_empty_and_missing() {
        let (a, b) = (super::win_play::next_alias(), super::win_play::next_alias());
        assert!(a != b && a.starts_with("pulpit_play_"));
        assert!(super::play_audio("").is_ok() && super::play_audio("   ").is_ok());
        assert!(super::play_audio("Z:/definitely/not/a/file.mp3").is_err());
    }
}
