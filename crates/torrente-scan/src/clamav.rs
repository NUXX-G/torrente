//! Local ClamAV: the clamd daemon (INSTREAM over its socket) when it runs, otherwise the
//! `clamscan` command. No network: clamd is only contacted on a local socket / loopback.

use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::{Hashes, ScanEngine, Verdict};

const CHUNK: usize = 64 * 1024;
const TIMEOUT: Duration = Duration::from_secs(600);

/// How to reach ClamAV.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClamAccess {
    #[cfg(unix)]
    Socket(PathBuf),
    /// clamd on loopback TCP (Windows default: 127.0.0.1:3310).
    Tcp(std::net::SocketAddr),
    /// `clamscan` binary (slow: loads the signatures for every file).
    Command(PathBuf),
}

pub struct ClamAv {
    access: ClamAccess,
}

impl ClamAv {
    pub fn new(access: ClamAccess) -> ClamAv {
        ClamAv { access }
    }

    /// Finds a running clamd (on a trusted Unix socket) or an installed clamscan.
    ///
    /// clamd over loopback TCP is never auto-detected: any local user could listen on that
    /// port, answer "OK" for everything and receive the files. Use [`ClamAccess::Tcp`] only
    /// when the user configured it (`scan.clamd_tcp`).
    pub async fn detect() -> Option<ClamAv> {
        #[cfg(unix)]
        for s in [
            "/var/run/clamav/clamd.ctl",
            "/run/clamav/clamd.ctl",
            "/var/run/clamd.scan/clamd.sock",
            "/run/clamd.scan/clamd.sock",
            "/opt/homebrew/var/run/clamav/clamd.sock",
            "/usr/local/var/run/clamav/clamd.sock",
        ] {
            let p = PathBuf::from(s);
            if p.exists() && trusted_socket(&p) && ping_unix(&p).await {
                return Some(ClamAv::new(ClamAccess::Socket(p)));
            }
        }
        find_clamscan().map(|p| ClamAv::new(ClamAccess::Command(p)))
    }

    /// Whether clamd answers (or clamscan exists). Used by `torrente doctor`.
    pub async fn reachable(&self) -> bool {
        match &self.access {
            #[cfg(unix)]
            ClamAccess::Socket(p) => ping_unix(p).await,
            ClamAccess::Tcp(a) => match tokio::net::TcpStream::connect(a).await {
                Ok(mut s) => ping(&mut s).await,
                Err(_) => false,
            },
            ClamAccess::Command(p) => p.is_file(),
        }
    }

    pub fn access(&self) -> &ClamAccess {
        &self.access
    }
}

/// Where to install ClamAV, per system (shown by `doctor` and the interface).
pub fn install_hint() -> &'static str {
    if cfg!(target_os = "windows") {
        "Install ClamAV from https://www.clamav.net/downloads, run freshclam, then start clamd (or keep clamscan.exe in the PATH)."
    } else if cfg!(target_os = "macos") {
        "Install ClamAV with `brew install clamav`, run `freshclam`, then start clamd."
    } else {
        "Install ClamAV with your package manager (e.g. `sudo apt install clamav-daemon` or `sudo dnf install clamav clamd`), then `sudo freshclam`."
    }
}

fn find_clamscan() -> Option<PathBuf> {
    let exe = if cfg!(windows) {
        "clamscan.exe"
    } else {
        "clamscan"
    };
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    if cfg!(windows) {
        dirs.push(PathBuf::from(r"C:\Program Files\ClamAV"));
    }
    dirs.into_iter().map(|d| d.join(exe)).find(|p| p.is_file())
}

/// A socket we may trust: its directory is not writable by everyone (so nobody else could
/// have planted it) and it belongs to root or to the directory's owner (the clamav user).
#[cfg(unix)]
fn trusted_socket(p: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let (Ok(sock), Some(Ok(dir))) = (
        std::fs::symlink_metadata(p),
        p.parent().map(std::fs::metadata),
    ) else {
        return false;
    };
    dir.mode() & 0o002 == 0 && (sock.uid() == 0 || sock.uid() == dir.uid())
}

async fn ping<S: AsyncRead + AsyncWrite + Unpin>(s: &mut S) -> bool {
    let fut = async {
        s.write_all(b"zPING\0").await.ok()?;
        let mut buf = [0u8; 16];
        let n = s.read(&mut buf).await.ok()?;
        Some(buf[..n].starts_with(b"PONG"))
    };
    matches!(
        tokio::time::timeout(Duration::from_secs(3), fut).await,
        Ok(Some(true))
    )
}

#[cfg(unix)]
async fn ping_unix(p: &Path) -> bool {
    match tokio::net::UnixStream::connect(p).await {
        Ok(mut s) => ping(&mut s).await,
        Err(_) => false,
    }
}

/// Streams a file to clamd with INSTREAM and parses the reply.
pub async fn instream<S: AsyncRead + AsyncWrite + Unpin>(s: &mut S, path: &Path) -> Verdict {
    let fut = async {
        let mut f = tokio::fs::File::open(path).await?;
        s.write_all(b"zINSTREAM\0").await?;
        let mut buf = vec![0u8; CHUNK];
        loop {
            let n = f.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            s.write_all(&(n as u32).to_be_bytes()).await?;
            s.write_all(&buf[..n]).await?;
        }
        s.write_all(&0u32.to_be_bytes()).await?;
        let mut reply = Vec::new();
        let mut chunk = [0u8; 512];
        loop {
            let n = s.read(&mut chunk).await?;
            if n == 0 || reply.len() > 4096 {
                break;
            }
            reply.extend_from_slice(&chunk[..n]);
            if reply.contains(&0) {
                break;
            }
        }
        Ok::<_, std::io::Error>(
            String::from_utf8_lossy(&reply)
                .trim_end_matches('\0')
                .trim()
                .to_owned(),
        )
    };
    match tokio::time::timeout(TIMEOUT, fut).await {
        Err(_) => Verdict::Error("ClamAV timed out".into()),
        Ok(Err(e)) => Verdict::Error(format!("ClamAV: {e}")),
        Ok(Ok(r)) => parse_reply(&r),
    }
}

/// `stream: OK`, `stream: <Signature> FOUND`, or `... ERROR`.
///
/// Content beyond ClamAV's size limits is not analysed: that is UNKNOWN, never CLEAN
/// (`Heuristics.Limits.Exceeded` with `--alert-exceeds-max`, or clamd's stream limit).
pub fn parse_reply(r: &str) -> Verdict {
    let r = r.trim();
    // clamd's own stream-limit reply, matched exactly.
    if r == "INSTREAM size limit exceeded. ERROR" {
        return Verdict::Unknown;
    }
    // Only what follows the *last* separator is ClamAV's: the part before it may be a file
    // path, which the torrent chose and could contain anything.
    let body = r.rsplit_once(": ").map(|(_, b)| b).unwrap_or(r);
    if body == "OK" {
        Verdict::Clean
    } else if let Some(sig) = body.strip_suffix(" FOUND") {
        if sig.starts_with("Heuristics.Limits.Exceeded") {
            Verdict::Unknown
        } else {
            Verdict::Malicious(sig.chars().take(120).collect())
        }
    } else {
        Verdict::Error(format!(
            "ClamAV: {}",
            body.chars().take(120).collect::<String>()
        ))
    }
}

/// clamscan output for one file: any real detection wins over "too big to analyse".
fn parse_clamscan(stdout: &str) -> Verdict {
    let mut unknown = false;
    for line in stdout.lines().filter(|l| l.trim_end().ends_with(" FOUND")) {
        match parse_reply(line) {
            v @ Verdict::Malicious(_) => return v,
            Verdict::Unknown => unknown = true,
            _ => {}
        }
    }
    if unknown {
        Verdict::Unknown
    } else {
        // Exit code 1 means "virus found" even if we could not read the name.
        Verdict::Malicious("ClamAV detection".into())
    }
}

#[async_trait]
impl ScanEngine for ClamAv {
    fn id(&self) -> &'static str {
        "clamav"
    }
    fn local(&self) -> bool {
        true
    }
    async fn scan(&self, path: &Path, _hashes: &Hashes) -> Verdict {
        match &self.access {
            #[cfg(unix)]
            ClamAccess::Socket(p) => match tokio::net::UnixStream::connect(p).await {
                Ok(mut s) => instream(&mut s, path).await,
                Err(e) => Verdict::Error(format!("clamd: {e}")),
            },
            ClamAccess::Tcp(a) => match tokio::net::TcpStream::connect(a).await {
                Ok(mut s) => instream(&mut s, path).await,
                Err(e) => Verdict::Error(format!("clamd: {e}")),
            },
            ClamAccess::Command(exe) => {
                let out = tokio::time::timeout(
                    TIMEOUT,
                    tokio::process::Command::new(exe)
                        .arg("--no-summary")
                        .arg("--stdout")
                        // Report (instead of silently skipping) what exceeds the limits.
                        .arg("--alert-exceeds-max=yes")
                        .arg("--")
                        .arg(path)
                        .kill_on_drop(true)
                        .output(),
                )
                .await;
                match out {
                    Err(_) => Verdict::Error("clamscan timed out".into()),
                    Ok(Err(e)) => Verdict::Error(format!("clamscan: {e}")),
                    Ok(Ok(o)) => match o.status.code() {
                        Some(0) => Verdict::Clean,
                        Some(1) => parse_clamscan(&String::from_utf8_lossy(&o.stdout)),
                        _ => Verdict::Error(format!(
                            "clamscan: {}",
                            String::from_utf8_lossy(&o.stderr)
                                .chars()
                                .take(120)
                                .collect::<String>()
                        )),
                    },
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn replies() {
        assert_eq!(parse_reply("stream: OK"), Verdict::Clean);
        assert_eq!(
            parse_reply("stream: Win.Test.EICAR_HDB-1 FOUND"),
            Verdict::Malicious("Win.Test.EICAR_HDB-1".into())
        );
        // Too big to analyse: unknown, not clean, not an error.
        assert_eq!(
            parse_reply("INSTREAM size limit exceeded. ERROR"),
            Verdict::Unknown
        );
        assert_eq!(
            parse_reply("/x/film.mkv: Heuristics.Limits.Exceeded.MaxFileSize FOUND"),
            Verdict::Unknown
        );
        // A path chosen by the torrent cannot downgrade a detection.
        assert_eq!(
            parse_reply("/q/Limits.Exceeded size limit exceeded: Win.Trojan.X FOUND"),
            Verdict::Malicious("Win.Trojan.X".into())
        );
        assert_eq!(
            parse_reply("/q/a: b: Heuristics.Limits.Exceeded.MaxScanSize FOUND"),
            Verdict::Unknown
        );
        assert_eq!(
            parse_clamscan(
                "/q/x: Heuristics.Limits.Exceeded.MaxFileSize FOUND
/q/x: Win.Trojan.Y FOUND
"
            ),
            Verdict::Malicious("Win.Trojan.Y".into())
        );
        assert_eq!(
            parse_clamscan(
                "/q/x: Heuristics.Limits.Exceeded.MaxFileSize FOUND
"
            ),
            Verdict::Unknown
        );
        assert!(matches!(
            parse_reply("stream: Can't allocate memory ERROR"),
            Verdict::Error(_)
        ));
    }

    /// A fake clamd that flags any stream containing "BAD".
    async fn fake_clamd() -> std::net::SocketAddr {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                tokio::spawn(async move {
                    let mut cmd = [0u8; 10];
                    s.read_exact(&mut cmd).await.unwrap();
                    assert_eq!(&cmd, b"zINSTREAM\0");
                    let mut data = Vec::new();
                    loop {
                        let mut len = [0u8; 4];
                        s.read_exact(&mut len).await.unwrap();
                        let n = u32::from_be_bytes(len) as usize;
                        if n == 0 {
                            break;
                        }
                        let mut chunk = vec![0u8; n];
                        s.read_exact(&mut chunk).await.unwrap();
                        data.extend(chunk);
                    }
                    let reply: &[u8] = if data.windows(3).any(|w| w == b"BAD") {
                        b"stream: Test.Signature FOUND\0"
                    } else {
                        b"stream: OK\0"
                    };
                    s.write_all(reply).await.unwrap();
                });
            }
        });
        addr
    }

    #[tokio::test]
    async fn instream_protocol() {
        let addr = fake_clamd().await;
        let d = tempfile::tempdir().unwrap();
        let good = d.path().join("good");
        std::fs::write(&good, vec![7u8; 200_000]).unwrap();
        let bad = d.path().join("bad");
        let mut data = vec![1u8; 150_000];
        data.extend_from_slice(b"BAD");
        std::fs::write(&bad, data).unwrap();
        let clam = ClamAv::new(ClamAccess::Tcp(addr));
        let h = crate::hash::hash_file(&good).unwrap().0;
        assert_eq!(clam.scan(&good, &h).await, Verdict::Clean);
        assert_eq!(
            clam.scan(&bad, &h).await,
            Verdict::Malicious("Test.Signature".into())
        );
        // Nothing listening: an error, never "clean".
        let dead = ClamAv::new(ClamAccess::Tcp("127.0.0.1:1".parse().unwrap()));
        assert!(matches!(dead.scan(&good, &h).await, Verdict::Error(_)));
    }
}
