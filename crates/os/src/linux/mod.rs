//! Linux desktop-tool runner (`LC_ALL=C`, bounded timeout, non-blocking pipe drain).

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::{OsError, Result};

pub(crate) mod capture;
pub(crate) mod clipboard;
pub(crate) mod media;
pub(crate) mod play;
pub(crate) mod speaker;

pub(crate) const TOOL_TIMEOUT: Duration = Duration::from_secs(3);
const WAIT_TICK: Duration = Duration::from_millis(20);
const DRAIN_TIMEOUT: Duration = Duration::from_millis(500);

pub(crate) fn run_tool(
    missing: &'static str,
    program: &str,
    args: &[&str],
    stdin: Option<&[u8]>,
    timeout: Duration,
) -> Result<Vec<u8>> {
    run_tool_inner(missing, program, args, stdin, timeout, false)
}

/// [`run_tool`] with stdout/stderr redirected to `/dev/null` for daemonizing tools (`wl-copy`, `xclip -i`).
pub(crate) fn run_tool_detached_output(
    missing: &'static str,
    program: &str,
    args: &[&str],
    stdin: Option<&[u8]>,
    timeout: Duration,
) -> Result<Vec<u8>> {
    run_tool_inner(missing, program, args, stdin, timeout, true)
}

fn spawn_pipe_reader(mut pipe: impl Read + Send + 'static) -> mpsc::Receiver<Option<Vec<u8>>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        while let Ok(n @ 1..) = pipe.read(&mut buf) {
            if tx.send(Some(buf[..n].to_vec())).is_err() {
                break;
            }
        }
        let _ = tx.send(None);
    });
    rx
}

fn run_tool_inner(
    missing: &'static str,
    program: &str,
    args: &[&str],
    stdin: Option<&[u8]>,
    timeout: Duration,
    discard_output: bool,
) -> Result<Vec<u8>> {
    let out_io = || {
        if discard_output {
            Stdio::null()
        } else {
            Stdio::piped()
        }
    };
    let mut child = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(out_io())
        .stderr(out_io())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => OsError::Unsupported(missing),
            _ => OsError::Failed(format!("{program}: {e}")),
        })?;

    let stdout_rx = child.stdout.take().map(spawn_pipe_reader);
    let stderr_rx = child.stderr.take().map(spawn_pipe_reader);
    if let Some(mut pipe) = child.stdin.take() {
        let _ = pipe.write_all(stdin.unwrap_or_default());
    }

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let (stdout, stderr) = (
                    recv_drained(stdout_rx.as_ref()),
                    recv_drained(stderr_rx.as_ref()),
                );
                if status.success() {
                    return Ok(stdout);
                }
                let msg = String::from_utf8_lossy(&stderr).trim().to_string();
                let msg = if msg.is_empty() {
                    format!("exit status {status}")
                } else {
                    msg
                };
                let msg: String = msg.chars().take(200).collect();
                return Err(OsError::Failed(format!("{program}: {msg}")));
            }
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(OsError::Failed(format!("{program} timed out")));
            }
            Ok(None) => std::thread::sleep(WAIT_TICK),
            Err(e) => return Err(OsError::Failed(format!("{program}: {e}"))),
        }
    }
}

fn recv_drained(rx: Option<&mpsc::Receiver<Option<Vec<u8>>>>) -> Vec<u8> {
    let Some(rx) = rx else {
        return Vec::new();
    };
    let (mut out, deadline) = (Vec::new(), Instant::now() + DRAIN_TIMEOUT);
    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            break;
        }
        match rx.recv_timeout(rem) {
            Ok(Some(chunk)) => out.extend_from_slice(&chunk),
            Ok(None) | Err(_) => break,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    const NO_SH: &str = "test: sh not found";

    #[test]
    fn run_tool_stdout_stdin_errors_timeout_and_daemons() {
        assert_eq!(
            run_tool(NO_SH, "sh", &["-c", "printf hi"], None, TOOL_TIMEOUT).unwrap(),
            b"hi"
        );
        assert_eq!(
            run_tool(
                NO_SH,
                "sh",
                &["-c", "cat"],
                Some("pulpit 四".as_bytes()),
                TOOL_TIMEOUT
            )
            .unwrap(),
            "pulpit 四".as_bytes()
        );
        let miss = run_tool(
            "test: missing",
            "pulpit-missing-tool-037",
            &[],
            None,
            TOOL_TIMEOUT,
        )
        .unwrap_err();
        assert!(matches!(miss, OsError::Unsupported("test: missing")));

        let fail = run_tool(
            NO_SH,
            "sh",
            &["-c", "echo boom >&2; exit 3"],
            None,
            TOOL_TIMEOUT,
        )
        .unwrap_err();
        assert!(matches!(fail, OsError::Failed(m) if m.contains("boom")));

        let t0 = Instant::now();
        let to = run_tool(
            NO_SH,
            "sh",
            &["-c", "sleep 5"],
            None,
            Duration::from_millis(100),
        )
        .unwrap_err();
        assert!(to.to_string().contains("timed out") && t0.elapsed() < Duration::from_secs(2));

        let t1 = Instant::now();
        let out = run_tool(
            NO_SH,
            "sh",
            &["-c", "sleep 4 & echo hi"],
            None,
            TOOL_TIMEOUT,
        )
        .unwrap();
        assert_eq!(String::from_utf8_lossy(&out).trim(), "hi");
        assert!(t1.elapsed() < Duration::from_secs(2));

        let t2 = Instant::now();
        run_tool_detached_output(
            NO_SH,
            "sh",
            &["-c", "sleep 4 & echo hi"],
            None,
            TOOL_TIMEOUT,
        )
        .unwrap();
        assert!(t2.elapsed() < Duration::from_secs(1));
    }
}
