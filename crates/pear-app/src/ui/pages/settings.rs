use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    Context, FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, hsla, px,
};
use pear_core::{AppCommand, ThemeMode};

use crate::app::AppShell;
use crate::theme;

const SPEED_PRESETS: &[f32] = &[0.75, 1.0, 1.25, 1.5, 2.0];

fn accent_presets() -> [(&'static str, Hsla); 5] {
    [
        ("PEAR Red", theme::pear_brand_accent()),
        ("Ocean", hsla(212.0 / 360.0, 0.92, 0.54, 1.0)),
        ("Emerald", hsla(152.0 / 360.0, 0.72, 0.44, 1.0)),
        ("Amber", hsla(38.0 / 360.0, 0.92, 0.52, 1.0)),
        ("Violet", hsla(270.0 / 360.0, 0.78, 0.60, 1.0)),
    ]
}

/// Settings screen: theme, accent palette, Compact Sidebar, playback speed, and config options.
pub fn render_settings(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    let is_dark = cx.theme().mode.is_dark();
    let compact_sidebar = shell.compact_sidebar;
    let dynamic_accent = shell.config.theme.dynamic_accent;
    let current_speed = shell.snapshot.playback_speed;
    let buffer_kb = shell.config.audio.buffer_size_kb;
    let schema_ver = shell.config.schema_version;

    v_flex()
        .id("page-settings-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .p_6()
        .gap_6()
        .child(
            div()
                .text_2xl()
                .font_weight(FontWeight::BOLD)
                .child("Settings"),
        )
        // Appearance section
        .child(
            v_flex()
                .p_4()
                .gap_4()
                .rounded_lg()
                .bg(cx.theme().sidebar)
                .border_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Appearance"),
                )
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .child(
                            v_flex()
                                .child(div().text_sm().child("Theme Mode"))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child("Switch between Dark, Light, or System appearance"),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new("set-theme-dark")
                                        .outline()
                                        .small()
                                        .label("Dark")
                                        .selected(is_dark)
                                        .toggled(is_dark)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.config.theme.mode = ThemeMode::Dark;
                                            let accent = cx.theme().primary;
                                            theme::apply_theme_mode(ThemeMode::Dark, cx);
                                            theme::apply_accent_color(accent, cx);
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("set-theme-light")
                                        .outline()
                                        .small()
                                        .label("Light")
                                        .selected(!is_dark)
                                        .toggled(!is_dark)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.config.theme.mode = ThemeMode::Light;
                                            let accent = cx.theme().primary;
                                            theme::apply_theme_mode(ThemeMode::Light, cx);
                                            theme::apply_accent_color(accent, cx);
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("set-theme-system")
                                        .outline()
                                        .small()
                                        .label("System")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.config.theme.mode = ThemeMode::System;
                                            let accent = cx.theme().primary;
                                            theme::apply_theme_mode(ThemeMode::System, cx);
                                            theme::apply_accent_color(accent, cx);
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .child(
                            v_flex()
                                .child(div().text_sm().child("Accent Color"))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child("Live preview of GPUI Theme::update accent projection"),
                                ),
                        )
                        .child(
                            h_flex().gap_2().children(
                                accent_presets().into_iter().enumerate().map(|(idx, (_name, color))| {
                                    div()
                                        .id(("accent-swatch", idx))
                                        .size(px(24.0))
                                        .rounded_full()
                                        .bg(color)
                                        .border_2()
                                        .border_color(cx.theme().border)
                                        .cursor_pointer()
                                        .on_click(move |_, _, cx| {
                                            theme::apply_accent_color(color, cx);
                                        })
                                }),
                            ),
                        ),
                )
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_sm().child("Compact Sidebar"))
                        .child(
                            Button::new("set-compact-sidebar")
                                .outline()
                                .small()
                                .label(if compact_sidebar { "Enabled" } else { "Disabled" })
                                .selected(compact_sidebar)
                                .toggled(compact_sidebar)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_compact_sidebar(cx);
                                })),
                        ),
                )
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .child(
                            v_flex()
                                .child(div().text_sm().child("Dynamic Cover Art Accent"))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child("Automatically extract accent palette from album art"),
                                ),
                        )
                        .child(
                            Button::new("set-dynamic-accent")
                                .outline()
                                .small()
                                .label(if dynamic_accent { "Enabled" } else { "Disabled" })
                                .selected(dynamic_accent)
                                .toggled(dynamic_accent)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_dynamic_accent(cx);
                                })),
                        ),
                ),
        )
        // Audio Engine section
        .child(
            v_flex()
                .p_4()
                .gap_4()
                .rounded_lg()
                .bg(cx.theme().sidebar)
                .border_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Audio Engine"),
                )
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .child(
                            v_flex()
                                .child(div().text_sm().child("Playback Speed"))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child("Applies to real-time DSP resampler in Stage 2"),
                                ),
                        )
                        .child(
                            h_flex().gap_1().children(SPEED_PRESETS.iter().copied().enumerate().map(|(idx, speed)| {
                                let selected = (current_speed - speed).abs() < 0.01;
                                let label = format!("{speed:.2}x");
                                Button::new(("set-speed", idx))
                                    .outline()
                                    .xsmall()
                                    .label(label)
                                    .selected(selected)
                                    .toggled(selected)
                                    .on_click(cx.listener(move |this, _, _, _| {
                                        this.dispatch(AppCommand::SetPlaybackSpeed(speed));
                                    }))
                            })),
                        ),
                )
                .child(
                    v_flex()
                        .gap_2()
                        .child(
                            h_flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    v_flex()
                                        .child(div().text_sm().child("Output Device"))
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .child("Hot-swap CPAL audio output without restarting playback"),
                                        ),
                                )
                                .child(
                                    Button::new("set-refresh-audio-devices")
                                        .outline()
                                        .xsmall()
                                        .label("Refresh")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.refresh_audio_devices(cx);
                                        })),
                                ),
                        )
                        .child({
                            let preferred = shell.config.audio.preferred_device.clone();
                            let default_selected = preferred.is_none();
                            let mut row = h_flex().flex_wrap().gap_2().child(
                                Button::new("set-device-default")
                                    .outline()
                                    .xsmall()
                                    .label("System Default")
                                    .selected(default_selected)
                                    .toggled(default_selected)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.select_audio_device(None, cx);
                                    })),
                            );
                            for (idx, dev) in shell.audio_devices.iter().enumerate() {
                                let dev_id = dev.id.clone();
                                let selected = preferred.as_deref() == Some(dev.id.as_str());
                                let label = if dev.is_default {
                                    format!("{} (Default)", dev.name)
                                } else {
                                    dev.name.clone()
                                };
                                row = row.child(
                                    Button::new(("set-device", idx))
                                        .outline()
                                        .xsmall()
                                        .label(label)
                                        .selected(selected)
                                        .toggled(selected)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.select_audio_device(Some(dev_id.clone()), cx);
                                        })),
                                );
                            }
                            row
                        }),
                )
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_sm().child("Streaming Ring Buffer"))
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(format!("{buffer_kb} KB • Config schema v{schema_ver}")),
                        ),
                ),
        )
}
