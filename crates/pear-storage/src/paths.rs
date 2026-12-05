use std::fs;
use std::path::{Path, PathBuf};

use directories::ProjectDirs;

use crate::error::{StorageError, StorageResult};

/// Кросплатформні каталоги даних, конфігурації та кешу `pear-rs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
}

impl AppPaths {
    /// Визначає стандартні каталоги ОС (AppData / XDG / Application Support).
    pub fn resolve() -> StorageResult<Self> {
        let dirs = ProjectDirs::from("org", "pear-rs", "pear-rs")
            .ok_or(StorageError::UnavailableDirectory)?;
        Ok(Self {
            config_dir: dirs.config_dir().to_path_buf(),
            data_dir: dirs.data_local_dir().to_path_buf(),
            cache_dir: dirs.cache_dir().to_path_buf(),
        })
    }

    /// Створює набір шляхів усередині одного кореневого каталогу (портативний режим або тести).
    #[must_use]
    pub fn from_root(root: impl AsRef<Path>) -> Self {
        let base = root.as_ref();
        Self {
            config_dir: base.join("config"),
            data_dir: base.join("data"),
            cache_dir: base.join("cache"),
        }
    }

    /// Створює всі необхідні каталоги на диску, якщо вони ще не існують.
    pub fn ensure_dirs(&self) -> StorageResult<()> {
        fs::create_dir_all(&self.config_dir)?;
        fs::create_dir_all(&self.data_dir)?;
        fs::create_dir_all(self.cover_cache_dir())?;
        Ok(())
    }

    /// Шлях до основної бази даних SQLite.
    #[must_use]
    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("pear.db")
    }

    /// Каталог дискового кешу обкладинок.
    #[must_use]
    pub fn cover_cache_dir(&self) -> PathBuf {
        self.cache_dir.join("covers")
    }

    /// Шлях до основного файлу конфігурації `config.toml`.
    #[must_use]
    pub fn config_file_path(&self) -> PathBuf {
        self.config_dir.join("config.toml")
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

        let _ = fs::remove_dir_all(&root);
        Ok(())
    }
}
