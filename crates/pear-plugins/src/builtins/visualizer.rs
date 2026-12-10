use pear_audio::DspCommand;

use crate::plugin::{DspSlot, PearPlugin, PluginCategory, PluginContext, PluginMeta, UiSlot};
use crate::schema::{PluginSettings, SettingField, SettingKind};

pub const VISUALIZER_SCHEMA: &[SettingField] = &[SettingField {
    key: "bars",
    label: "Spectrum Bands",
    description: "Number of logarithmic FFT bars rendered in the visualizer.",
    kind: SettingKind::Int {
        default: 32,
        min: 16,
        max: 64,
        step: 8,
        unit: "bars",
    },
}];

/// Resamples a spectrum magnitude slice into `target_bars` normalized values in `0.0..=1.0`.
#[must_use]
pub fn resample_spectrum_bars(source: &[f32], target_bars: usize) -> Vec<f32> {
    let count = target_bars.clamp(8, 64);
    if source.is_empty() {
        return vec![0.0; count];
    }
    if source.len() == count {
        return source.iter().map(|v| v.clamp(0.0, 1.0)).collect();
    }

    let mut out = Vec::with_capacity(count);
    let max_src = (source.len() - 1) as f32;
    for i in 0..count {
        let t = (i as f32) / ((count - 1).max(1) as f32);
        let pos = t * max_src;
        let lo = (pos.floor() as usize).min(source.len() - 1);
        let hi = (lo + 1).min(source.len() - 1);
        let frac = pos - (lo as f32);
        let value = source[lo] * (1.0 - frac) + source[hi] * frac;
        out.push(value.clamp(0.0, 1.0));
    }
    out
}

/// Real-time FFT audio visualizer plugin toggling `pear-audio` `FftTapProducer`.
#[derive(Default)]
pub struct AudioVisualizerPlugin;

impl AudioVisualizerPlugin {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl PearPlugin for AudioVisualizerPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "audio-visualizer",
            name: "Audio Visualizer",
            category: PluginCategory::Ui,
            description: "Real-time GPU-rendered FFT spectrum via GPUI.",
            default_enabled: false,
            dsp_slot: DspSlot::None,
            ui_slot: UiSlot::AudioVisualizerCanvas,
        }
    }

    fn settings_schema(&self) -> &'static [SettingField] {
        VISUALIZER_SCHEMA
    }

    fn on_enable(&mut self, ctx: &PluginContext, _settings: &PluginSettings) {
        ctx.send_dsp(DspCommand::SetVisualizerEnabled(true));
    }

    fn on_disable(&mut self, ctx: &PluginContext) {
        ctx.send_dsp(DspCommand::SetVisualizerEnabled(false));
    }
}

#[cfg(test)]
mod tests {
    use pear_core::EventBus;

    use super::*;

    #[test]
    fn visualizer_plugin_toggles_fft_tap_in_dsp_pipeline() {
        let (bus, _rx) = EventBus::new();
        let (dsp_tx, dsp_rx) = flume::unbounded();
        let ctx = PluginContext::new(bus, Some(dsp_tx));

        let mut plugin = AudioVisualizerPlugin::new();
        let settings = PluginSettings::from_schema(VISUALIZER_SCHEMA);

        plugin.on_enable(&ctx, &settings);
        assert!(matches!(
            dsp_rx.try_recv().ok(),
            Some(DspCommand::SetVisualizerEnabled(true))
        ));

        plugin.on_disable(&ctx);
        assert!(matches!(
            dsp_rx.try_recv().ok(),
            Some(DspCommand::SetVisualizerEnabled(false))
        ));
    }

    #[test]
    fn resample_spectrum_bars_scales_and_clamps_to_target_count() {
        let resampled = resample_spectrum_bars(&[0.0, 0.5, 1.5], 16);
        assert_eq!(resampled.len(), 16);
        assert!((resampled[0] - 0.0).abs() < 1e-5);
        assert!((resampled[15] - 1.0).abs() < 1e-5);
    }
}
