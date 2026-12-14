//! Local audio playback via `pw-play`, `paplay`, or `aplay` (restarts active clip).

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

static LAST: Mutex<Option<Child>> = Mutex::new(None);
const PLAYERS: [&str; 3] = ["pw-play", "paplay", "aplay"];

pub(crate) fn play_audio(path: &str) -> Result<(), String> {
    if path.trim().is_empty() {
        return Ok(());
    }
    let path_var = std::env::var_os("PATH");
    let player = path_var
        .as_deref()
        .and_then(|pv| PLAYERS.iter().find_map(|n| lookup_in_path(n, pv)))
        .ok_or_else(|| "no audio player found (pw-play, paplay, aplay)".to_string())?;
    let mut last = LAST.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(mut child) = last.take() {
        if child.try_wait().ok().flatten().is_none() {
            let _ = child.kill();
        }
        let _ = child.wait();
    }
    let child = Command::new(&player)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("spawn {}: {e}", player.display()))?;
    *last = Some(child);
    Ok(())
}

pub(crate) fn lookup_in_path(program: &str, path_var: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(path_var)
        .map(|d| d.join(program))
        .find(|p| is_executable_file(p))
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn path_lookup_and_empty_noop() {
        let dir = tempfile::tempdir().unwrap();
        let make = |name, mode| {
            let p = dir.path().join(name);
            std::fs::write(&p, b"#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
            p
        };
        let exe = make("paplay", 0o755);
        let _non_exec = make("pw-play", 0o644);
        let pv = std::env::join_paths([dir.path(), Path::new("/nonexistent")]).unwrap();
        assert_eq!(lookup_in_path("paplay", &pv), Some(exe));
        assert_eq!(lookup_in_path("pw-play", &pv), None);
        assert_eq!(lookup_in_path("nothing", &pv), None);
        assert!(play_audio("").is_ok() && play_audio("   ").is_ok());
    }
}
