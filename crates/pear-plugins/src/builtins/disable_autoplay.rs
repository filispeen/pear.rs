use pear_core::{AppCommand, AppEvent, PlaybackStatus, TrackId};

use crate::plugin::{DspSlot, PearPlugin, PluginCategory, PluginContext, PluginMeta, UiSlot};
use crate::schema::PluginSettings;

/// Keeps newly loaded tracks paused until the user explicitly starts playback.
#[derive(Default)]
pub struct DisableAutoplayPlugin {
    pending_pause_track: Option<TrackId>,
    paused_track: Option<TrackId>,
}

impl DisableAutoplayPlugin {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl PearPlugin for DisableAutoplayPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "disable-autoplay",
            name: "Disable Autoplay",
            category: PluginCategory::Playback,
            description: "Start newly selected tracks or startup state paused.",
            default_enabled: false,
            dsp_slot: DspSlot::None,
            ui_slot: UiSlot::None,
        }
    }

    fn on_disable(&mut self, _ctx: &PluginContext) {
        self.pending_pause_track = None;
        self.paused_track = None;
    }

    fn on_event(&mut self, ctx: &PluginContext, _settings: &PluginSettings, event: &AppEvent) {
        match event {
            AppEvent::TrackChanged(Some(track)) => {
                if self.paused_track.as_ref() != Some(&track.id) {
                    self.pending_pause_track = Some(track.id.clone());
                }
            }
            AppEvent::TrackChanged(None) => {
                self.pending_pause_track = None;
                self.paused_track = None;
            }
            AppEvent::PlayerStateChanged(snapshot) => {
                let Some(track) = &snapshot.current_track else {
                    self.pending_pause_track = None;
                    self.paused_track = None;
                    return;
                };
                if snapshot.status == PlaybackStatus::Playing
                    && self.pending_pause_track.as_ref() == Some(&track.id)
                {
                    self.pending_pause_track = None;
                    self.paused_track = Some(track.id.clone());
                    ctx.send_command(AppCommand::Pause);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use pear_core::{EventBus, PlayerSnapshot, Track};

    use super::*;

    #[test]
    fn disable_autoplay_pauses_once_per_new_track_without_blocking_manual_play() {
        let (bus, cmd_rx) = EventBus::new();
        let ctx = PluginContext::new(bus, None);
        let settings = PluginSettings::default();
        let mut plugin = DisableAutoplayPlugin::new();

        let track = Track::new(TrackId::new("ap_1"), "Autoplay Track");
        plugin.on_event(&ctx, &settings, &AppEvent::TrackChanged(Some(track.clone())));

        let snap = PlayerSnapshot {
            current_track: Some(track.clone()),
            status: PlaybackStatus::Playing,
            ..Default::default()
        };

        // First transition to Playing pauses the newly loaded track.
        plugin.on_event(&ctx, &settings, &AppEvent::PlayerStateChanged(snap.clone()));
        assert!(matches!(cmd_rx.try_recv().ok(), Some(AppCommand::Pause)));

        // Subsequent Playing event (user pressed Play manually) is NOT interrupted.
        plugin.on_event(&ctx, &settings, &AppEvent::PlayerStateChanged(snap));
        assert!(cmd_rx.try_recv().is_err());
    }
}
