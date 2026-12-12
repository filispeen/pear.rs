use pear_audio::{DspCommand, SilenceConfig};

use crate::plugin::{DspSlot, PearPlugin, PluginCategory, PluginContext, PluginMeta, UiSlot};
use crate::schema::{PluginSettings, SettingField, SettingKind};

pub const SKIP_SILENCES_SCHEMA: &[SettingField] = &[
    SettingField {
        key: "threshold_db",
        label: "Silence Threshold",
        description: "Audio level below which frames count as silence.",
        kind: SettingKind::Float {
            default: -48.0,
            min: -70.0,
            max: -20.0,
            step: 2.0,
            unit: "dB",
        },
    },
    SettingField {
        key: "min_duration_ms",
        label: "Minimum Silence Duration",
        description: "Continuous silence window required before skipping.",
        kind: SettingKind::Int {
            default: 400,
            min: 100,
            max: 2000,
            step: 100,
            unit: "ms",
        },
    },
    SettingField {
        key: "speed_multiplier",
        label: "Silence Skip Speed",
        description: "Playback speed multiplier applied while skipping silent passages.",
        kind: SettingKind::Float {
            default: 2.5,
            min: 1.5,
            max: 4.0,
            step: 0.25,
            unit: "x",
        },
    },
];

/// Builds a [`SilenceConfig`] from validated plugin settings.
#[must_use]
pub fn build_silence_config(enabled: bool, settings: &PluginSettings) -> SilenceConfig {
    let threshold_db = (settings.get_f64("threshold_db", -48.0) as f32).clamp(-70.0, -20.0);
    let min_ms = settings.get_i64("min_duration_ms", 400).clamp(100, 2_000);
    SilenceConfig {
        enabled,
        threshold_db,
        min_duration_ms: u32::try_from(min_ms).unwrap_or(400),
    }
}

/// Returns the validated playback speed multiplier applied during detected silence.
#[must_use]
pub fn silence_skip_speed_multiplier(settings: &PluginSettings) -> f32 {
    let raw = settings.get_f64("speed_multiplier", 2.5) as f32;
    if raw.is_finite() {
        raw.clamp(1.5, 4.0)
    } else {
        2.5
    }
}

/// Silence detection and skipping plugin wired to `pear-audio` `SilenceDetector`.
#[derive(Default)]
pub struct SkipSilencesPlugin;

impl SkipSilencesPlugin {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl PearPlugin for SkipSilencesPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "skip-silences",
            name: "Skip Silences",
            category: PluginCategory::AudioDsp,
            description: "Detect and skip leading or trailing silence by dBFS threshold.",
            default_enabled: false,
            dsp_slot: DspSlot::SilenceSkip,
            ui_slot: UiSlot::None,
        }
    }

    fn settings_schema(&self) -> &'static [SettingField] {
        SKIP_SILENCES_SCHEMA
    }

    fn on_enable(&mut self, ctx: &PluginContext, settings: &PluginSettings) {
        ctx.send_dsp(DspCommand::SetSilenceDetector(build_silence_config(
            true, settings,
        )));
    }

    fn on_disable(&mut self, ctx: &PluginContext) {
        ctx.send_dsp(DspCommand::SetSilenceDetector(SilenceConfig {
            enabled: false,
            ..SilenceConfig::default()
        }));
    }

    fn on_settings_changed(&mut self, ctx: &PluginContext, settings: &PluginSettings) {
        ctx.send_dsp(DspCommand::SetSilenceDetector(build_silence_config(
            true, settings,
        )));
    }
}

#[cfg(test)]
mod tests {
    use pear_core::EventBus;
    use serde_json::json;

    use super::*;

    #[test]
    fn skip_silences_plugin_sends_enable_update_and_disable_dsp_commands() {
        let (bus, _rx) = EventBus::new();
        let (dsp_tx, dsp_rx) = flume::unbounded();
        let ctx = PluginContext::new(bus, Some(dsp_tx));

        let mut plugin = SkipSilencesPlugin::new();
        let mut settings = PluginSettings::from_schema(SKIP_SILENCES_SCHEMA);
        plugin.on_enable(&ctx, &settings);

        match dsp_rx.try_recv().ok() {
            Some(DspCommand::SetSilenceDetector(cfg)) => {
                assert!(cfg.enabled);
                assert!((cfg.threshold_db - (-48.0)).abs() < 1e-5);
                assert_eq!(cfg.min_duration_ms, 400);
            }
            other => panic!("expected SetSilenceDetector(enabled), got {other:?}"),
        }

        settings.set_raw("threshold_db", json!(-56.0));
        settings.set_raw("min_duration_ms", json!(800));
        plugin.on_settings_changed(&ctx, &settings);
        match dsp_rx.try_recv().ok() {
            Some(DspCommand::SetSilenceDetector(cfg)) => {
                assert!(cfg.enabled);
                assert!((cfg.threshold_db - (-56.0)).abs() < 1e-5);
                assert_eq!(cfg.min_duration_ms, 800);
            }
            other => panic!("expected updated SetSilenceDetector, got {other:?}"),
        }

        plugin.on_disable(&ctx);
        match dsp_rx.try_recv().ok() {
            Some(DspCommand::SetSilenceDetector(cfg)) => assert!(!cfg.enabled),
            other => panic!("expected disabled SetSilenceDetector, got {other:?}"),
        }
    }

    #[test]
    fn silence_skip_speed_multiplier_clamps_and_defaults() {
        let mut settings = PluginSettings::from_schema(SKIP_SILENCES_SCHEMA);
        assert!((silence_skip_speed_multiplier(&settings) - 2.5).abs() < 1e-5);

        settings.set_raw("speed_multiplier", json!(0.5));
        assert!((silence_skip_speed_multiplier(&settings) - 1.5).abs() < 1e-5);

        settings.set_raw("speed_multiplier", json!(9.0));
        assert!((silence_skip_speed_multiplier(&settings) - 4.0).abs() < 1e-5);

        settings.set_raw("speed_multiplier", json!(3.25));
        assert!((silence_skip_speed_multiplier(&settings) - 3.25).abs() < 1e-5);
    }
}
