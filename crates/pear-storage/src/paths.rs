use std::fs;
use std::path::{Path, PathBuf};

use directories::ProjectDirs;

use crate::error::{StorageError, StorageResult};

/// Platform-specific filename of the `rustypipe-botguard` sidecar binary.
#[cfg(target_os = "windows")]
pub const BOTGUARD_BIN_NAME: &str = "rustypipe-botguard.exe";

/// Platform-specific filename of the `rustypipe-botguard` sidecar binary.
#[cfg(not(target_os = "windows"))]
pub const BOTGUARD_BIN_NAME: &str = "rustypipe-botguard";

/// Cross-platform data, config, and cache directories for `pear-rs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
}

impl AppPaths {
    /// Resolves standard OS directories (AppData / XDG / Application Support).
    pub fn resolve() -> StorageResult<Self> {
        let dirs = ProjectDirs::from("org", "pear-rs", "pear-rs")
            .ok_or(StorageError::UnavailableDirectory)?;
        Ok(Self {
            config_dir: dirs.config_dir().to_path_buf(),
            data_dir: dirs.data_local_dir().to_path_buf(),
            cache_dir: dirs.cache_dir().to_path_buf(),
        })
    }

    /// Creates all paths under a single root directory (portable mode or tests).
    #[must_use]
    pub fn from_root(root: impl AsRef<Path>) -> Self {
        let base = root.as_ref();
        Self {
            config_dir: base.join("config"),
            data_dir: base.join("data"),
            cache_dir: base.join("cache"),
        }
    }

    /// Creates all required directories on disk if they do not exist yet.
    pub fn ensure_dirs(&self) -> StorageResult<()> {
        fs::create_dir_all(&self.config_dir)?;
        fs::create_dir_all(&self.data_dir)?;
        fs::create_dir_all(self.cover_cache_dir())?;
        Ok(())
    }

    /// Path to the main SQLite database.
    #[must_use]
    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("pear.db")
    }

    /// Disk cover art cache directory.
    #[must_use]
    pub fn cover_cache_dir(&self) -> PathBuf {
        self.cache_dir.join("covers")
    }

    /// Path to the main `config.toml` configuration file.
    #[must_use]
    pub fn config_file_path(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    /// Directory for optional sidecar binaries inside the local data directory.
    #[must_use]
    pub fn botguard_bin_dir(&self) -> PathBuf {
        self.data_dir.join("bin")
    }

    /// Expected path to the `rustypipe-botguard` sidecar binary inside the data directory.
    #[must_use]
    pub fn botguard_bin_path(&self) -> PathBuf {
        self.botguard_bin_dir().join(BOTGUARD_BIN_NAME)
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;

    #[test]
    fn from_root_creates_expected_subdirectories() -> StorageResult<()> {
        let root = std::env::temp_dir().join(format!("pear-paths-test-{}", Uuid::new_v4()));
        let paths = AppPaths::from_root(&root);
        paths.ensure_dirs()?;

        assert!(paths.config_dir.is_dir());
        assert!(paths.data_dir.is_dir());
        assert!(paths.cover_cache_dir().is_dir());
        assert_eq!(paths.db_path(), root.join("data").join("pear.db"));
        assert_eq!(paths.config_file_path(), root.join("config").join("config.toml"));

        assert!(!paths.botguard_bin_dir().exists());
        assert_eq!(
            paths.botguard_bin_path(),
            root.join("data").join("bin").join(BOTGUARD_BIN_NAME)
        );
        assert!(paths.botguard_bin_path().ends_with(Path::new("bin").join(BOTGUARD_BIN_NAME)));

        let _ = fs::remove_dir_all(&root);
        Ok(())
    }
}
