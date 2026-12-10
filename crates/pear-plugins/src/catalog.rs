use crate::builtins::compressor::AudioCompressorPlugin;
use crate::builtins::discord_rpc::DiscordRpcPlugin;
use crate::builtins::equalizer::EqualizerPlugin;
use crate::builtins::scrobbler::ScrobblerPlugin;
use crate::builtins::sponsorblock::SponsorBlockPlugin;
use crate::builtins::synced_lyrics::{SharedLyricsStore, SyncedLyricsPlugin};
use crate::manager::PluginManager;
use crate::plugin::{DspSlot, PearPlugin, PluginCategory, PluginMeta, UiSlot};
use crate::schema::{SettingField, SettingKind};

const CROSSFADE_SCHEMA: &[SettingField] = &[SettingField {
    key: "duration_sec",
    label: "Crossfade Duration",
    description: "Overlap duration between consecutive tracks.",
    kind: SettingKind::Int {
        default: 4,
        min: 1,
        max: 12,
        step: 1,
        unit: "s",
    },
}];

const SKIP_SILENCES_SCHEMA: &[SettingField] = &[SettingField {
    key: "threshold_db",
    label: "Silence Threshold",
    description: "Audio level below which frames count as silence.",
    kind: SettingKind::Float {
        default: -48.0,
        min: -70.0,
        max: -20.0,
        step: 2.0,
        unit: "dB",
    },
}];

const PRECISE_VOLUME_SCHEMA: &[SettingField] = &[
    SettingField {
        key: "exponential_curve",
        label: "Exponential Volume Curve",
        description: "Use perceptual logarithmic scaling for smoother low-volume control.",
        kind: SettingKind::Bool { default: true },
    },
    SettingField {
        key: "step_percent",
        label: "Wheel Step",
        description: "Volume increment per scroll step.",
        kind: SettingKind::Int {
            default: 2,
            min: 1,
            max: 10,
            step: 1,
            unit: "%",
        },
    },
];

const PLAYBACK_SPEED_SCHEMA: &[SettingField] = &[SettingField {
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

const NOTIFICATIONS_SCHEMA: &[SettingField] = &[SettingField {
    key: "show_cover",
    label: "Include Cover Art",
    description: "Attach cached album artwork to OS track-change notifications.",
    kind: SettingKind::Bool { default: true },
}];

const VISUALIZER_SCHEMA: &[SettingField] = &[SettingField {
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

    let items = [
        (
            PluginMeta {
                id: "crossfade",
                name: "Crossfade",
                category: PluginCategory::AudioDsp,
                description: "Smooth overlap transitions between tracks (1 to 12 seconds).",
                default_enabled: false,
                dsp_slot: DspSlot::Crossfade,
                ui_slot: UiSlot::None,
            },
            CROSSFADE_SCHEMA,
        ),
        (
            PluginMeta {
                id: "skip-silences",
                name: "Skip Silences",
                category: PluginCategory::AudioDsp,
                description: "Detect and skip leading or trailing silence by dBFS threshold.",
                default_enabled: false,
                dsp_slot: DspSlot::SilenceSkip,
                ui_slot: UiSlot::None,
            },
            SKIP_SILENCES_SCHEMA,
        ),
        (
            PluginMeta {
                id: "precise-volume",
                name: "Exponential & Precise Volume",
                category: PluginCategory::AudioDsp,
                description: "Logarithmic volume curve with fine-grained scroll wheel steps.",
                default_enabled: true,
                dsp_slot: DspSlot::VolumeCurve,
                ui_slot: UiSlot::PlayerBarControl,
            },
            PRECISE_VOLUME_SCHEMA,
        ),
        (
            PluginMeta {
                id: "playback-speed",
                name: "Playback Speed",
                category: PluginCategory::AudioDsp,
                description: "Adjust playback tempo between 0.5x and 2.0x.",
                default_enabled: false,
                dsp_slot: DspSlot::PlaybackSpeed,
                ui_slot: UiSlot::PlayerBarControl,
            },
            PLAYBACK_SPEED_SCHEMA,
        ),
        (
            PluginMeta {
                id: "skip-disliked",
                name: "Skip Disliked Songs",
                category: PluginCategory::Playback,
                description: "Automatically skip tracks marked as Disliked.",
                default_enabled: true,
                dsp_slot: DspSlot::None,
                ui_slot: UiSlot::None,
            },
            &[] as &[SettingField],
        ),
        (
            PluginMeta {
                id: "disable-autoplay",
                name: "Disable Autoplay",
                category: PluginCategory::Playback,
                description: "Start newly selected tracks or startup state paused.",
                default_enabled: false,
                dsp_slot: DspSlot::None,
                ui_slot: UiSlot::None,
            },
            &[] as &[SettingField],
        ),
        (
            PluginMeta {
                id: "notifications",
                name: "Notifications",
                category: PluginCategory::Integrations,
                description: "Native OS track-change notifications with cover art.",
                default_enabled: true,
                dsp_slot: DspSlot::None,
                ui_slot: UiSlot::None,
            },
            NOTIFICATIONS_SCHEMA,
        ),
        (
            PluginMeta {
                id: "audio-visualizer",
                name: "Audio Visualizer",
                category: PluginCategory::Ui,
                description: "Real-time GPU-rendered FFT spectrum via GPUI Canvas.",
                default_enabled: false,
                dsp_slot: DspSlot::None,
                ui_slot: UiSlot::AudioVisualizerCanvas,
            },
            VISUALIZER_SCHEMA,
        ),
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
