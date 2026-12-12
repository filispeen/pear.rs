use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};
use crate::state::PlayerSnapshot;

/// Current configuration schema version.
pub const CONFIG_SCHEMA_VERSION: u32 = 1;

/// Interface theme mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
    System,
}

/// Application appearance settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeConfig {
    pub mode: ThemeMode,
    /// Dynamic accent color extracted from the current track cover art.
    pub dynamic_accent: bool,
    /// Custom theme name (if an external JSON/TOML file is selected).
    pub custom_theme_name: Option<String>,
    /// Compact sidebar mode (icons only).
    pub compact_sidebar: bool,
    /// Optional static RGB accent override used when `dynamic_accent` is disabled.
    #[serde(default)]
    pub custom_accent_rgb: Option<[u8; 3]>,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self {
            mode: ThemeMode::Dark,
            dynamic_accent: true,
            custom_theme_name: None,
            compact_sidebar: false,
            custom_accent_rgb: None,
        }
    }
}

/// Preferred audio stream quality when choosing among available YouTube Music formats.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioQuality {
    /// Data saver (~48 to 64 kbps).
    Low,
    /// Balanced quality (~128 kbps).
    Normal,
    /// High quality (~160 kbps Opus or ~128 to 192 kbps AAC).
    #[default]
    High,
    /// Highest available bitrate (preferring Opus).
    Best,
}

impl AudioQuality {
    /// Target upper bitrate in bps (`None` means unlimited, picking the maximum).
    #[must_use]
    pub const fn target_max_bitrate(self) -> Option<u32> {
        match self {
            Self::Low => Some(72_000),
            Self::Normal => Some(136_000),
            Self::High => Some(192_000),
            Self::Best => None,
        }
    }

    /// Human-readable label for settings UI.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Low => "Low (~64 kbps)",
            Self::Normal => "Normal (~128 kbps)",
            Self::High => "High (~192 kbps)",
            Self::Best => "Best (Highest available)",
        }
    }
}

/// Audio engine settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioConfig {
    pub volume: f32,
    pub muted: bool,
    pub playback_speed: f32,
    pub preferred_device: Option<String>,
    /// Streaming audio network buffer size in kilobytes.
    pub buffer_size_kb: usize,
    /// Preferred audio stream quality tier.
    pub audio_quality: AudioQuality,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            volume: 0.8,
            muted: false,
            playback_speed: 1.0,
            preferred_device: None,
            buffer_size_kb: 512,
            audio_quality: AudioQuality::High,
        }
    }
}

/// Saved states and typed parameters for modular plugins.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginsConfig {
    pub enabled: BTreeMap<String, bool>,
    pub settings: BTreeMap<String, serde_json::Value>,
}

/// Privacy and telemetry controls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PrivacyConfig {
    /// Whether to report playback history (`stats/playback` & `stats/watchtime`) to YouTube Music
    /// when signed in with cookies.
    pub report_playback_history: bool,
}

impl Default for PrivacyConfig {
    fn default() -> Self {
        Self {
            report_playback_history: true,
        }
    }
}

/// Default main window width in logical pixels.
pub const DEFAULT_WINDOW_WIDTH: f32 = 1360.0;
/// Default main window height in logical pixels.
pub const DEFAULT_WINDOW_HEIGHT: f32 = 860.0;
/// Minimum valid main window width in logical pixels.
pub const MIN_WINDOW_WIDTH: f32 = 800.0;
/// Minimum valid main window height in logical pixels.
pub const MIN_WINDOW_HEIGHT: f32 = 600.0;
/// Upper sanity bound for persisted window dimensions.
const MAX_WINDOW_DIMENSION: f32 = 16_384.0;

/// Persisted desktop window geometry and maximized state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowConfig {
    pub width: f32,
    pub height: f32,
    pub x: Option<f32>,
    pub y: Option<f32>,
    pub maximized: bool,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            width: DEFAULT_WINDOW_WIDTH,
            height: DEFAULT_WINDOW_HEIGHT,
            x: None,
            y: None,
            maximized: false,
        }
    }
}

impl WindowConfig {
    /// Returns validated `(width, height)` enforcing `>= 800x600`, falling back to `1360x860`
    /// if persisted dimensions are invalid, non-finite, or out of bounds.
    #[must_use]
    pub fn sanitized_size(&self) -> (f32, f32) {
        let valid_w = self.width.is_finite()
            && self.width >= MIN_WINDOW_WIDTH
            && self.width <= MAX_WINDOW_DIMENSION;
        let valid_h = self.height.is_finite()
            && self.height >= MIN_WINDOW_HEIGHT
            && self.height <= MAX_WINDOW_DIMENSION;
        if valid_w && valid_h {
            (self.width, self.height)
        } else {
            (DEFAULT_WINDOW_WIDTH, DEFAULT_WINDOW_HEIGHT)
        }
    }

    /// Returns validated `(x, y)` origin if both coordinates are finite and within reasonable bounds.
    #[must_use]
    pub fn sanitized_origin(&self) -> Option<(f32, f32)> {
        let (Some(x), Some(y)) = (self.x, self.y) else {
            return None;
        };
        if x.is_finite()
            && y.is_finite()
            && (-MAX_WINDOW_DIMENSION..=MAX_WINDOW_DIMENSION).contains(&x)
            && (-MAX_WINDOW_DIMENSION..=MAX_WINDOW_DIMENSION).contains(&y)
        {
            Some((x, y))
        } else {
            None
        }
    }

    /// Normalizes out-of-range fields in place so invalid geometry never persists.
    pub fn normalize(&mut self) {
        let (w, h) = self.sanitized_size();
        self.width = w;
        self.height = h;
        if let Some((x, y)) = self.sanitized_origin() {
            self.x = Some(x);
            self.y = Some(y);
        } else {
            self.x = None;
            self.y = None;
        }
    }
}

/// Full `pear-rs` application configuration supporting TOML and `settings.json` export.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub schema_version: u32,
    pub theme: ThemeConfig,
    pub audio: AudioConfig,
    pub plugins: PluginsConfig,
    /// Privacy and YouTube Music telemetry preferences.
    #[serde(default)]
    pub privacy: PrivacyConfig,
    /// Persisted desktop window geometry.
    #[serde(default)]
    pub window: WindowConfig,
    /// Optional path override for the `rustypipe-botguard` sidecar binary.
    #[serde(default)]
    pub botguard_bin: Option<String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            theme: ThemeConfig::default(),
            audio: AudioConfig::default(),
            plugins: PluginsConfig::default(),
            privacy: PrivacyConfig::default(),
            window: WindowConfig::default(),
            botguard_bin: None,
        }
    }
}

impl AppConfig {
    fn normalize(&mut self) {
        if self.botguard_bin.as_deref().is_some_and(|s| s.trim().is_empty()) {
            self.botguard_bin = None;
        }
        self.window.normalize();
    }

    /// Validates configuration invariants after loading or importing.
    pub fn validate(&self) -> CoreResult<()> {
        if !(1..=CONFIG_SCHEMA_VERSION).contains(&self.schema_version) {
            return Err(CoreError::UnsupportedSchemaVersion {
                version: self.schema_version,
                max_supported: CONFIG_SCHEMA_VERSION,
            });
        }
        PlayerSnapshot::validate_volume(self.audio.volume)?;
        PlayerSnapshot::validate_speed(self.audio.playback_speed)?;
        if !(64..=65_536).contains(&self.audio.buffer_size_kb) {
            return Err(CoreError::InvalidBufferSizeKb(self.audio.buffer_size_kb));
        }
        if self.botguard_bin.as_deref().is_some_and(|s| s.trim().is_empty()) {
            return Err(CoreError::InvalidBotguardBin);
        }
        Ok(())
    }

    /// Returns whether `plugin_id` is enabled, falling back to `default_enabled`.
    #[must_use]
    pub fn is_plugin_enabled(&self, plugin_id: &str, default_enabled: bool) -> bool {
        self.plugins
            .enabled
            .get(plugin_id)
            .copied()
            .unwrap_or(default_enabled)
    }

    /// Saves the enabled state of a specific plugin.
    pub fn set_plugin_enabled(&mut self, plugin_id: impl Into<String>, enabled: bool) {
        self.plugins.enabled.insert(plugin_id.into(), enabled);
    }

    /// Serializes the configuration to TOML for local storage.
    pub fn to_toml_string(&self) -> CoreResult<String> {
        Ok(toml::to_string_pretty(self)?)
    }

    /// Loads and validates the configuration from TOML.
    pub fn from_toml_str(input: &str) -> CoreResult<Self> {
        let mut config: Self = toml::from_str(input)?;
        config.normalize();
        config.validate()?;
        Ok(config)
    }

    /// Exports the configuration to readable JSON (`settings.json`).
    pub fn to_json_pretty(&self) -> CoreResult<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// Imports and validates the configuration from JSON (`settings.json`).
    pub fn from_json_str(input: &str) -> CoreResult<Self> {
        let mut config: Self = serde_json::from_str(input)?;
        config.normalize();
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
        config.theme.dynamic_accent = false;
        config.theme.compact_sidebar = true;
        config.theme.custom_accent_rgb = Some([28, 134, 248]);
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
        assert!(from_toml.privacy.report_playback_history);

        let legacy_toml = "schema_version = 1\n";
        let parsed_legacy = AppConfig::from_toml_str(legacy_toml)?;
        assert!(parsed_legacy.privacy.report_playback_history);
        assert_eq!(parsed_legacy.window, WindowConfig::default());

        let too_small = WindowConfig {
            width: 320.0,
            height: 200.0,
            x: Some(f32::NAN),
            y: Some(50.0),
            maximized: false,
        };
        assert_eq!(too_small.sanitized_size(), (DEFAULT_WINDOW_WIDTH, DEFAULT_WINDOW_HEIGHT));
        assert_eq!(too_small.sanitized_origin(), None);

        Ok(())
    }

    #[test]
    fn from_json_rejects_invalid_volume() {
        let bad_json = r#"{"audio": {"volume": 2.5}}"#;
        assert!(AppConfig::from_json_str(bad_json).is_err());
    }

    #[test]
    fn validate_rejects_invalid_schema_version_and_buffer_size() {
        let zero_schema = AppConfig {
            schema_version: 0,
            ..Default::default()
        };
        assert!(matches!(
            zero_schema.validate(),
            Err(CoreError::UnsupportedSchemaVersion { version: 0, .. })
        ));

        let future_schema = AppConfig {
            schema_version: CONFIG_SCHEMA_VERSION + 1,
            ..Default::default()
        };
        assert!(matches!(
            future_schema.validate(),
            Err(CoreError::UnsupportedSchemaVersion { .. })
        ));

        let mut zero_buffer = AppConfig::default();
        zero_buffer.audio.buffer_size_kb = 0;
        assert!(matches!(
            zero_buffer.validate(),
            Err(CoreError::InvalidBufferSizeKb(0))
        ));

        let mut too_large_buffer = AppConfig::default();
        too_large_buffer.audio.buffer_size_kb = 65_537;
        assert!(matches!(
            too_large_buffer.validate(),
            Err(CoreError::InvalidBufferSizeKb(65_537))
        ));

        let mut min_valid = AppConfig::default();
        min_valid.audio.buffer_size_kb = 64;
        assert!(min_valid.validate().is_ok());

        let mut max_valid = AppConfig::default();
        max_valid.audio.buffer_size_kb = 65_536;
        assert!(max_valid.validate().is_ok());
    }

    #[test]
    fn botguard_bin_defaults_normalizes_and_validates() -> CoreResult<()> {
        let from_toml_absent = AppConfig::from_toml_str("schema_version = 1\n")?;
        assert_eq!(from_toml_absent.botguard_bin, None);

        let from_json_absent = AppConfig::from_json_str(r#"{"schema_version": 1}"#)?;
        assert_eq!(from_json_absent.botguard_bin, None);

        let from_toml_empty =
            AppConfig::from_toml_str("schema_version = 1\nbotguard_bin = \"\"\n")?;
        assert_eq!(from_toml_empty.botguard_bin, None);

        let from_json_empty =
            AppConfig::from_json_str(r#"{"schema_version": 1, "botguard_bin": ""}"#)?;
        assert_eq!(from_json_empty.botguard_bin, None);

        let whitespace_cfg = AppConfig {
            botguard_bin: Some("   ".to_owned()),
            ..Default::default()
        };
        assert!(matches!(
            whitespace_cfg.validate(),
            Err(CoreError::InvalidBotguardBin)
        ));

        let valid_cfg = AppConfig {
            botguard_bin: Some("/usr/local/bin/rustypipe-botguard".to_owned()),
            ..Default::default()
        };
        assert!(valid_cfg.validate().is_ok());
        Ok(())
    }
}
