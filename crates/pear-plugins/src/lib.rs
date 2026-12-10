pub mod builtins;
pub mod catalog;
pub mod error;
pub mod manager;
pub mod plugin;
pub mod schema;

pub use builtins::compressor::{AudioCompressorPlugin, build_compressor_config};
pub use builtins::equalizer::{EqualizerPlugin, parse_eq_preset, read_custom_eq_gains};
pub use builtins::crossfade::{CrossfadePlugin, build_crossfade_config};
pub use builtins::disable_autoplay::DisableAutoplayPlugin;
pub use builtins::discord_rpc::{
    DiscordPresencePayload, DiscordRpcPlugin, build_presence_payload,
};
pub use builtins::downloader::{
    DownloaderPlugin, build_unique_output_path, extension_for_stream, parse_download_quality,
    resolve_output_dir, sanitize_filename_component,
};
pub use builtins::notifications::{NotificationsPlugin, format_notification_text};
pub use builtins::playback_speed::{
    PLAYBACK_SPEED_STEPS, PlaybackSpeedPlugin, format_playback_speed, next_playback_speed,
};
pub use builtins::precise_volume::{PreciseVolumePlugin, step_volume};
pub use builtins::scrobbler::{
    ScrobblerPlugin, build_listenbrainz_single_payload, lastfm_api_signature, md5_hex,
    should_scrobble,
};
pub use builtins::skip_disliked::SkipDislikedPlugin;
pub use builtins::skip_silences::{SkipSilencesPlugin, build_silence_config};
pub use builtins::sponsorblock::{SponsorBlockPlugin, parse_sponsorblock_json};
pub use builtins::synced_lyrics::{
    LyricLine, LyricsSnapshot, LyricsState, SharedLyricsStore, SyncedLyricsPlugin,
    active_line_index, new_shared_lyrics_store, parse_lrc,
};
pub use builtins::visualizer::{AudioVisualizerPlugin, resample_spectrum_bars};
pub use catalog::register_builtin_plugins;
pub use error::{PluginError, PluginResult};
pub use manager::{PluginDescriptor, PluginManager};
pub use plugin::{DspSlot, PearPlugin, PluginCategory, PluginContext, PluginMeta, UiSlot};
pub use schema::{PluginSettings, SettingField, SettingKind};

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use pear_core::{AppConfig, AppEvent, EventBus};
    use serde_json::json;

    use super::*;

    const TEST_SCHEMA: &[SettingField] = &[
        SettingField {
            key: "gain",
            label: "Gain",
            description: "Output gain in dB.",
            kind: SettingKind::Float {
                default: 0.0,
                min: -12.0,
                max: 12.0,
                step: 1.0,
                unit: "dB",
            },
        },
        SettingField {
            key: "mode",
            label: "Mode",
            description: "Operating mode.",
            kind: SettingKind::Select {
                default: "auto",
                options: &["auto", "manual"],
            },
        },
    ];

    struct SpyPlugin {
        enables: Arc<AtomicUsize>,
        disables: Arc<AtomicUsize>,
        settings_updates: Arc<AtomicUsize>,
        events: Arc<AtomicUsize>,
    }

    impl PearPlugin for SpyPlugin {
        fn meta(&self) -> PluginMeta {
            PluginMeta {
                id: "spy",
                name: "Spy Plugin",
                category: PluginCategory::Utilities,
                description: "Test spy plugin",
                default_enabled: false,
                dsp_slot: DspSlot::None,
                ui_slot: UiSlot::None,
            }
        }

        fn settings_schema(&self) -> &'static [SettingField] {
            TEST_SCHEMA
        }

        fn on_enable(&mut self, _ctx: &PluginContext, _settings: &PluginSettings) {
            self.enables.fetch_add(1, Ordering::SeqCst);
        }

        fn on_disable(&mut self, _ctx: &PluginContext) {
            self.disables.fetch_add(1, Ordering::SeqCst);
        }

        fn on_settings_changed(&mut self, _ctx: &PluginContext, _settings: &PluginSettings) {
            self.settings_updates.fetch_add(1, Ordering::SeqCst);
        }

        fn on_event(&mut self, _ctx: &PluginContext, _settings: &PluginSettings, _event: &AppEvent) {
            self.events.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn hot_toggle_and_event_dispatch_follow_lifecycle_rules() {
        let (bus, _rx) = EventBus::new();
        let ctx = PluginContext::new(bus, None);

        let enables = Arc::new(AtomicUsize::new(0));
        let disables = Arc::new(AtomicUsize::new(0));
        let settings_updates = Arc::new(AtomicUsize::new(0));
        let events = Arc::new(AtomicUsize::new(0));

        let mut manager = PluginManager::new();
        manager.register(Box::new(SpyPlugin {
            enables: Arc::clone(&enables),
            disables: Arc::clone(&disables),
            settings_updates: Arc::clone(&settings_updates),
            events: Arc::clone(&events),
        }));
        manager.apply_config(&AppConfig::default(), &ctx);

        // Disabled plugin ignores events.
        manager.dispatch_event(&AppEvent::TrackChanged(None), &ctx);
        assert_eq!(events.load(Ordering::SeqCst), 0);

        // Hot-enable triggers on_enable once; duplicate enable is a no-op.
        assert_eq!(manager.set_enabled("spy", true, &ctx).ok(), Some(true));
        assert_eq!(manager.set_enabled("spy", true, &ctx).ok(), Some(false));
        assert_eq!(enables.load(Ordering::SeqCst), 1);

        // Enabled plugin receives events and settings updates.
        manager.dispatch_event(&AppEvent::TrackChanged(None), &ctx);
        assert_eq!(events.load(Ordering::SeqCst), 1);

        let clamped = manager.update_setting("spy", "gain", json!(99.0), &ctx);
        assert_eq!(clamped.ok(), Some(json!(12.0)));
        assert_eq!(settings_updates.load(Ordering::SeqCst), 1);

        // Invalid select option is rejected.
        assert!(manager.update_setting("spy", "mode", json!("invalid"), &ctx).is_err());

        // Hot-disable triggers on_disable and stops event delivery.
        assert_eq!(manager.set_enabled("spy", false, &ctx).ok(), Some(true));
        assert_eq!(disables.load(Ordering::SeqCst), 1);
        manager.dispatch_event(&AppEvent::TrackChanged(None), &ctx);
        assert_eq!(events.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn builtin_catalog_registers_all_15_unique_plugins() {
        let mut manager = PluginManager::new();
        register_builtin_plugins(&mut manager, new_shared_lyrics_store());
        let descriptors = manager.descriptors();
        assert_eq!(descriptors.len(), 15);

        let unique_ids: HashSet<&str> = descriptors.iter().map(|d| d.meta.id).collect();
        assert_eq!(unique_ids.len(), 15);
    }
}
