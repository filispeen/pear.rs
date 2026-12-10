use crate::builtins::compressor::AudioCompressorPlugin;
use crate::builtins::crossfade::CrossfadePlugin;
use crate::builtins::disable_autoplay::DisableAutoplayPlugin;
use crate::builtins::discord_rpc::DiscordRpcPlugin;
use crate::builtins::equalizer::EqualizerPlugin;
use crate::builtins::notifications::NotificationsPlugin;
use crate::builtins::playback_speed::PlaybackSpeedPlugin;
use crate::builtins::precise_volume::PreciseVolumePlugin;
use crate::builtins::scrobbler::ScrobblerPlugin;
use crate::builtins::skip_disliked::SkipDislikedPlugin;
use crate::builtins::skip_silences::SkipSilencesPlugin;
use crate::builtins::sponsorblock::SponsorBlockPlugin;
use crate::builtins::synced_lyrics::{SharedLyricsStore, SyncedLyricsPlugin};
use crate::builtins::visualizer::AudioVisualizerPlugin;
use crate::manager::PluginManager;
use crate::plugin::{DspSlot, PearPlugin, PluginCategory, PluginMeta, UiSlot};
use crate::schema::{SettingField, SettingKind};

const DOWNLOADER_SCHEMA: &[SettingField] = &[SettingField {
    key: "embed_metadata",
    label: "Embed Tags and Cover Art",
    description: "Write title, artist, album, and cover image metadata to downloaded files.",
    kind: SettingKind::Bool { default: true },
}];

struct BuiltinCatalogPlugin {
    meta: PluginMeta,
    schema: &'static [SettingField],
}

impl PearPlugin for BuiltinCatalogPlugin {
    fn meta(&self) -> PluginMeta {
        self.meta
    }

    fn settings_schema(&self) -> &'static [SettingField] {
        self.schema
    }
}

/// Registers all 15 built-in PEAR plugins with their metadata, slot declarations, and typed schemas.
pub fn register_builtin_plugins(manager: &mut PluginManager, lyrics_store: SharedLyricsStore) {
    manager.register(Box::new(SponsorBlockPlugin::new()));
    manager.register(Box::new(SyncedLyricsPlugin::new(lyrics_store)));
    manager.register(Box::new(DiscordRpcPlugin::new()));
    manager.register(Box::new(ScrobblerPlugin::new()));
    manager.register(Box::new(EqualizerPlugin::new()));
    manager.register(Box::new(AudioCompressorPlugin::new()));
    manager.register(Box::new(CrossfadePlugin::new()));
    manager.register(Box::new(SkipSilencesPlugin::new()));
    manager.register(Box::new(PreciseVolumePlugin::new()));
    manager.register(Box::new(PlaybackSpeedPlugin::new()));
    manager.register(Box::new(SkipDislikedPlugin::new()));
    manager.register(Box::new(DisableAutoplayPlugin::new()));
    manager.register(Box::new(NotificationsPlugin::new()));
    manager.register(Box::new(AudioVisualizerPlugin::new()));

    let items = [
        (
            PluginMeta {
                id: "downloader",
                name: "Downloader",
                category: PluginCategory::Utilities,
                description: "Save audio streams locally with metadata and cover art.",
                default_enabled: false,
                dsp_slot: DspSlot::None,
                ui_slot: UiSlot::TrackContextAction,
            },
            DOWNLOADER_SCHEMA,
        ),
    ];

    for (meta, schema) in items {
        manager.register(Box::new(BuiltinCatalogPlugin { meta, schema }));
    }
}
