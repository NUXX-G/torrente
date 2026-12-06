//! File helpers with restrictive permissions for configuration, state and keys.

use std::io::Write;
use std::path::Path;

/// Creates a directory (and parents) readable only by the current user on Unix.
pub fn create_private_dir(p: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(p)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Atomically writes a file with mode 0600 on Unix (write to a temp file, then rename).
pub fn write_private(p: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = p.parent() {
        create_private_dir(parent)?;
    }
    let tmp = p.with_extension("tmp~");
    {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_private_roundtrip() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a/b/c.toml");
        write_private(&p, b"x = 1").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"x = 1");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }
}
