use crate::builtins::compressor::AudioCompressorPlugin;
use crate::builtins::crossfade::CrossfadePlugin;
use crate::builtins::disable_autoplay::DisableAutoplayPlugin;
use crate::builtins::discord_rpc::DiscordRpcPlugin;
use crate::builtins::downloader::DownloaderPlugin;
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
    manager.register(Box::new(DownloaderPlugin::new()));
}
