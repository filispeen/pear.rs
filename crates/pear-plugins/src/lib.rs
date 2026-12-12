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
pub use builtins::skip_silences::{
    SkipSilencesPlugin, build_silence_config, silence_skip_speed_multiplier,
};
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

/// Returns the system keyring key used to store a secret plugin setting.
#[must_use]
pub fn plugin_secret_key(plugin_id: &str, key: &str) -> String {
    format!("plugin:{plugin_id}:{key}")
}

/// Builds read-only [`PluginDescriptor`] snapshots for all built-in plugins from a [`pear_core::PluginsConfig`].
///
/// This does not invoke any plugin lifecycle hooks and is safe to call on the UI thread.
#[must_use]
pub fn builtin_plugin_descriptors(config: &pear_core::PluginsConfig) -> Vec<PluginDescriptor> {
    let mut manager = PluginManager::new();
    register_builtin_plugins(&mut manager, new_shared_lyrics_store());
    manager
        .descriptors()
        .into_iter()
        .map(|mut desc| {
            desc.enabled = config
                .enabled
                .get(desc.meta.id)
                .copied()
                .unwrap_or(desc.meta.default_enabled);
            if let Some(raw) = config.settings.get(desc.meta.id) {
                desc.settings.merge_json(desc.meta.id, desc.schema, raw);
            }
            desc
        })
        .collect()
}

/// Returns all `(plugin_id, setting_key)` pairs marked `secret: true` across built-in plugin schemas.
#[must_use]
pub fn builtin_secret_setting_keys() -> Vec<(&'static str, &'static str)> {
    let mut manager = PluginManager::new();
    register_builtin_plugins(&mut manager, new_shared_lyrics_store());

    let mut keys = Vec::new();
    for desc in manager.descriptors() {
        for field in desc.schema {
            if matches!(field.kind, SettingKind::Text { secret: true, .. }) {
                keys.push((desc.meta.id, field.key));
            }
        }
    }
    keys
}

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

    #[test]
    fn export_config_strips_secret_fields_and_keys_are_discoverable() {
        assert_eq!(
            plugin_secret_key("scrobbler", "lastfm_api_secret"),
            "plugin:scrobbler:lastfm_api_secret"
        );
        assert_eq!(
            builtin_secret_setting_keys(),
            vec![("scrobbler", "lastfm_api_secret")]
        );

        let (bus, _rx) = EventBus::new();
        let ctx = PluginContext::new(bus, None);
        let mut manager = PluginManager::new();
        manager.register(Box::new(ScrobblerPlugin::new()));
        let _ = manager.update_setting("scrobbler", "lastfm_api_key", json!("pub-key"), &ctx);
        let _ = manager.update_setting("scrobbler", "lastfm_api_secret", json!("top-secret"), &ctx);

        let exported = manager.export_config();
        let scrobbler_obj = exported
            .settings
            .get("scrobbler")
            .and_then(serde_json::Value::as_object);
        assert!(scrobbler_obj.is_some());
        if let Some(obj) = scrobbler_obj {
            assert_eq!(obj.get("lastfm_api_key"), Some(&json!("pub-key")));
            assert!(!obj.contains_key("lastfm_api_secret"));
        }
    }

    #[test]
    fn apply_config_and_notify_settings_changed_invoke_callback_when_enabled() {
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

        // Disabled plugin ignores notify_settings_changed.
        manager.notify_settings_changed("spy", &ctx);
        assert_eq!(settings_updates.load(Ordering::SeqCst), 0);

        let mut cfg = AppConfig::default();
        cfg.set_plugin_enabled("spy", true);
        cfg.plugins.settings.insert("spy".to_owned(), json!({ "gain": 3.0 }));
        manager.apply_config(&cfg, &ctx);
        assert_eq!(enables.load(Ordering::SeqCst), 1);
        assert_eq!(settings_updates.load(Ordering::SeqCst), 0);

        // Re-applying config with settings while already enabled invokes on_settings_changed.
        cfg.plugins.settings.insert("spy".to_owned(), json!({ "gain": 6.0 }));
        manager.apply_config(&cfg, &ctx);
        assert_eq!(enables.load(Ordering::SeqCst), 1);
        assert_eq!(settings_updates.load(Ordering::SeqCst), 1);

        // Explicit notify_settings_changed also triggers callback while enabled.
        manager.notify_settings_changed("spy", &ctx);
        assert_eq!(settings_updates.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn hot_enabling_sponsorblock_and_synced_lyrics_replays_last_track() -> PluginResult<()> {
        use pear_core::{AppCommand, SponsorCategory, SponsorSegment, Track, TrackId};

        let (bus, cmd_rx) = EventBus::new();
        let ctx = PluginContext::new(bus, None);
        let lyrics_store = new_shared_lyrics_store();

        let mut manager = PluginManager::new();
        manager.register(Box::new(SponsorBlockPlugin::new()));
        manager.register(Box::new(SyncedLyricsPlugin::new(lyrics_store.clone())));

        let track = Track::new(TrackId::new("hot_enable_1"), "Hot Enable Song");
        manager.dispatch_event(&AppEvent::TrackChanged(Some(track.clone())), &ctx);

        // Both plugins are disabled initially, so lyrics store remains Idle.
        assert_eq!(
            lyrics_store.lock().ok().as_deref(),
            Some(&LyricsState::Idle)
        );

        // Hot-enabling SyncedLyrics replays TrackChanged and transitions to Loading.
        assert!(manager.set_enabled("synced-lyrics", true, &ctx)?);
        assert_eq!(
            lyrics_store.lock().ok().as_deref(),
            Some(&LyricsState::Loading(track.id.clone()))
        );

        // Hot-enabling SponsorBlock replays TrackChanged so loaded segments match active_track_id.
        assert!(manager.set_enabled("sponsorblock", true, &ctx)?);
        manager.dispatch_event(
            &AppEvent::SponsorSegmentsLoaded {
                track_id: track.id,
                segments: vec![SponsorSegment {
                    start_ms: 10_000,
                    end_ms: 25_000,
                    category: SponsorCategory::MusicOfftopic,
                }],
            },
            &ctx,
        );
        manager.dispatch_event(
            &AppEvent::PlaybackPositionTick {
                position_ms: 12_000,
                duration_ms: 180_000,
            },
            &ctx,
        );
        assert!(matches!(
            cmd_rx.try_recv().ok(),
            Some(AppCommand::SeekTo { position_ms: 25_000 })
        ));

        Ok(())
    }
}
