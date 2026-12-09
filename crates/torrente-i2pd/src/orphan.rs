//! Nothing of Torrente may outlive it. The bundled router is a child process: it stops with
//! Torrente, but a hard kill (or a crash) gives Torrente no chance to stop it. Its process
//! id is therefore written next to its data; on the next start a router left over from an
//! earlier run is stopped before a new one starts.
//!
//! A process is only stopped when its command line names this router's own data
//! directory, so a reused process id never hits an unrelated program.

use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::process::Command;

const RECORD: &str = "torrente-router.pid";

fn record(data_dir: &Path) -> PathBuf {
    data_dir.join(RECORD)
}

/// Notes the running router's process id.
pub fn remember(data_dir: &Path, pid: u32) {
    let _ = std::fs::write(record(data_dir), pid.to_string());
}

/// Forgets it (the router was stopped properly).
pub fn forget(data_dir: &Path) {
    let _ = std::fs::remove_file(record(data_dir));
}

/// Stops a router left running by an earlier Torrente that could not stop it. Returns
/// `true` if one was found and stopped.
pub async fn stop_leftover(data_dir: &Path) -> bool {
    let Some(pid) = std::fs::read_to_string(record(data_dir))
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
    else {
        return false;
    };
    let ours = command_line(pid)
        .await
        .is_some_and(|c| names_dir(&c, data_dir));
    if !ours {
        // Gone, or the id now belongs to something else: leave it alone.
        forget(data_dir);
        return false;
    }
    tracing::warn!(
        pid,
        "stopping an I2P router left running by an earlier Torrente"
    );
    terminate(pid).await;
    for _ in 0..50 {
        if command_line(pid)
            .await
            .is_none_or(|c| !names_dir(&c, data_dir))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    forget(data_dir);
    true
}

/// Whether a command line names `dir` (as `--datadir=…`).
fn names_dir(cmdline: &str, dir: &Path) -> bool {
    let d = dir.display().to_string();
    let norm = |s: &str| s.replace('\\', "/").to_lowercase();
    if cfg!(windows) {
        norm(cmdline).contains(&format!("--datadir={}", norm(&d)))
    } else {
        cmdline.contains(&format!("--datadir={d}"))
    }
}

#[cfg(target_os = "linux")]
async fn command_line(pid: u32) -> Option<String> {
    let raw = tokio::fs::read(format!("/proc/{pid}/cmdline")).await.ok()?;
    Some(
        raw.split(|b| *b == 0)
            .map(String::from_utf8_lossy)
            .collect::<Vec<_>>()
            .join(" "),
    )
}

#[cfg(all(unix, not(target_os = "linux")))]
async fn command_line(pid: u32) -> Option<String> {
    let out = Command::new("ps")
        .args(["-ww", "-p", &pid.to_string(), "-o", "command="])
        .output()
        .await
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && !s.is_empty()).then_some(s)
}

#[cfg(windows)]
async fn command_line(pid: u32) -> Option<String> {
    use std::process::Stdio;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!("(Get-CimInstance Win32_Process -Filter 'ProcessId={pid}').CommandLine"),
        ])
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .await
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!s.is_empty()).then_some(s)
}

#[cfg(unix)]
async fn terminate(pid: u32) {
    let _ = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let _ = Command::new("kill")
        .args(["-KILL", &pid.to_string()])
        .status()
        .await;
}

#[cfg(windows)]
async fn terminate(pid: u32) {
    use std::process::Stdio;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_only_its_own_data_dir() {
        let dir = if cfg!(windows) {
            PathBuf::from(r"C:\Users\x\AppData\Local\torrente\i2pd")
        } else {
            PathBuf::from("/home/x/.local/share/torrente/i2pd")
        };
        let line = format!("i2pd --datadir={} --conf=x", dir.display());
        assert!(names_dir(&line, &dir));
        assert!(!names_dir("i2pd --datadir=/var/lib/i2pd", &dir));
        assert!(!names_dir("notepad.exe", &dir));
    }

    #[tokio::test]
    async fn a_record_of_an_unrelated_process_is_dropped() {
        let d = tempfile::tempdir().unwrap();
        // Our own process: alive, but its command line does not name the directory.
        remember(d.path(), std::process::id());
        assert!(!stop_leftover(d.path()).await);
        assert!(!record(d.path()).exists());
        // Nothing recorded: nothing to do.
        assert!(!stop_leftover(d.path()).await);
    }
}
