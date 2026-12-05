use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div,
};
use pear_core::AppCommand;

use crate::app::AppShell;

struct PluginCatalogItem {
    id: &'static str,
    name: &'static str,
    category: &'static str,
    description: &'static str,
    default_enabled: bool,
}

const BUILTIN_PLUGINS: &[PluginCatalogItem] = &[
    PluginCatalogItem {
        id: "sponsorblock",
        name: "SponsorBlock",
        category: "Playback",
        description: "Auto-skip non-music segments (intro, outro, interaction, off-topic).",
        default_enabled: true,
    },
    PluginCatalogItem {
        id: "synced-lyrics",
        name: "Synced Lyrics",
        category: "UI",
        description: "Time-synced LRC lyrics from LRCLib with YouTube Music fallback.",
        default_enabled: true,
    },
    PluginCatalogItem {
        id: "discord-rpc",
        name: "Discord Rich Presence",
        category: "Integrations",
        description: "Show 'Listening to...' status with track cover, timer, and link.",
        default_enabled: false,
    },
    PluginCatalogItem {
        id: "scrobbler",
        name: "Scrobbler",
        category: "Integrations",
        description: "Scrobble listening history to Last.fm & ListenBrainz with offline retry queue.",
        default_enabled: false,
    },
    PluginCatalogItem {
        id: "equalizer",
        name: "Equalizer",
        category: "Audio DSP",
        description: "10-band graphic parametric EQ built on lock-free biquad filters.",
        default_enabled: false,
    },
    PluginCatalogItem {
        id: "audio-compressor",
        name: "Audio Compressor",
        category: "Audio DSP",
        description: "Dynamic range compressor for consistent loudness across tracks.",
        default_enabled: false,
    },
    PluginCatalogItem {
        id: "crossfade",
        name: "Crossfade",
        category: "Audio DSP",
        description: "Smooth overlap transitions between tracks (1 to 12 seconds).",
        default_enabled: false,
    },
    PluginCatalogItem {
        id: "skip-silences",
        name: "Skip Silences",
        category: "Audio DSP",
        description: "Detect and skip leading/trailing silence by dBFS threshold.",
        default_enabled: false,
    },
    PluginCatalogItem {
        id: "precise-volume",
        name: "Exponential & Precise Volume",
        category: "Audio DSP",
        description: "Logarithmic volume curve with fine-grained scroll wheel steps & HUD.",
        default_enabled: true,
    },
    PluginCatalogItem {
        id: "playback-speed",
        name: "Playback Speed",
        category: "Audio DSP",
        description: "Adjust playback tempo between 0.5x and 2.0x.",
        default_enabled: false,
    },
    PluginCatalogItem {
        id: "skip-disliked",
        name: "Skip Disliked Songs",
        category: "Playback",
        description: "Automatically skip tracks marked as Disliked.",
        default_enabled: true,
    },
    PluginCatalogItem {
        id: "disable-autoplay",
        name: "Disable Autoplay",
        category: "Playback",
        description: "Start newly selected tracks or startup state paused.",
        default_enabled: false,
    },
    PluginCatalogItem {
        id: "notifications",
        name: "Notifications",
        category: "Integrations",
        description: "Native OS track-change notifications with cover art.",
        default_enabled: true,
    },
    PluginCatalogItem {
        id: "audio-visualizer",
        name: "Audio Visualizer",
        category: "UI",
        description: "Real-time GPU-rendered FFT spectrum via GPUI Canvas.",
        default_enabled: false,
    },
    PluginCatalogItem {
        id: "downloader",
        name: "Downloader",
        category: "Utilities",
        description: "Save audio streams locally with ID3/Vorbis/MP4 metadata & cover art.",
        default_enabled: false,
    },
];

/// Plugins Manager screen with instant toggling for all 15 built-in PEAR Desktop plugins.
pub fn render_plugins(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    let enabled_count = BUILTIN_PLUGINS
        .iter()
        .filter(|plugin| shell.config.is_plugin_enabled(plugin.id, plugin.default_enabled))
        .count();

    v_flex()
        .id("page-plugins-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .p_6()
        .gap_5()
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .child(
                    v_flex()
                        .child(
                            div()
                                .text_2xl()
                                .font_weight(FontWeight::BOLD)
                                .child("Plugins Manager"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child("Toggle PEAR plugins on the fly without restarting (runtime hooks wire in Stage 5)."),
                        ),
                )
                .child(
                    div()
                        .px_3()
                        .py_1()
                        .rounded_full()
                        .bg(cx.theme().secondary)
                        .text_xs()
                        .child(format!("{enabled_count} / {} enabled", BUILTIN_PLUGINS.len())),
                ),
        )
        .child(
            v_flex().gap_2().children(BUILTIN_PLUGINS.iter().enumerate().map(|(idx, plugin)| {
                let is_enabled = shell
                    .config
                    .is_plugin_enabled(plugin.id, plugin.default_enabled);
                let plugin_id = plugin.id;

                h_flex()
                    .id(("plugin-card", idx))
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .p_4()
                    .rounded_lg()
                    .bg(cx.theme().sidebar)
                    .border_1()
                    .border_color(if is_enabled {
                        cx.theme().primary
                    } else {
                        cx.theme().border
                    })
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(plugin.name),
                                    )
                                    .child(
                                        div()
                                            .px_2()
                                            .rounded_sm()
                                            .bg(cx.theme().secondary)
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(plugin.category),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(plugin.description),
                            ),
                    )
                    .child(
                        Button::new(("plugin-toggle", idx))
                            .outline()
                            .small()
                            .label(if is_enabled { "Enabled" } else { "Disabled" })
                            .selected(is_enabled)
                            .toggled(is_enabled)
                            .on_click(cx.listener(move |this, _, _, _| {
                                this.dispatch(AppCommand::SetPluginEnabled {
                                    plugin_id: plugin_id.to_owned(),
                                    enabled: !is_enabled,
                                });
                            })),
                    )
            })),
        )
}
