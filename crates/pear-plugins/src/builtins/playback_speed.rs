use pear_audio::DspCommand;
use pear_core::AppCommand;

use crate::plugin::{DspSlot, PearPlugin, PluginCategory, PluginContext, PluginMeta, UiSlot};
use crate::schema::{PluginSettings, SettingField, SettingKind};

pub const PLAYBACK_SPEED_STEPS: [f32; 7] = [0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0];

pub const PLAYBACK_SPEED_SCHEMA: &[SettingField] = &[SettingField {
    key: "speed",
    label: "Playback Tempo",
    description: "Target audio playback speed multiplier.",
    kind: SettingKind::Float {
        default: 1.0,
        min: 0.5,
        max: 2.0,
        step: 0.25,
        unit: "x",
    },
}];

/// Returns the next standard playback speed step in `PLAYBACK_SPEED_STEPS`, wrapping around to `0.5x`.
#[must_use]
pub fn next_playback_speed(current: f32) -> f32 {
    for &step in &PLAYBACK_SPEED_STEPS {
        if step > current + 0.01 {
            return step;
        }
    }
    PLAYBACK_SPEED_STEPS[0]
}

/// Formats a playback speed multiplier concisely (for example `"1.0x"` or `"1.25x"`).
#[must_use]
pub fn format_playback_speed(speed: f32) -> String {
    let clamped = speed.clamp(0.5, 2.0);
    if ((clamped * 4.0).round() - (clamped * 4.0)).abs() < 0.01
        && ((clamped * 2.0).round() - (clamped * 2.0)).abs() >= 0.01
    {
        format!("{clamped:.2}x")
    } else {
        format!("{clamped:.1}x")
    }
}

/// Playback speed plugin adjusting audio tempo between 0.5x and 2.0x.
#[derive(Default)]
pub struct PlaybackSpeedPlugin;

impl PlaybackSpeedPlugin {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    fn apply_speed(ctx: &PluginContext, speed: f32) {
        let clamped = speed.clamp(0.5, 2.0);
        ctx.send_dsp(DspCommand::SetPlaybackSpeed(clamped));
        ctx.send_command(AppCommand::SetPlaybackSpeed(clamped));
    }
}

impl PearPlugin for PlaybackSpeedPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "playback-speed",
            name: "Playback Speed",
            category: PluginCategory::AudioDsp,
            description: "Adjust playback tempo between 0.5x and 2.0x.",
            default_enabled: false,
            dsp_slot: DspSlot::PlaybackSpeed,
            ui_slot: UiSlot::PlayerBarControl,
        }
    }

    fn settings_schema(&self) -> &'static [SettingField] {
        PLAYBACK_SPEED_SCHEMA
    }

    fn on_enable(&mut self, ctx: &PluginContext, settings: &PluginSettings) {
        let speed = settings.get_f64("speed", 1.0) as f32;
        Self::apply_speed(ctx, speed);
    }

    fn on_disable(&mut self, ctx: &PluginContext) {
        Self::apply_speed(ctx, 1.0);
    }

    fn on_settings_changed(&mut self, ctx: &PluginContext, settings: &PluginSettings) {
        let speed = settings.get_f64("speed", 1.0) as f32;
        Self::apply_speed(ctx, speed);
    }
}

#[cfg(test)]
mod tests {
    use pear_core::EventBus;
    use serde_json::json;

    use super::*;

    #[test]
    fn next_playback_speed_cycles_and_formats_cleanly() {
        assert!((next_playback_speed(1.0) - 1.25).abs() < 1e-5);
        assert!((next_playback_speed(2.0) - 0.5).abs() < 1e-5);
        assert_eq!(format_playback_speed(1.0), "1.0x");
        assert_eq!(format_playback_speed(1.25), "1.25x");
        assert_eq!(format_playback_speed(1.5), "1.5x");
    }

    #[test]
    fn playback_speed_plugin_updates_dsp_and_resets_on_disable() {
        let (bus, cmd_rx) = EventBus::new();
        let (dsp_tx, dsp_rx) = flume::unbounded();
        let ctx = PluginContext::new(bus, Some(dsp_tx));

        let mut plugin = PlaybackSpeedPlugin::new();
        let mut settings = PluginSettings::from_schema(PLAYBACK_SPEED_SCHEMA);
        settings.set_raw("speed", json!(1.5));

        plugin.on_enable(&ctx, &settings);
        match dsp_rx.try_recv().ok() {
            Some(DspCommand::SetPlaybackSpeed(s)) => assert!((s - 1.5).abs() < 1e-5),
            other => panic!("expected SetPlaybackSpeed(1.5), got {other:?}"),
        }
        assert!(matches!(
            cmd_rx.try_recv().ok(),
            Some(AppCommand::SetPlaybackSpeed(s)) if (s - 1.5).abs() < 1e-5
        ));

        plugin.on_disable(&ctx);
        match dsp_rx.try_recv().ok() {
            Some(DspCommand::SetPlaybackSpeed(s)) => assert!((s - 1.0).abs() < 1e-5),
            other => panic!("expected reset SetPlaybackSpeed(1.0), got {other:?}"),
        }
    }
}
