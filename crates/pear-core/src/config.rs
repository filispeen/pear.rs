use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::CoreResult;
use crate::state::PlayerSnapshot;

/// Поточна версія схеми конфігурації.
pub const CONFIG_SCHEMA_VERSION: u32 = 1;

/// Режим оформлення інтерфейсу.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
    System,
}

/// Налаштування зовнішнього вигляду застосунку.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeConfig {
    pub mode: ThemeMode,
    /// Динамічний акцентний колір з обкладинки поточного треку.
    pub dynamic_accent: bool,
    /// Назва користувацької теми (якщо обрано зовнішній JSON/TOML файл).
    pub custom_theme_name: Option<String>,
    /// Компактний режим бокової панелі (тільки іконки).
    pub compact_sidebar: bool,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self {
            mode: ThemeMode::Dark,
            dynamic_accent: true,
            custom_theme_name: None,
            compact_sidebar: false,
        }
    }
}

/// Налаштування аудіо-рушія.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioConfig {
    pub volume: f32,
    pub muted: bool,
    pub playback_speed: f32,
    pub preferred_device: Option<String>,
    /// Розмір мережевого буфера потокового аудіо в кілобайтах.
    pub buffer_size_kb: usize,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            volume: 0.8,
            muted: false,
            playback_speed: 1.0,
            preferred_device: None,
            buffer_size_kb: 512,
        }
    }
}

/// Збережені стани та типізовані параметри модульних плагінів.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginsConfig {
    pub enabled: BTreeMap<String, bool>,
    pub settings: BTreeMap<String, serde_json::Value>,
}

/// Повна конфігурація застосунку `pear-rs` із підтримкою TOML та експорту `settings.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub schema_version: u32,
    pub theme: ThemeConfig,
    pub audio: AudioConfig,
    pub plugins: PluginsConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            theme: ThemeConfig::default(),
            audio: AudioConfig::default(),
            plugins: PluginsConfig::default(),
        }
    }
}

impl AppConfig {
    /// Перевіряє інваріанти конфігурації після завантаження або імпорту.
    pub fn validate(&self) -> CoreResult<()> {
        PlayerSnapshot::validate_volume(self.audio.volume)?;
        PlayerSnapshot::validate_speed(self.audio.playback_speed)?;
        Ok(())
    }

    /// Повертає, чи увімкнений плагін `plugin_id`, із fallback на `default_enabled`.
    #[must_use]
    pub fn is_plugin_enabled(&self, plugin_id: &str, default_enabled: bool) -> bool {
        self.plugins
            .enabled
            .get(plugin_id)
            .copied()
            .unwrap_or(default_enabled)
    }

    /// Зберігає стан увімкнення конкретного плагіна.
    pub fn set_plugin_enabled(&mut self, plugin_id: impl Into<String>, enabled: bool) {
        self.plugins.enabled.insert(plugin_id.into(), enabled);
    }

    /// Серіалізує конфігурацію в TOML для локального збереження.
    pub fn to_toml_string(&self) -> CoreResult<String> {
        Ok(toml::to_string_pretty(self)?)
    }

    /// Завантажує та валідує конфігурацію з TOML.
    pub fn from_toml_str(input: &str) -> CoreResult<Self> {
        let config: Self = toml::from_str(input)?;
        config.validate()?;
        Ok(config)
    }

    /// Експортує конфігурацію в читабельний JSON (`settings.json`).
    pub fn to_json_pretty(&self) -> CoreResult<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// Імпортує та валідує конфігурацію з JSON (`settings.json`).
    pub fn from_json_str(input: &str) -> CoreResult<Self> {
        let config: Self = serde_json::from_str(input)?;
        config.validate()?;
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_and_json_roundtrip_preserve_config() -> CoreResult<()> {
        let mut config = AppConfig::default();
        config.theme.mode = ThemeMode::Light;
        config.theme.compact_sidebar = true;
        config.audio.volume = 0.65;
        config.set_plugin_enabled("sponsorblock", true);

        let toml_text = config.to_toml_string()?;
        let from_toml = AppConfig::from_toml_str(&toml_text)?;
        assert_eq!(from_toml, config);

        let json_text = config.to_json_pretty()?;
        let from_json = AppConfig::from_json_str(&json_text)?;
        assert_eq!(from_json, config);
        assert!(from_json.is_plugin_enabled("sponsorblock", false));
        assert!(!from_json.is_plugin_enabled("unknown", false));

        Ok(())
    }

    #[test]
    fn from_json_rejects_invalid_volume() {
        let bad_json = r#"{"audio": {"volume": 2.5}}"#;
        assert!(AppConfig::from_json_str(bad_json).is_err());
    }
}
