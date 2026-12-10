use pear_audio::DspCommand;

use crate::plugin::{DspSlot, PearPlugin, PluginCategory, PluginContext, PluginMeta, UiSlot};
use crate::schema::{PluginSettings, SettingField, SettingKind};

pub const PRECISE_VOLUME_SCHEMA: &[SettingField] = &[
    SettingField {
        key: "exponential_curve",
        label: "Exponential Volume Curve",
        description: "Use perceptual logarithmic scaling for smoother low-volume control.",
        kind: SettingKind::Bool { default: true },
    },
    SettingField {
        key: "step_percent",
        label: "Volume Step",
        description: "Volume increment per button or scroll step.",
        kind: SettingKind::Int {
            default: 2,
            min: 1,
            max: 10,
            step: 1,
            unit: "%",
        },
    },
];

/// Steps linear UI volume (`0.0..=1.0`) by `delta_steps * step_percent%`, clamped to `0.0..=1.0`.
#[must_use]
pub fn step_volume(current_volume: f32, delta_steps: i32, step_percent: i64) -> f32 {
    let pct = step_percent.clamp(1, 20) as f32;
    let delta = (delta_steps as f32) * (pct / 100.0);
    ((current_volume + delta) * 100.0).round().clamp(0.0, 100.0) / 100.0
}

/// Exponential perceptual volume curve and fine-grained volume stepping plugin.
#[derive(Default)]
pub struct PreciseVolumePlugin;

impl PreciseVolumePlugin {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl PearPlugin for PreciseVolumePlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "precise-volume",
            name: "Exponential & Precise Volume",
            category: PluginCategory::AudioDsp,
            description: "Logarithmic volume curve with fine-grained scroll wheel steps.",
            default_enabled: true,
            dsp_slot: DspSlot::VolumeCurve,
            ui_slot: UiSlot::PlayerBarControl,
        }
    }

    fn settings_schema(&self) -> &'static [SettingField] {
        PRECISE_VOLUME_SCHEMA
    }

    fn on_enable(&mut self, ctx: &PluginContext, settings: &PluginSettings) {
        let exponential = settings.get_bool("exponential_curve", true);
        ctx.send_dsp(DspCommand::SetExponentialVolume(exponential));
    }

    fn on_disable(&mut self, ctx: &PluginContext) {
        ctx.send_dsp(DspCommand::SetExponentialVolume(false));
    }

    fn on_settings_changed(&mut self, ctx: &PluginContext, settings: &PluginSettings) {
        let exponential = settings.get_bool("exponential_curve", true);
        ctx.send_dsp(DspCommand::SetExponentialVolume(exponential));
    }
}

#[cfg(test)]
mod tests {
    use pear_core::EventBus;
    use serde_json::json;

    use super::*;

    #[test]
    fn step_volume_applies_fine_increments_and_clamps() {
        assert!((step_volume(0.50, 1, 2) - 0.52).abs() < 1e-5);
        assert!((step_volume(0.50, -3, 2) - 0.44).abs() < 1e-5);
        assert!((step_volume(0.99, 2, 5) - 1.0).abs() < 1e-5);
        assert!((step_volume(0.01, -2, 5) - 0.0).abs() < 1e-5);
    }

    #[test]
    fn precise_volume_plugin_toggles_exponential_dsp_curve() {
        let (bus, _rx) = EventBus::new();
        let (dsp_tx, dsp_rx) = flume::unbounded();
        let ctx = PluginContext::new(bus, Some(dsp_tx));

        let mut plugin = PreciseVolumePlugin::new();
        let mut settings = PluginSettings::from_schema(PRECISE_VOLUME_SCHEMA);
        plugin.on_enable(&ctx, &settings);
        assert!(matches!(
            dsp_rx.try_recv().ok(),
            Some(DspCommand::SetExponentialVolume(true))
        ));

        settings.set_raw("exponential_curve", json!(false));
        plugin.on_settings_changed(&ctx, &settings);
        assert!(matches!(
            dsp_rx.try_recv().ok(),
            Some(DspCommand::SetExponentialVolume(false))
        ));

        plugin.on_disable(&ctx);
        assert!(matches!(
            dsp_rx.try_recv().ok(),
            Some(DspCommand::SetExponentialVolume(false))
        ));
    }
}
