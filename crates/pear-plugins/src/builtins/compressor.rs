use pear_audio::{CompressorConfig, DspCommand};

use crate::plugin::{DspSlot, PearPlugin, PluginCategory, PluginContext, PluginMeta, UiSlot};
use crate::schema::{PluginSettings, SettingField, SettingKind};

pub const COMPRESSOR_SCHEMA: &[SettingField] = &[
    SettingField {
        key: "threshold_db",
        label: "Threshold",
        description: "Level above which dynamic range compression engages.",
        kind: SettingKind::Float {
            default: -18.0,
            min: -40.0,
            max: 0.0,
            step: 2.0,
            unit: "dB",
        },
    },
    SettingField {
        key: "ratio",
        label: "Compression Ratio",
        description: "Attenuation slope above the threshold.",
        kind: SettingKind::Float {
            default: 4.0,
            min: 1.0,
            max: 12.0,
            step: 0.5,
            unit: ":1",
        },
    },
    SettingField {
        key: "attack_ms",
        label: "Attack Time",
        description: "Envelope response time when signal exceeds threshold.",
        kind: SettingKind::Float {
            default: 10.0,
            min: 1.0,
            max: 100.0,
            step: 5.0,
            unit: "ms",
        },
    },
    SettingField {
        key: "release_ms",
        label: "Release Time",
        description: "Envelope recovery time after signal drops below threshold.",
        kind: SettingKind::Float {
            default: 120.0,
            min: 20.0,
            max: 500.0,
            step: 20.0,
            unit: "ms",
        },
    },
    SettingField {
        key: "makeup_gain_db",
        label: "Makeup Gain",
        description: "Output gain compensation applied after compression.",
        kind: SettingKind::Float {
            default: 2.0,
            min: -6.0,
            max: 12.0,
            step: 1.0,
            unit: "dB",
        },
    },
];

/// Builds a [`CompressorConfig`] from validated plugin settings.
#[must_use]
pub fn build_compressor_config(enabled: bool, settings: &PluginSettings) -> CompressorConfig {
    CompressorConfig {
        enabled,
        threshold_db: settings.get_f64("threshold_db", -18.0) as f32,
        ratio: settings.get_f64("ratio", 4.0) as f32,
        attack_ms: settings.get_f64("attack_ms", 10.0) as f32,
        release_ms: settings.get_f64("release_ms", 120.0) as f32,
        makeup_gain_db: settings.get_f64("makeup_gain_db", 2.0) as f32,
    }
}

/// Dynamic range audio compressor plugin wired to `pear-audio` lock-free DSP.
#[derive(Default)]
pub struct AudioCompressorPlugin;

impl AudioCompressorPlugin {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl PearPlugin for AudioCompressorPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "audio-compressor",
            name: "Audio Compressor",
            category: PluginCategory::AudioDsp,
            description: "Dynamic range compressor for consistent loudness across tracks.",
            default_enabled: false,
            dsp_slot: DspSlot::Compressor,
            ui_slot: UiSlot::None,
        }
    }

    fn settings_schema(&self) -> &'static [SettingField] {
        COMPRESSOR_SCHEMA
    }

    fn on_enable(&mut self, ctx: &PluginContext, settings: &PluginSettings) {
        ctx.send_dsp(DspCommand::SetCompressor(build_compressor_config(true, settings)));
    }

    fn on_disable(&mut self, ctx: &PluginContext) {
        ctx.send_dsp(DspCommand::SetCompressor(CompressorConfig {
            enabled: false,
            ..CompressorConfig::default()
        }));
    }

    fn on_settings_changed(&mut self, ctx: &PluginContext, settings: &PluginSettings) {
        ctx.send_dsp(DspCommand::SetCompressor(build_compressor_config(true, settings)));
    }
}

#[cfg(test)]
mod tests {
    use pear_core::EventBus;
    use serde_json::json;

    use super::*;

    #[test]
    fn compressor_plugin_emits_enable_update_and_disable_dsp_commands() {
        let (bus, _rx) = EventBus::new();
        let (dsp_tx, dsp_rx) = flume::unbounded();
        let ctx = PluginContext::new(bus, Some(dsp_tx));

        let mut plugin = AudioCompressorPlugin::new();
        let mut settings = PluginSettings::from_schema(COMPRESSOR_SCHEMA);
        plugin.on_enable(&ctx, &settings);

        match dsp_rx.try_recv().ok() {
            Some(DspCommand::SetCompressor(cfg)) => {
                assert!(cfg.enabled);
                assert!((cfg.threshold_db - (-18.0)).abs() < 1e-5);
                assert!((cfg.ratio - 4.0).abs() < 1e-5);
            }
            other => panic!("expected SetCompressor(enabled), got {other:?}"),
        }

        settings.set_raw("threshold_db", json!(-24.0));
        settings.set_raw("ratio", json!(6.0));
        plugin.on_settings_changed(&ctx, &settings);

        match dsp_rx.try_recv().ok() {
            Some(DspCommand::SetCompressor(cfg)) => {
                assert!(cfg.enabled);
                assert!((cfg.threshold_db - (-24.0)).abs() < 1e-5);
                assert!((cfg.ratio - 6.0).abs() < 1e-5);
            }
            other => panic!("expected updated SetCompressor, got {other:?}"),
        }

        plugin.on_disable(&ctx);
        match dsp_rx.try_recv().ok() {
            Some(DspCommand::SetCompressor(cfg)) => assert!(!cfg.enabled),
            other => panic!("expected disabled SetCompressor, got {other:?}"),
        }
    }
}
