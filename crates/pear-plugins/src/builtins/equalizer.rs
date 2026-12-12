use pear_audio::{DspCommand, EqualizerPreset};

use crate::plugin::{DspSlot, PearPlugin, PluginCategory, PluginContext, PluginMeta, UiSlot};
use crate::schema::{PluginSettings, SettingField, SettingKind};

const BAND_KEYS: [&str; 10] = [
    "band_0", "band_1", "band_2", "band_3", "band_4", "band_5", "band_6", "band_7", "band_8",
    "band_9",
];

pub const EQUALIZER_SCHEMA: &[SettingField] = &[
    SettingField {
        key: "preset",
        label: "EQ Preset",
        description: "Active 10-band parametric equalizer curve (choose Custom to use band sliders).",
        kind: SettingKind::Select {
            default: "Flat",
            options: &["Flat", "BassBoost", "Vocal", "Rock", "Electronic", "Custom"],
        },
    },
    SettingField {
        key: "band_0",
        label: "31 Hz",
        description: "Sub-bass band gain in Custom preset mode.",
        kind: SettingKind::Float {
            default: 0.0,
            min: -12.0,
            max: 12.0,
            step: 0.5,
            unit: "dB",
        },
    },
    SettingField {
        key: "band_1",
        label: "62 Hz",
        description: "Bass band gain in Custom preset mode.",
        kind: SettingKind::Float {
            default: 0.0,
            min: -12.0,
            max: 12.0,
            step: 0.5,
            unit: "dB",
        },
    },
    SettingField {
        key: "band_2",
        label: "125 Hz",
        description: "Upper-bass band gain in Custom preset mode.",
        kind: SettingKind::Float {
            default: 0.0,
            min: -12.0,
            max: 12.0,
            step: 0.5,
            unit: "dB",
        },
    },
    SettingField {
        key: "band_3",
        label: "250 Hz",
        description: "Warmth band gain in Custom preset mode.",
        kind: SettingKind::Float {
            default: 0.0,
            min: -12.0,
            max: 12.0,
            step: 0.5,
            unit: "dB",
        },
    },
    SettingField {
        key: "band_4",
        label: "500 Hz",
        description: "Low-mid band gain in Custom preset mode.",
        kind: SettingKind::Float {
            default: 0.0,
            min: -12.0,
            max: 12.0,
            step: 0.5,
            unit: "dB",
        },
    },
    SettingField {
        key: "band_5",
        label: "1 kHz",
        description: "Midrange band gain in Custom preset mode.",
        kind: SettingKind::Float {
            default: 0.0,
            min: -12.0,
            max: 12.0,
            step: 0.5,
            unit: "dB",
        },
    },
    SettingField {
        key: "band_6",
        label: "2 kHz",
        description: "Upper-mid band gain in Custom preset mode.",
        kind: SettingKind::Float {
            default: 0.0,
            min: -12.0,
            max: 12.0,
            step: 0.5,
            unit: "dB",
        },
    },
    SettingField {
        key: "band_7",
        label: "4 kHz",
        description: "Presence band gain in Custom preset mode.",
        kind: SettingKind::Float {
            default: 0.0,
            min: -12.0,
            max: 12.0,
            step: 0.5,
            unit: "dB",
        },
    },
    SettingField {
        key: "band_8",
        label: "8 kHz",
        description: "Brilliance band gain in Custom preset mode.",
        kind: SettingKind::Float {
            default: 0.0,
            min: -12.0,
            max: 12.0,
            step: 0.5,
            unit: "dB",
        },
    },
    SettingField {
        key: "band_9",
        label: "16 kHz",
        description: "Air band gain in Custom preset mode.",
        kind: SettingKind::Float {
            default: 0.0,
            min: -12.0,
            max: 12.0,
            step: 0.5,
            unit: "dB",
        },
    },
];

/// Maps a preset name string to a built-in [`EqualizerPreset`].
#[must_use]
pub fn parse_eq_preset(name: &str) -> Option<EqualizerPreset> {
    match name {
        "Flat" => Some(EqualizerPreset::Flat),
        "BassBoost" => Some(EqualizerPreset::BassBoost),
        "Vocal" => Some(EqualizerPreset::Vocal),
        "Rock" => Some(EqualizerPreset::Rock),
        "Electronic" => Some(EqualizerPreset::Electronic),
        _ => None,
    }
}

/// Extracts custom 10-band gains in dB from plugin settings.
#[must_use]
pub fn read_custom_eq_gains(settings: &PluginSettings) -> [f32; 10] {
    let mut gains = [0.0f32; 10];
    for (idx, key) in BAND_KEYS.iter().enumerate() {
        gains[idx] = (settings.get_f64(key, 0.0) as f32).clamp(-12.0, 12.0);
    }
    gains
}

/// 10-band parametric graphic equalizer wired to `pear-audio` lock-free biquad filters.
#[derive(Default)]
pub struct EqualizerPlugin;

impl EqualizerPlugin {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    fn apply_curve(ctx: &PluginContext, settings: &PluginSettings) {
        let preset_name = settings.get_str("preset", "Flat");
        if let Some(preset) = parse_eq_preset(preset_name) {
            ctx.send_dsp(DspCommand::SetEqPreset(preset));
        } else {
            ctx.send_dsp(DspCommand::SetEqGains(read_custom_eq_gains(settings)));
        }
    }
}

impl PearPlugin for EqualizerPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "equalizer",
            name: "Equalizer",
            category: PluginCategory::AudioDsp,
            description: "10-band graphic parametric EQ built on lock-free biquad filters.",
            default_enabled: false,
            dsp_slot: DspSlot::Equalizer,
            ui_slot: UiSlot::None,
        }
    }

    fn settings_schema(&self) -> &'static [SettingField] {
        EQUALIZER_SCHEMA
    }

    fn on_enable(&mut self, ctx: &PluginContext, settings: &PluginSettings) {
        ctx.send_dsp(DspCommand::SetEqEnabled(true));
        Self::apply_curve(ctx, settings);
    }

    fn on_disable(&mut self, ctx: &PluginContext) {
        ctx.send_dsp(DspCommand::SetEqEnabled(false));
    }

    fn on_setting_updated(&mut self, key: &str, settings: &mut PluginSettings) {
        if key == "preset" {
            if let Some(preset) = parse_eq_preset(settings.get_str("preset", "Flat")) {
                for (band_key, gain_db) in BAND_KEYS.iter().zip(preset.gains_db()) {
                    settings.set_raw(*band_key, serde_json::json!(f64::from(gain_db)));
                }
            }
        } else if key.starts_with("band_") {
            settings.set_raw("preset", serde_json::json!("Custom"));
        }
    }

    fn on_settings_changed(&mut self, ctx: &PluginContext, settings: &PluginSettings) {
        Self::apply_curve(ctx, settings);
    }
}

#[cfg(test)]
mod tests {
    use pear_core::EventBus;
    use serde_json::json;

    use super::*;

    #[test]
    fn parse_eq_preset_maps_all_builtin_presets() {
        assert_eq!(parse_eq_preset("Flat"), Some(EqualizerPreset::Flat));
        assert_eq!(parse_eq_preset("BassBoost"), Some(EqualizerPreset::BassBoost));
        assert_eq!(parse_eq_preset("Vocal"), Some(EqualizerPreset::Vocal));
        assert_eq!(parse_eq_preset("Rock"), Some(EqualizerPreset::Rock));
        assert_eq!(parse_eq_preset("Electronic"), Some(EqualizerPreset::Electronic));
        assert_eq!(parse_eq_preset("Custom"), None);
    }

    #[test]
    fn equalizer_sends_enable_preset_custom_gains_and_disable_commands() {
        let (bus, _rx) = EventBus::new();
        let (dsp_tx, dsp_rx) = flume::unbounded();
        let ctx = PluginContext::new(bus, Some(dsp_tx));

        let mut plugin = EqualizerPlugin::new();
        let mut settings = PluginSettings::from_schema(EQUALIZER_SCHEMA);
        settings.set_raw("preset", json!("BassBoost"));

        plugin.on_enable(&ctx, &settings);
        assert!(matches!(dsp_rx.try_recv().ok(), Some(DspCommand::SetEqEnabled(true))));
        assert!(matches!(
            dsp_rx.try_recv().ok(),
            Some(DspCommand::SetEqPreset(EqualizerPreset::BassBoost))
        ));

        settings.set_raw("preset", json!("Custom"));
        settings.set_raw("band_0", json!(6.5));
        plugin.on_settings_changed(&ctx, &settings);
        match dsp_rx.try_recv().ok() {
            Some(DspCommand::SetEqGains(gains)) => assert!((gains[0] - 6.5).abs() < 1e-5),
            other => panic!("expected SetEqGains, got {other:?}"),
        }

        plugin.on_disable(&ctx);
        assert!(matches!(dsp_rx.try_recv().ok(), Some(DspCommand::SetEqEnabled(false))));
    }

    #[test]
    fn equalizer_synchronizes_preset_and_band_settings() {
        let (bus, _rx) = EventBus::new();
        let ctx = PluginContext::new(bus, None);
        let mut manager = crate::PluginManager::new();
        manager.register(Box::new(EqualizerPlugin::new()));

        let _ = manager.update_setting("equalizer", "preset", json!("BassBoost"), &ctx);
        let settings = manager.settings("equalizer");
        assert!(settings.is_some());
        if let Some(s) = settings {
            let expected = EqualizerPreset::BassBoost.gains_db();
            for (idx, gain) in expected.into_iter().enumerate() {
                let key = format!("band_{idx}");
                assert!((s.get_f64(&key, 0.0) - f64::from(gain)).abs() < 1e-4);
            }
        }

        let _ = manager.update_setting("equalizer", "band_3", json!(4.5), &ctx);
        let settings = manager.settings("equalizer");
        assert_eq!(settings.map(|s| s.get_str("preset", "")), Some("Custom"));
    }
}
