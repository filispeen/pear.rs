use std::fs;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use pear_core::AppConfig;
use tempfile::NamedTempFile;
use tracing::{debug, info};

use crate::error::{StorageError, StorageResult};

/// Atomic save/load for `config.toml` and import/export for `settings.json`.
#[derive(Debug, Clone)]
pub struct ConfigStore {
    config_path: PathBuf,
}

impl ConfigStore {
    /// Creates a configuration manager for the given `config.toml` path.
    #[must_use]
    pub fn new(config_path: impl Into<PathBuf>) -> Self {
        Self {
            config_path: config_path.into(),
        }
    }

    /// Path to the main `config.toml` file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.config_path
    }

    /// Loads and validates `config.toml`, or returns `AppConfig::default()` if the file does not exist yet.
    pub fn load_or_default(&self) -> StorageResult<AppConfig> {
        if !self.config_path.is_file() {
            debug!(path = %self.config_path.display(), "config file not found, using defaults");
            return Ok(AppConfig::default());
        }
        let raw = fs::read_to_string(&self.config_path)?;
        let config = AppConfig::from_toml_str(&raw)?;
        debug!(path = %self.config_path.display(), "loaded configuration from TOML");
        Ok(config)
    }

    /// Validates and atomically saves `AppConfig` to `config.toml`.
    pub fn save(&self, config: &AppConfig) -> StorageResult<()> {
        config.validate()?;
        let toml = config.to_toml_string()?;
        atomic_write_text(&self.config_path, &toml)?;
        info!(path = %self.config_path.display(), "saved configuration to TOML");
        Ok(())
    }

    /// Exports the validated configuration to readable `settings.json`.
    pub fn export_settings_json(&self, config: &AppConfig, target: impl AsRef<Path>) -> StorageResult<()> {
        config.validate()?;
        let json = config.to_json_pretty()?;
        atomic_write_text(target.as_ref(), &json)?;
        info!(path = %target.as_ref().display(), "exported settings.json");
        Ok(())
    }

    /// Imports and validates `settings.json` and atomically saves the result to `config.toml`.
    pub fn import_settings_json(&self, source: impl AsRef<Path>) -> StorageResult<AppConfig> {
        let raw = fs::read_to_string(source.as_ref())?;
        let config = AppConfig::from_json_str(&raw)?;
        self.save(&config)?;
        info!(path = %source.as_ref().display(), "imported settings.json into config.toml");
        Ok(config)
    }
}

pub(crate) fn persist_temp_file(mut tmp: NamedTempFile, target: &Path) -> StorageResult<()> {
    const RETRY_DELAYS_MS: [u64; 2] = [25, 50];
    for delay_ms in RETRY_DELAYS_MS {
        match tmp.persist(target) {
            Ok(_) => return Ok(()),
            Err(err) if err.error.kind() == ErrorKind::PermissionDenied => {
                tmp = err.file;
                std::thread::sleep(Duration::from_millis(delay_ms));
            }
            Err(err) => return Err(StorageError::Io(err.error)),
        }
    }
    tmp.persist(target)
        .map(|_| ())
        .map_err(|err| StorageError::Io(err.error))
}

fn atomic_write_text(path: &Path, content: &str) -> StorageResult<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let mut tmp = NamedTempFile::new_in(parent)?;
    tmp.write_all(content.as_bytes())?;
    tmp.flush()?;
    persist_temp_file(tmp, path)
}

#[cfg(test)]
mod tests {
    use pear_core::ThemeMode;
    use uuid::Uuid;

    use super::*;

    #[test]
    fn config_store_toml_and_settings_json_roundtrip() -> StorageResult<()> {
        let root = std::env::temp_dir().join(format!("pear-cfg-test-{}", Uuid::new_v4()));
        let store = ConfigStore::new(root.join("config.toml"));

        // Defaults are returned when the file does not exist.
        assert_eq!(store.load_or_default()?, AppConfig::default());

        let mut cfg = AppConfig::default();
        cfg.theme.mode = ThemeMode::Light;
        cfg.theme.compact_sidebar = true;
        cfg.audio.volume = 0.62;
        cfg.set_plugin_enabled("equalizer", true);
        store.save(&cfg)?;
        assert_eq!(store.load_or_default()?, cfg);

        let export_path = root.join("exports").join("settings.json");
        store.export_settings_json(&cfg, &export_path)?;
        assert!(export_path.is_file());

        let store_b = ConfigStore::new(root.join("imported").join("config.toml"));
        let imported = store_b.import_settings_json(&export_path)?;
        assert_eq!(imported, cfg);
        assert_eq!(store_b.load_or_default()?, cfg);

        // Invalid JSON does not corrupt an existing config.toml.
        let bad_json = root.join("bad.json");
        fs::write(&bad_json, r#"{"audio":{"volume":99.0}}"#)?;
        assert!(store_b.import_settings_json(&bad_json).is_err());
        assert_eq!(store_b.load_or_default()?, cfg);

        let _ = fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    fn config_store_atomic_overwrite_leaves_no_temp_files() -> StorageResult<()> {
        let root = std::env::temp_dir().join(format!("pear-cfg-atomic-{}", Uuid::new_v4()));
        let store = ConfigStore::new(root.join("config.toml"));

        let mut first = AppConfig::default();
        first.audio.volume = 0.4;
        store.save(&first)?;

        let mut second = AppConfig::default();
        second.audio.volume = 0.75;
        second.theme.compact_sidebar = true;
        store.save(&second)?;

        assert_eq!(store.load_or_default()?, second);

        let mut file_names = Vec::new();
        for entry in fs::read_dir(&root)? {
            let entry = entry?;
            file_names.push(entry.file_name().to_string_lossy().into_owned());
        }
        assert_eq!(file_names, vec!["config.toml".to_owned()]);

        let _ = fs::remove_dir_all(&root);
        Ok(())
    }
}
