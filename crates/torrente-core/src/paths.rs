//! Standard per-OS locations (crate `directories`).

use std::path::{Path, PathBuf};

/// All directories Torrente uses.
#[derive(Debug, Clone)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
}

impl Paths {
    /// Standard locations, or `TORRENTE_HOME` (everything under one folder) if set.
    pub fn discover() -> Option<Paths> {
        if let Some(home) = std::env::var_os("TORRENTE_HOME") {
            return Some(Paths::under(Path::new(&home)));
        }
        let dirs = directories::ProjectDirs::from("org", "Torrente", "torrente")?;
        Some(Paths {
            config_dir: dirs.config_dir().to_path_buf(),
            data_dir: dirs.data_dir().to_path_buf(),
            cache_dir: dirs.cache_dir().to_path_buf(),
        })
    }

    /// Everything under a single root (portable mode and tests).
    pub fn under(root: &Path) -> Paths {
        Paths {
            config_dir: root.join("config"),
            data_dir: root.join("data"),
            cache_dir: root.join("cache"),
        }
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }
    pub fn state_db(&self) -> PathBuf {
        self.data_dir.join("state.redb")
    }
    /// Salt, Argon2 parameters and check value of the state encryption (no secret).
    pub fn state_key(&self) -> PathBuf {
        self.data_dir.join("state.key")
    }
    pub fn router_dir(&self) -> PathBuf {
        self.data_dir.join("i2pd")
    }
    pub fn tor_dir(&self) -> PathBuf {
        self.data_dir.join("tor")
    }
    pub fn torrents_dir(&self) -> PathBuf {
        self.data_dir.join("torrents")
    }
    pub fn default_quarantine(&self) -> PathBuf {
        self.data_dir.join("quarantine")
    }
    pub fn log_file(&self) -> PathBuf {
        self.data_dir.join("torrente.log")
    }
    pub fn ipc_file(&self) -> PathBuf {
        self.data_dir.join("daemon.json")
    }

    /// Default final download folder: `~/Downloads/Torrente`.
    pub fn default_download_dir() -> PathBuf {
        directories::UserDirs::new()
            .and_then(|u| u.download_dir().map(Path::to_path_buf))
            .or_else(|| directories::BaseDirs::new().map(|b| b.home_dir().join("Downloads")))
            .unwrap_or_else(|| PathBuf::from("Downloads"))
            .join("Torrente")
    }
}
