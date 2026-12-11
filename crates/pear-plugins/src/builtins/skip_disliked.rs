use std::collections::HashSet;

use pear_core::{AppCommand, AppEvent, LikeStatus, QueueEntryId, Track, TrackId};

use crate::plugin::{DspSlot, PearPlugin, PluginCategory, PluginContext, PluginMeta, UiSlot};
use crate::schema::PluginSettings;

/// Automatically skips tracks marked as [`LikeStatus::Dislike`] and stops on infinite repeat cycles.
#[derive(Default)]
pub struct SkipDislikedPlugin {
    last_skipped_id: Option<TrackId>,
    skipped_in_cycle: HashSet<TrackId>,
    last_queue_entry_ids: Vec<QueueEntryId>,
}

impl SkipDislikedPlugin {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn clear_state(&mut self) {
        self.last_skipped_id = None;
        self.skipped_in_cycle.clear();
    }

    fn inspect_track(&mut self, ctx: &PluginContext, track: Option<&Track>) {
        let Some(track) = track else {
            self.clear_state();
            return;
        };

        if track.like_status == LikeStatus::Dislike {
            if self.last_skipped_id.as_ref() == Some(&track.id) {
                return;
            }
            if self.skipped_in_cycle.contains(&track.id) {
                self.clear_state();
                ctx.send_command(AppCommand::Stop);
                return;
            }
            self.last_skipped_id = Some(track.id.clone());
            self.skipped_in_cycle.insert(track.id.clone());
            ctx.send_command(AppCommand::NextTrack);
        } else {
            self.clear_state();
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
        self.clear_state();
        self.last_queue_entry_ids.clear();
    }

    fn on_event(&mut self, ctx: &PluginContext, _settings: &PluginSettings, event: &AppEvent) {
        match event {
            AppEvent::TrackChanged(track) => self.inspect_track(ctx, track.as_ref()),
            AppEvent::PlayerStateChanged(snapshot) => {
                self.inspect_track(ctx, snapshot.current_track.as_ref());
            }
            AppEvent::QueueChanged { entries, .. } => {
                let ids: Vec<QueueEntryId> = entries.iter().map(|e| e.entry_id).collect();
                if ids != self.last_queue_entry_ids {
                    self.last_queue_entry_ids = ids;
                    self.clear_state();
                }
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

    #[test]
    fn skip_disliked_does_not_stop_on_repeated_events_for_first_track() {
        let (bus, cmd_rx) = EventBus::new();
        let ctx = PluginContext::new(bus, None);
        let settings = PluginSettings::default();
        let mut plugin = SkipDislikedPlugin::new();

        let mut bad_1 = Track::new(TrackId::new("bad_first"), "Bad First");
        bad_1.like_status = LikeStatus::Dislike;

        plugin.on_event(&ctx, &settings, &AppEvent::TrackChanged(Some(bad_1.clone())));
        assert!(matches!(cmd_rx.try_recv().ok(), Some(AppCommand::NextTrack)));

        let snap = pear_core::PlayerSnapshot {
            current_track: Some(bad_1.clone()),
            ..pear_core::PlayerSnapshot::default()
        };
        plugin.on_event(&ctx, &settings, &AppEvent::PlayerStateChanged(snap));
        plugin.on_event(&ctx, &settings, &AppEvent::TrackChanged(Some(bad_1)));
        assert!(cmd_rx.try_recv().is_err());
    }

    #[test]
    fn skip_disliked_breaks_repeat_all_cycle_across_multiple_disliked_tracks() {
        let (bus, cmd_rx) = EventBus::new();
        let ctx = PluginContext::new(bus, None);
        let settings = PluginSettings::default();
        let mut plugin = SkipDislikedPlugin::new();

        let mut bad_1 = Track::new(TrackId::new("bad_a"), "Bad A");
        bad_1.like_status = LikeStatus::Dislike;
        let mut bad_2 = Track::new(TrackId::new("bad_b"), "Bad B");
        bad_2.like_status = LikeStatus::Dislike;

        plugin.on_event(&ctx, &settings, &AppEvent::TrackChanged(Some(bad_1.clone())));
        assert!(matches!(cmd_rx.try_recv().ok(), Some(AppCommand::NextTrack)));

        plugin.on_event(&ctx, &settings, &AppEvent::TrackChanged(Some(bad_2)));
        assert!(matches!(cmd_rx.try_recv().ok(), Some(AppCommand::NextTrack)));

        // RepeatMode::All wraps back to bad_1: breaks the cycle with Stop and clears state.
        plugin.on_event(&ctx, &settings, &AppEvent::TrackChanged(Some(bad_1.clone())));
        assert!(matches!(cmd_rx.try_recv().ok(), Some(AppCommand::Stop)));
        assert!(plugin.last_skipped_id.is_none());
        assert!(plugin.skipped_in_cycle.is_empty());

        // QueueChanged with different entries resets cycle tracking.
        let initial_entries = vec![pear_core::QueueEntry::new(bad_1.clone())];
        plugin.on_event(
            &ctx,
            &settings,
            &AppEvent::QueueChanged {
                entries: initial_entries,
                current_index: Some(0),
            },
        );
        plugin.on_event(&ctx, &settings, &AppEvent::TrackChanged(Some(bad_1)));
        assert!(matches!(cmd_rx.try_recv().ok(), Some(AppCommand::NextTrack)));
        plugin.on_event(
            &ctx,
            &settings,
            &AppEvent::QueueChanged {
                entries: Vec::new(),
                current_index: None,
            },
        );
        assert!(plugin.last_skipped_id.is_none());
        assert!(plugin.skipped_in_cycle.is_empty());
    }

    #[test]
    fn skip_disliked_breaks_cycle_when_queue_changed_only_moves_current_index() {
        use pear_core::QueueEntry;

        let (bus, cmd_rx) = EventBus::new();
        let ctx = PluginContext::new(bus, None);
        let settings = PluginSettings::default();
        let mut plugin = SkipDislikedPlugin::new();

        let mut bad_1 = Track::new(TrackId::new("bad_idx_a"), "Bad A");
        bad_1.like_status = LikeStatus::Dislike;
        let mut bad_2 = Track::new(TrackId::new("bad_idx_b"), "Bad B");
        bad_2.like_status = LikeStatus::Dislike;

        let entries = vec![
            QueueEntry::new(bad_1.clone()),
            QueueEntry::new(bad_2.clone()),
        ];

        // Index 0 -> NextTrack
        plugin.on_event(
            &ctx,
            &settings,
            &AppEvent::QueueChanged {
                entries: entries.clone(),
                current_index: Some(0),
            },
        );
        plugin.on_event(&ctx, &settings, &AppEvent::TrackChanged(Some(bad_1.clone())));
        assert!(matches!(cmd_rx.try_recv().ok(), Some(AppCommand::NextTrack)));

        // Index 1 (same entry IDs) -> NextTrack
        plugin.on_event(
            &ctx,
            &settings,
            &AppEvent::QueueChanged {
                entries: entries.clone(),
                current_index: Some(1),
            },
        );
        plugin.on_event(&ctx, &settings, &AppEvent::TrackChanged(Some(bad_2)));
        assert!(matches!(cmd_rx.try_recv().ok(), Some(AppCommand::NextTrack)));

        // RepeatMode::All wraps back to index 0 (same entry IDs) -> Stop
        plugin.on_event(
            &ctx,
            &settings,
            &AppEvent::QueueChanged {
                entries,
                current_index: Some(0),
            },
        );
        plugin.on_event(&ctx, &settings, &AppEvent::TrackChanged(Some(bad_1)));
        assert!(matches!(cmd_rx.try_recv().ok(), Some(AppCommand::Stop)));
        assert!(plugin.last_skipped_id.is_none());
        assert!(plugin.skipped_in_cycle.is_empty());
    }
}
