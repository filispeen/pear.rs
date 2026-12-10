use crate::manager::PluginManager;
use crate::plugin::{DspSlot, PearPlugin, PluginCategory, PluginMeta, UiSlot};
use crate::schema::{SettingField, SettingKind};

const SPONSORBLOCK_SCHEMA: &[SettingField] = &[
    SettingField {
        key: "skip_music_offtopic",
        label: "Skip Non-Music Sections",
        description: "Automatically jump past non-music video segments.",
        kind: SettingKind::Bool { default: true },
    },
    SettingField {
        key: "skip_intro_outro",
        label: "Skip Intros and Outros",
        description: "Automatically skip intro and outro segments when marked.",
        kind: SettingKind::Bool { default: true },
    },
];

const LYRICS_SCHEMA: &[SettingField] = &[
    SettingField {
        key: "auto_scroll",
        label: "Auto-Scroll Lyrics",
        description: "Keep the active lyric line centered during playback.",
        kind: SettingKind::Bool { default: true },
    },
    SettingField {
        key: "provider",
        label: "Primary Provider",
        description: "Preferred lyrics source before falling back to YouTube Music.",
        kind: SettingKind::Select {
            default: "lrclib",
            options: &["lrclib", "ytmusic"],
        },
    },
];

const DISCORD_RPC_SCHEMA: &[SettingField] = &[SettingField {
    key: "show_elapsed",
    label: "Show Elapsed Timer",
    description: "Display remaining or elapsed track timestamps in Discord status.",
    kind: SettingKind::Bool { default: true },
}];

const SCROBBLER_SCHEMA: &[SettingField] = &[
    SettingField {
        key: "provider",
        label: "Scrobble Service",
        description: "Target listening history service.",
        kind: SettingKind::Select {
            default: "lastfm",
            options: &["lastfm", "listenbrainz"],
        },
    },
    SettingField {
        key: "min_percent",
        label: "Scrobble Threshold",
        description: "Percentage of track played before recording a scrobble.",
        kind: SettingKind::Int {
            default: 50,
            min: 25,
            max: 95,
            step: 5,
            unit: "%",
        },
    },
];

const EQUALIZER_SCHEMA: &[SettingField] = &[SettingField {
    key: "preset",
    label: "EQ Preset",
    description: "Active 10-band parametric equalizer curve.",
    kind: SettingKind::Select {
        default: "Flat",
        options: &["Flat", "BassBoost", "Vocal", "Rock", "Electronic"],
    },
}];

const COMPRESSOR_SCHEMA: &[SettingField] = &[
    SettingField {
        key: "threshold_db",
        label: "Threshold",
        description: "Level above which dynamic range compression engages.",
        kind: SettingKind::Float {
            default: -18.0,
            min: -40.0,
            max: 0.0,
            step: 2.0,
            unit: "dB",
        },
    },
    SettingField {
        key: "ratio",
        label: "Compression Ratio",
        description: "Attenuation slope above the threshold.",
        kind: SettingKind::Float {
            default: 4.0,
            min: 1.0,
            max: 12.0,
            step: 0.5,
            unit: ":1",
        },
    },
];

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
pub fn register_builtin_plugins(manager: &mut PluginManager) {
    let items = [
        (
            PluginMeta {
                id: "sponsorblock",
                name: "SponsorBlock",
                category: PluginCategory::Playback,
                description: "Auto-skip non-music segments (intro, outro, interaction, off-topic).",
                default_enabled: true,
                dsp_slot: DspSlot::None,
                ui_slot: UiSlot::None,
            },
            SPONSORBLOCK_SCHEMA,
        ),
        (
            PluginMeta {
                id: "synced-lyrics",
                name: "Synced Lyrics",
                category: PluginCategory::Ui,
                description: "Time-synced LRC lyrics from LRCLib with YouTube Music fallback.",
                default_enabled: true,
                dsp_slot: DspSlot::None,
                ui_slot: UiSlot::RightPanelLyrics,
            },
            LYRICS_SCHEMA,
        ),
        (
            PluginMeta {
                id: "discord-rpc",
                name: "Discord Rich Presence",
                category: PluginCategory::Integrations,
                description: "Show listening status with track cover, timer, and link.",
                default_enabled: false,
                dsp_slot: DspSlot::None,
                ui_slot: UiSlot::None,
            },
            DISCORD_RPC_SCHEMA,
        ),
        (
            PluginMeta {
                id: "scrobbler",
                name: "Scrobbler",
                category: PluginCategory::Integrations,
                description: "Scrobble listening history to Last.fm and ListenBrainz with offline retry queue.",
                default_enabled: false,
                dsp_slot: DspSlot::None,
                ui_slot: UiSlot::None,
            },
            SCROBBLER_SCHEMA,
        ),
        (
            PluginMeta {
                id: "equalizer",
                name: "Equalizer",
                category: PluginCategory::AudioDsp,
                description: "10-band graphic parametric EQ built on lock-free biquad filters.",
                default_enabled: false,
                dsp_slot: DspSlot::Equalizer,
                ui_slot: UiSlot::None,
            },
            EQUALIZER_SCHEMA,
        ),
        (
            PluginMeta {
                id: "audio-compressor",
                name: "Audio Compressor",
                category: PluginCategory::AudioDsp,
                description: "Dynamic range compressor for consistent loudness across tracks.",
                default_enabled: false,
                dsp_slot: DspSlot::Compressor,
                ui_slot: UiSlot::None,
            },
            COMPRESSOR_SCHEMA,
        ),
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
