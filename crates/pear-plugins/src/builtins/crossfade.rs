use pear_audio::{CrossfadeConfig, DspCommand};

use crate::plugin::{DspSlot, PearPlugin, PluginCategory, PluginContext, PluginMeta, UiSlot};
use crate::schema::{PluginSettings, SettingField, SettingKind};

pub const CROSSFADE_SCHEMA: &[SettingField] = &[SettingField {
    key: "duration_sec",
    label: "Crossfade Duration",
    description: "Overlap duration between consecutive tracks.",
    kind: SettingKind::Int {
        default: 4,
        min: 1,
        max: 12,
        step: 1,
        unit: "s",
    },
}];

/// Builds a [`CrossfadeConfig`] from validated plugin settings.
#[must_use]
pub fn build_crossfade_config(enabled: bool, settings: &PluginSettings) -> CrossfadeConfig {
    let secs = settings.get_i64("duration_sec", 4).clamp(1, 12);
    let duration_ms = u32::try_from(secs).unwrap_or(4).saturating_mul(1_000);
    CrossfadeConfig {
        enabled,
        duration_ms,
    }
}

/// Smooth equal-power crossfade plugin wired to `pear-audio` `DspCommand::SetCrossfade`.
#[derive(Default)]
pub struct CrossfadePlugin;

impl CrossfadePlugin {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl PearPlugin for CrossfadePlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "crossfade",
            name: "Crossfade",
            category: PluginCategory::AudioDsp,
            description: "Smooth overlap transitions between tracks (1 to 12 seconds).",
            default_enabled: false,
            dsp_slot: DspSlot::Crossfade,
            ui_slot: UiSlot::None,
        }
    }

    fn settings_schema(&self) -> &'static [SettingField] {
        CROSSFADE_SCHEMA
    }

    fn on_enable(&mut self, ctx: &PluginContext, settings: &PluginSettings) {
        ctx.send_dsp(DspCommand::SetCrossfade(build_crossfade_config(
            true, settings,
        )));
    }

    fn on_disable(&mut self, ctx: &PluginContext) {
        ctx.send_dsp(DspCommand::SetCrossfade(CrossfadeConfig {
            enabled: false,
            ..CrossfadeConfig::default()
        }));
    }

    fn on_settings_changed(&mut self, ctx: &PluginContext, settings: &PluginSettings) {
        ctx.send_dsp(DspCommand::SetCrossfade(build_crossfade_config(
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
    fn crossfade_plugin_sends_enable_update_and_disable_dsp_commands() {
        let (bus, _rx) = EventBus::new();
        let (dsp_tx, dsp_rx) = flume::unbounded();
        let ctx = PluginContext::new(bus, Some(dsp_tx));

        let mut plugin = CrossfadePlugin::new();
        let mut settings = PluginSettings::from_schema(CROSSFADE_SCHEMA);
        plugin.on_enable(&ctx, &settings);

        match dsp_rx.try_recv().ok() {
            Some(DspCommand::SetCrossfade(cfg)) => {
                assert!(cfg.enabled);
                assert_eq!(cfg.duration_ms, 4_000);
            }
            other => panic!("expected SetCrossfade(4000ms), got {other:?}"),
        }

        settings.set_raw("duration_sec", json!(8));
        plugin.on_settings_changed(&ctx, &settings);
        match dsp_rx.try_recv().ok() {
            Some(DspCommand::SetCrossfade(cfg)) => {
                assert!(cfg.enabled);
                assert_eq!(cfg.duration_ms, 8_000);
            }
            other => panic!("expected SetCrossfade(8000ms), got {other:?}"),
        }

        plugin.on_disable(&ctx);
        match dsp_rx.try_recv().ok() {
            Some(DspCommand::SetCrossfade(cfg)) => assert!(!cfg.enabled),
            other => panic!("expected disabled SetCrossfade, got {other:?}"),
        }
    }
}
