//! `torrente update`: never automatic, only when the user runs it.
//!
//! A release publishes `SHA256SUMS` (one line per binary) and `SHA256SUMS.minisig`, a minisign
//! signature whose *trusted comment* is `torrente <version>`. The update:
//! 1. downloads both over Tor (or from a configured `.i2p` mirror over I2P);
//! 2. verifies the signature with the public key built into this program (the trusted
//!    comment, and so the version, is covered by the signature);
//! 3. refuses anything that is not newer than the running version (no downgrades/replays);
//! 4. downloads the binary for this platform and checks its SHA-256 against the signed list;
//! 5. only then replaces the executable, atomically (rename), keeping the old one until it
//!    is safe to delete.

use std::fmt;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use minisign_verify::{PublicKey, Signature};
use sha2::{Digest, Sha256};

/// `owner/name` on GitHub. Replaced when the repository is published.
pub const REPOSITORY: &str = "NUXX-G/torrente";

/// minisign public key that signs releases (key id F31239790C0D0A25).
pub const RELEASE_PUBLIC_KEY: &str = "RWQlCg0MeTkS8/GRjaS3JzuPogfw3xyeatJJ+Cr8oOG8cqc3M8SflDNu";

pub const SUMS: &str = "SHA256SUMS";
pub const SIGNATURE: &str = "SHA256SUMS.minisig";
const MAX_SUMS: usize = 64 * 1024;
const MAX_SIGNATURE: usize = 4 * 1024;
pub const MAX_BINARY: usize = 200 * 1024 * 1024;
/// Bytes read from a response that is not the file (error or redirect page).
const ERROR_PAGE_ALLOWANCE: usize = 512 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u32, pub u32, pub u32);

impl Version {
    pub fn parse(s: &str) -> Option<Version> {
        let s = s.strip_prefix('v').unwrap_or(s);
        let mut it = s.split('.').map(|p| p.parse::<u32>().ok());
        let v = Version(it.next()??, it.next()??, it.next()??);
        it.next().is_none().then_some(v)
    }

    pub fn current() -> Version {
        Version::parse(env!("CARGO_PKG_VERSION")).expect("package version is x.y.z")
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// Release file for this platform (`None`: no prebuilt binary).
pub fn asset_name() -> Option<&'static str> {
    if cfg!(target_os = "macos") {
        return Some("torrente-universal-apple-darwin");
    }
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("torrente-x86_64-unknown-linux-musl"),
        ("linux", "aarch64") => Some("torrente-aarch64-unknown-linux-musl"),
        ("windows", "x86_64") => Some("torrente-x86_64-pc-windows-msvc.exe"),
        ("windows", "aarch64") => Some("torrente-aarch64-pc-windows-msvc.exe"),
        _ => None,
    }
}

/// The verified content of `SHA256SUMS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub version: Version,
    pub files: Vec<(String, [u8; 32])>,
}

impl Manifest {
    pub fn hash_of(&self, name: &str) -> Option<[u8; 32]> {
        self.files.iter().find(|(n, _)| n == name).map(|(_, h)| *h)
    }
}

/// Checks `sig` over `sums` with `public_key` (base64) and parses both.
pub fn verify_manifest(sums: &[u8], sig: &str, public_key: &str) -> Result<Manifest, String> {
    let pk = PublicKey::from_base64(public_key).map_err(|e| format!("public key: {e}"))?;
    let sig = Signature::decode(sig).map_err(|e| format!("signature: {e}"))?;
    // Prehashed (current minisign) signatures only.
    pk.verify(sums, &sig, false)
        .map_err(|_| "the signature does not match: the files were altered or not signed by the Torrente release key".to_owned())?;
    let comment = sig.trusted_comment();
    let version = comment
        .strip_prefix("torrente ")
        .and_then(|r| r.split_whitespace().next())
        .and_then(Version::parse)
        .ok_or_else(|| format!("unexpected signed comment {comment:?}"))?;
    let text = std::str::from_utf8(sums).map_err(|_| "SHA256SUMS is not text".to_owned())?;
    let mut files = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let (hash, name) = line
            .split_once(char::is_whitespace)
            .ok_or_else(|| format!("bad SHA256SUMS line {line:?}"))?;
        let name = name.trim_start().trim_start_matches('*');
        let mut h = [0u8; 32];
        hex::decode_to_slice(hash, &mut h).map_err(|_| format!("bad hash in {line:?}"))?;
        if name.is_empty() || name.contains(['/', '\\']) || name.starts_with('.') {
            return Err(format!("bad file name in {line:?}"));
        }
        files.push((name.to_owned(), h));
    }
    Ok(Manifest { version, files })
}

/// Where release files come from.
#[async_trait]
pub trait Fetcher: Send + Sync {
    async fn fetch(&self, file: &str, max: usize) -> Result<Vec<u8>, String>;
    /// For messages: "Tor (github.com/…)" or the mirror address.
    fn describe(&self) -> String;
}

/// Downloads over Tor from the GitHub release ("latest"), following redirects only to
/// GitHub's own hosts, over HTTPS.
pub struct TorFetcher {
    pub tor: torrente_tor::Tor,
    pub repository: String,
}

fn github_host(h: &str) -> bool {
    h == "github.com" || h.ends_with(".githubusercontent.com")
}

#[async_trait]
impl Fetcher for TorFetcher {
    async fn fetch(&self, file: &str, max: usize) -> Result<Vec<u8>, String> {
        let conn = crate::scanning::TorConnector(self.tor.clone());
        let mut url = format!(
            "https://github.com/{}/releases/latest/download/{file}",
            self.repository
        );
        let limits = torrente_http::Limits {
            max_header_bytes: 32 * 1024,
            max_headers: 100,
            // Error and redirect pages can be larger than a small file (GitHub's 404 page is
            // ~10 KB): read up to this much, then enforce `max` on the file itself.
            max_body: max.max(ERROR_PAGE_ALLOWANCE),
            timeout: Duration::from_secs(900),
        };
        for _ in 0..6 {
            let req = torrente_http::Request::get(url.clone());
            let resp = torrente_scan::online::https_with(&conn, &req, limits).await?;
            match resp.status {
                200 if resp.body.len() > max => {
                    return Err(format!("{file}: larger than the {max} byte limit"))
                }
                200 => return Ok(resp.body),
                301 | 302 | 303 | 307 | 308 => {
                    let loc = resp
                        .header("location")
                        .ok_or("redirect without a location")?;
                    let next = url::Url::parse(&url)
                        .and_then(|u| u.join(loc))
                        .map_err(|e| e.to_string())?;
                    if next.scheme() != "https" || !next.host_str().is_some_and(github_host) {
                        return Err(format!(
                            "refusing a redirect to {}",
                            next.host_str().unwrap_or("?")
                        ));
                    }
                    url = next.to_string();
                }
                404 => return Err(format!("{file}: not found (no release published yet?)")),
                s => return Err(format!("{file}: HTTP {s}")),
            }
        }
        Err("too many redirects".into())
    }

    fn describe(&self) -> String {
        format!("Tor → github.com/{}", self.repository)
    }
}

/// Downloads from a `.i2p` mirror (`update.i2p_mirror`) over I2P.
pub struct MirrorFetcher {
    pub web: std::sync::Arc<dyn crate::web::HostConnector>,
    pub base: String,
}

#[async_trait]
impl Fetcher for MirrorFetcher {
    async fn fetch(&self, file: &str, max: usize) -> Result<Vec<u8>, String> {
        let base = if self.base.ends_with('/') {
            self.base.clone()
        } else {
            format!("{}/", self.base)
        };
        let url = crate::web::i2p_url(&base)?
            .join(file)
            .map_err(|e| e.to_string())?;
        crate::web::get(self.web.as_ref(), url.as_str(), max)
            .await
            .map(|f| f.body)
    }

    fn describe(&self) -> String {
        format!("I2P → {}", self.base)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Check {
    UpToDate(Version),
    Available {
        version: Version,
        asset: String,
        sha256: [u8; 32],
    },
}

/// Downloads and verifies the signed list; tells whether a newer build exists here.
pub async fn check(f: &dyn Fetcher, public_key: &str, current: Version) -> Result<Check, String> {
    let sig = f.fetch(SIGNATURE, MAX_SIGNATURE).await?;
    let sums = f.fetch(SUMS, MAX_SUMS).await?;
    let sig = String::from_utf8(sig).map_err(|_| "the signature is not text".to_owned())?;
    let m = verify_manifest(&sums, &sig, public_key)?;
    if m.version <= current {
        return Ok(Check::UpToDate(m.version));
    }
    let asset = asset_name().ok_or("there is no prebuilt binary for this platform")?;
    let sha256 = m.hash_of(asset).ok_or_else(|| {
        format!(
            "release {} has no build for this platform ({asset})",
            m.version
        )
    })?;
    Ok(Check::Available {
        version: m.version,
        asset: asset.to_owned(),
        sha256,
    })
}

/// Downloads `asset` and checks it against the signed hash.
pub async fn download(f: &dyn Fetcher, asset: &str, sha256: &[u8; 32]) -> Result<Vec<u8>, String> {
    let bytes = f.fetch(asset, MAX_BINARY).await?;
    let got: [u8; 32] = Sha256::digest(&bytes).into();
    if &got != sha256 {
        return Err("the download does not match the signed SHA-256: refusing it".into());
    }
    Ok(bytes)
}

/// Package manager that owns `exe`, if any (then it should do the update).
pub fn managed_by(exe: &Path) -> Option<&'static str> {
    let p = exe.to_string_lossy().replace('\\', "/").to_lowercase();
    [
        ("/cellar/", "Homebrew (brew upgrade torrente)"),
        ("/homebrew/", "Homebrew (brew upgrade torrente)"),
        ("/linuxbrew/", "Homebrew (brew upgrade torrente)"),
        ("/scoop/", "Scoop (scoop update torrente)"),
        ("/winget/", "winget (winget upgrade torrente)"),
        ("/.cargo/bin/", "cargo (run cargo install again)"),
        ("/usr/bin/", "your system package manager"),
        ("/nix/store/", "Nix"),
    ]
    .iter()
    .find(|(k, _)| p.contains(k))
    .map(|(_, v)| *v)
}

fn old_path(exe: &Path) -> PathBuf {
    let name = exe
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("torrente");
    exe.with_file_name(format!(".{name}.old"))
}

/// Replaces `exe` with `bytes`: written next to it, flushed, then renamed into place. On
/// Windows a running executable cannot be overwritten but can be renamed, so the old one is
/// moved aside first (and deleted on a later start by [`cleanup`]).
pub fn replace_executable(exe: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = exe
        .parent()
        .ok_or_else(|| io::Error::other("executable has no folder"))?;
    let tmp = dir.join(".torrente-update.tmp");
    let _ = std::fs::remove_file(&tmp);
    {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
    }
    let result = if cfg!(windows) {
        let old = old_path(exe);
        let _ = std::fs::remove_file(&old);
        std::fs::rename(exe, &old).and_then(|_| {
            std::fs::rename(&tmp, exe).inspect_err(|_| {
                let _ = std::fs::rename(&old, exe);
            })
        })
    } else {
        std::fs::rename(&tmp, exe)
    };
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Deletes the executable left aside by a previous update (Windows).
pub fn cleanup(exe: &Path) {
    let _ = std::fs::remove_file(old_path(exe));
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIX: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/update/");

    fn fix(name: &str) -> Vec<u8> {
        std::fs::read(format!("{FIX}{name}")).unwrap()
    }

    fn test_key() -> String {
        String::from_utf8(fix("test.pub"))
            .unwrap()
            .lines()
            .nth(1)
            .unwrap()
            .to_owned()
    }

    struct Files(Vec<(&'static str, Vec<u8>)>);

    #[async_trait]
    impl Fetcher for Files {
        async fn fetch(&self, file: &str, max: usize) -> Result<Vec<u8>, String> {
            let b = self
                .0
                .iter()
                .find(|(n, _)| *n == file)
                .map(|(_, b)| b.clone())
                .ok_or("not found")?;
            if b.len() > max {
                return Err("too big".into());
            }
            Ok(b)
        }
        fn describe(&self) -> String {
            "test".into()
        }
    }

    #[test]
    fn versions() {
        assert_eq!(Version::parse("1.2.3"), Some(Version(1, 2, 3)));
        assert_eq!(Version::parse("v0.10.0"), Some(Version(0, 10, 0)));
        assert!(Version::parse("1.2").is_none() && Version::parse("1.2.3.4").is_none());
        assert!(Version::parse("1.2.x").is_none());
        assert!(Version(0, 10, 0) > Version(0, 9, 9));
        assert_eq!(Version::current().to_string(), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn signed_manifest() {
        let sums = fix("SHA256SUMS");
        let sig = String::from_utf8(fix("SHA256SUMS.minisig")).unwrap();
        let m = verify_manifest(&sums, &sig, &test_key()).unwrap();
        assert_eq!(m.version, Version(9, 9, 9));
        assert_eq!(m.files.len(), 4);
        // Any change to the list breaks the signature.
        let mut bad = sums.clone();
        bad[0] ^= 1;
        assert!(verify_manifest(&bad, &sig, &test_key()).is_err());
        // The real release key did not sign the test files.
        assert!(verify_manifest(&sums, &sig, RELEASE_PUBLIC_KEY).is_err());
        // A version must be in the signed comment.
        let nc = String::from_utf8(fix("nocomment.minisig")).unwrap();
        assert!(verify_manifest(&sums, &nc, &test_key()).is_err());
        // Editing the trusted comment breaks the signature too.
        let forged = sig.replace("torrente 9.9.9", "torrente 9.9.8");
        assert!(verify_manifest(&sums, &forged, &test_key()).is_err());
    }

    #[tokio::test]
    async fn check_and_download() {
        let files = Files(vec![
            (SUMS, fix("SHA256SUMS")),
            (SIGNATURE, fix("SHA256SUMS.minisig")),
            ("torrente-x86_64-unknown-linux-musl", fix("payload.bin")),
            ("torrente-x86_64-pc-windows-msvc.exe", fix("payload.bin")),
            ("torrente-universal-apple-darwin", fix("payload.bin")),
            ("torrente-aarch64-unknown-linux-musl", b"tampered".to_vec()),
        ]);
        let key = test_key();
        // Same or newer locally: nothing to do.
        assert_eq!(
            check(&files, &key, Version(9, 9, 9)).await.unwrap(),
            Check::UpToDate(Version(9, 9, 9))
        );
        let Check::Available {
            version,
            asset,
            sha256,
        } = check(&files, &key, Version(0, 1, 0)).await.unwrap()
        else {
            panic!("expected an update");
        };
        assert_eq!(version, Version(9, 9, 9));
        let r = download(&files, &asset, &sha256).await;
        if asset == "torrente-aarch64-unknown-linux-musl" {
            assert!(r.is_err());
        } else {
            assert_eq!(r.unwrap(), fix("payload.bin"));
        }
        // A tampered binary is refused.
        assert!(
            download(&files, "torrente-aarch64-unknown-linux-musl", &sha256)
                .await
                .is_err()
        );
        // An older signed release (replay) is not offered.
        let old = Files(vec![
            (SUMS, fix("SHA256SUMS")),
            (SIGNATURE, fix("old.minisig")),
        ]);
        assert_eq!(
            check(&old, &key, Version(0, 1, 0)).await.unwrap(),
            Check::UpToDate(Version(0, 0, 1))
        );
    }

    #[test]
    fn replaces_atomically_and_detects_package_managers() {
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join(if cfg!(windows) {
            "torrente.exe"
        } else {
            "torrente"
        });
        std::fs::write(&exe, b"old").unwrap();
        replace_executable(&exe, b"new").unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"new");
        assert!(!d.path().join(".torrente-update.tmp").exists());
        cleanup(&exe);
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
        assert!(managed_by(Path::new(
            "/opt/homebrew/Cellar/torrente/0.1.0/bin/torrente"
        ))
        .is_some());
        assert!(managed_by(Path::new(
            "C:\\Users\\a\\scoop\\apps\\torrente\\torrente.exe"
        ))
        .is_some());
        assert!(managed_by(Path::new("/home/a/.local/bin/torrente")).is_none());
        assert!(
            !github_host("github.com.evil.example") && github_host("objects.githubusercontent.com")
        );
    }
}
