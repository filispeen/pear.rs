use pear_core::{AppCommand, AppEvent, LikeStatus, Track, TrackId};

use crate::plugin::{DspSlot, PearPlugin, PluginCategory, PluginContext, PluginMeta, UiSlot};
use crate::schema::PluginSettings;

/// Automatically skips tracks marked as [`LikeStatus::Dislike`], deduplicated per track ID.
#[derive(Default)]
pub struct SkipDislikedPlugin {
    last_skipped_id: Option<TrackId>,
}

impl SkipDislikedPlugin {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn inspect_track(&mut self, ctx: &PluginContext, track: Option<&Track>) {
        let Some(track) = track else {
            self.last_skipped_id = None;
            return;
        };

        if track.like_status == LikeStatus::Dislike {
            if self.last_skipped_id.as_ref() != Some(&track.id) {
                self.last_skipped_id = Some(track.id.clone());
                ctx.send_command(AppCommand::NextTrack);
            }
        } else if self.last_skipped_id.as_ref() == Some(&track.id) {
            self.last_skipped_id = None;
        }
    }
}

impl PearPlugin for SkipDislikedPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "skip-disliked",
            name: "Skip Disliked Songs",
            category: PluginCategory::Playback,
            description: "Automatically skip tracks marked as Disliked.",
            default_enabled: true,
            dsp_slot: DspSlot::None,
            ui_slot: UiSlot::None,
        }
    }

    fn on_disable(&mut self, _ctx: &PluginContext) {
        self.last_skipped_id = None;
    }

    fn on_event(&mut self, ctx: &PluginContext, _settings: &PluginSettings, event: &AppEvent) {
        match event {
            AppEvent::TrackChanged(track) => self.inspect_track(ctx, track.as_ref()),
            AppEvent::PlayerStateChanged(snapshot) => {
                self.inspect_track(ctx, snapshot.current_track.as_ref());
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use pear_core::EventBus;

    use super::*;

    #[test]
    fn skip_disliked_emits_next_track_once_for_disliked_song() {
        let (bus, cmd_rx) = EventBus::new();
        let ctx = PluginContext::new(bus, None);
        let settings = PluginSettings::default();
        let mut plugin = SkipDislikedPlugin::new();

        let mut disliked = Track::new(TrackId::new("bad_1"), "Disliked Track");
        disliked.like_status = LikeStatus::Dislike;

        plugin.on_event(&ctx, &settings, &AppEvent::TrackChanged(Some(disliked.clone())));
        assert!(matches!(cmd_rx.try_recv().ok(), Some(AppCommand::NextTrack)));

        // Repeated event for the same disliked track does not spam NextTrack.
        plugin.on_event(&ctx, &settings, &AppEvent::TrackChanged(Some(disliked)));
        assert!(cmd_rx.try_recv().is_err());
    }

    #[test]
    fn skip_disliked_ignores_liked_and_indifferent_tracks() {
        let (bus, cmd_rx) = EventBus::new();
        let ctx = PluginContext::new(bus, None);
        let settings = PluginSettings::default();
        let mut plugin = SkipDislikedPlugin::new();

        let mut liked = Track::new(TrackId::new("good_1"), "Good Track");
        liked.like_status = LikeStatus::Like;

        plugin.on_event(&ctx, &settings, &AppEvent::TrackChanged(Some(liked)));
        assert!(cmd_rx.try_recv().is_err());
    }
}
