use std::fs;
use std::path::{Path, PathBuf};

use pear_core::AppConfig;
use tracing::{debug, info};
use uuid::Uuid;

use crate::error::StorageResult;

/// Атомарне збереження/завантаження `config.toml` та імпорт/експорт `settings.json`.
#[derive(Debug, Clone)]
pub struct ConfigStore {
    config_path: PathBuf,
}

impl ConfigStore {
    /// Створює менеджер конфігурації для вказаного файлу `config.toml`.
    #[must_use]
    pub fn new(config_path: impl Into<PathBuf>) -> Self {
        Self {
            config_path: config_path.into(),
        }
    }

    /// Шлях до основного файлу `config.toml`.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.config_path
    }

    /// Завантажує та валідує `config.toml`, або повертає `AppConfig::default()`, якщо файлу ще немає.
    pub fn load_or_default(&self) -> StorageResult<AppConfig> {
        if !self.config_path.is_file() {
            debug!(path = %self.config_path.display(), "файл конфігурації відсутній, використано значення за замовчуванням");
            return Ok(AppConfig::default());
        }
        let raw = fs::read_to_string(&self.config_path)?;
        let config = AppConfig::from_toml_str(&raw)?;
        debug!(path = %self.config_path.display(), "завантажено конфігурацію з TOML");
        Ok(config)
    }

    /// Валідує та атомарно зберігає `AppConfig` у `config.toml`.
    pub fn save(&self, config: &AppConfig) -> StorageResult<()> {
        config.validate()?;
        let toml = config.to_toml_string()?;
        atomic_write_text(&self.config_path, &toml)?;
        info!(path = %self.config_path.display(), "збережено конфігурацію у TOML");
        Ok(())
    }

    /// Експортує валідовану конфігурацію у читабельний `settings.json`.
    pub fn export_settings_json(&self, config: &AppConfig, target: impl AsRef<Path>) -> StorageResult<()> {
        config.validate()?;
        let json = config.to_json_pretty()?;
        atomic_write_text(target.as_ref(), &json)?;
        info!(path = %target.as_ref().display(), "експортовано settings.json");
        Ok(())
    }

    /// Імпортує та валідує `settings.json` і атомарно зберігає результат у `config.toml`.
    pub fn import_settings_json(&self, source: impl AsRef<Path>) -> StorageResult<AppConfig> {
        let raw = fs::read_to_string(source.as_ref())?;
        let config = AppConfig::from_json_str(&raw)?;
        self.save(&config)?;
        info!(path = %source.as_ref().display(), "імпортовано settings.json у config.toml");
        Ok(config)
    }
}

fn atomic_write_text(path: &Path, content: &str) -> StorageResult<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let tmp_path = parent.join(format!(".tmp-cfg-{}", Uuid::new_v4()));
    fs::write(&tmp_path, content.as_bytes())?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp_path, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use pear_core::ThemeMode;

    use super::*;

    #[test]
    fn config_store_toml_and_settings_json_roundtrip() -> StorageResult<()> {
        let root = std::env::temp_dir().join(format!("pear-cfg-test-{}", Uuid::new_v4()));
        let store = ConfigStore::new(root.join("config.toml"));

        // За відсутності файлу повертаються налаштування за замовчуванням.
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

        // Невалідний JSON не псує існуючий config.toml.
        let bad_json = root.join("bad.json");
        fs::write(&bad_json, r#"{"audio":{"volume":99.0}}"#)?;
        assert!(store_b.import_settings_json(&bad_json).is_err());
        assert_eq!(store_b.load_or_default()?, cfg);

        let _ = fs::remove_dir_all(&root);
        Ok(())
    }
}
