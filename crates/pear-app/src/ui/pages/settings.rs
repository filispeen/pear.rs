use gpui_kit::component::input::Input;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Context, ElementId, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, div,
    prelude::FluentBuilder as _, px,
};
use pear_core::{AppCommand, AudioQuality, AuthState, BotguardStatus, ThemeMode};

use crate::app::AppShell;
use crate::theme::{self, YTM_CONTENT_MAX_WIDTH_PX, YtmPalette, ytm_palette};

const SPEED_PRESETS: &[f32] = &[0.75, 1.0, 1.25, 1.5, 2.0];

fn accent_presets() -> [(&'static str, Option<[u8; 3]>); 5] {
    [
        ("PEAR Red", None),
        ("Ocean", Some([28, 134, 248])),
        ("Emerald", Some([31, 193, 117])),
        ("Amber", Some([245, 162, 20])),
        ("Violet", Some([153, 73, 233])),
    ]
}

fn render_ytm_pill(
    id: impl Into<ElementId>,
    label: impl Into<String>,
    selected: bool,
    compact: bool,
    ytm: YtmPalette,
    on_click: impl Fn(&mut AppShell, &mut gpui_kit::Window, &mut Context<AppShell>) + 'static,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let height = if compact { 28.0 } else { 32.0 };
    h_flex()
        .id(id)
        .h(px(height))
        .px_3()
        .items_center()
        .rounded_full()
        .text_xs()
        .cursor_pointer()
        .when(selected, |pill| {
            pill.bg(ytm.pill_bg)
                .text_color(ytm.pill_fg)
                .font_weight(FontWeight::SEMIBOLD)
                .hover(move |s| s.bg(ytm.pill_bg.opacity(0.88)))
        })
        .when(!selected, |pill| {
            pill.bg(ytm.hover)
                .border_1()
                .border_color(ytm.border_strong)
                .text_color(ytm.text_primary)
                .font_weight(FontWeight::MEDIUM)
                .hover(move |s| s.bg(ytm.hover_strong))
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            on_click(this, window, cx);
        }))
        .child(label.into())
        .into_any_element()
}

/// Settings screen matching YouTube Music's clean centered divider-separated layout.
pub fn render_settings(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    let ytm = ytm_palette(cx.theme());
    let theme_mode = shell.config.theme.mode;
    let compact_sidebar = shell.compact_sidebar;
    let dynamic_accent = shell.config.theme.dynamic_accent;
    let custom_accent_rgb = shell.config.theme.custom_accent_rgb;
    let current_speed = shell.player_store.read(cx).snapshot.playback_speed;
    let buffer_kb = shell.config.audio.buffer_size_kb;
    let schema_ver = shell.config.schema_version;
    let auth_state = shell.library_store.read(cx).auth_state.clone();
    let is_signed_in = auth_state.is_signed_in();
    let is_signing_in = auth_state.is_signing_in();
    let is_expired = auth_state.is_expired();
    let auth_advanced_expanded = shell.auth_advanced_expanded;
    let auth_status_label = match &auth_state {
        AuthState::SignedOut => "Signed out (guest mode)".to_owned(),
        AuthState::SigningIn { browser_name } => {
            format!("Waiting for YouTube Music sign-in in {browser_name}...")
        }
        AuthState::SignedIn(Some(profile)) => {
            let mut parts = vec![profile.name.clone()];
            if let Some(handle) = &profile.handle {
                parts.push(handle.clone());
            } else if let Some(email) = &profile.email {
                parts.push(email.clone());
            }
            format!("Signed in as {}", parts.join(" - "))
        }
        AuthState::SignedIn(None) => "Signed in (profile unavailable)".to_owned(),
        AuthState::Expired => "Session expired - reconnect to restore library sync".to_owned(),
    };
    let botguard_label = match &shell.botguard_status {
        BotguardStatus::Checking => "Checking...".to_owned(),
        BotguardStatus::Active(ver) => {
            let clean = ver
                .trim()
                .strip_prefix("rustypipe-botguard ")
                .unwrap_or(ver.trim())
                .lines()
                .next()
                .unwrap_or("")
                .trim();
            if clean.is_empty() {
                "Active".to_owned()
            } else {
                format!("Active ({clean})")
            }
        }
        BotguardStatus::NotFound => "Not found".to_owned(),
    };

    v_flex()
        .id("page-settings-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .items_center()
        .px_8()
        .py_6()
        .child(
            v_flex()
                .w_full()
                .max_w(px(YTM_CONTENT_MAX_WIDTH_PX))
                .gap_5()
                .child(
                    div()
                        .text_size(px(30.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(ytm.text_primary)
                        .child("Settings"),
                )
                .child(
                    v_flex()
                        .w_full()
                        .max_w(px(960.0))
                        .rounded_xl()
                        .bg(ytm.surface)
                        .border_1()
                        .border_color(ytm.divider)
                        // Section 1: YouTube Music Account
                        .child(
                            v_flex()
                                .p_5()
                                .gap_4()
                                .border_b_1()
                                .border_color(ytm.divider)
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(ytm.text_secondary)
                                        .child("ACCOUNT"),
                                )
                                .child(
                                    h_flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_4()
                                        .child(
                                            v_flex()
                                                .gap_1()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(ytm.text_primary)
                                                        .child("YouTube Music Account"),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(ytm.text_secondary)
                                                        .child(auth_status_label),
                                                ),
                                        )
                                        .child(
                                            h_flex()
                                                .gap_2()
                                                .child(render_ytm_pill(
                                                    "auth-refresh",
                                                    "Refresh",
                                                    false,
                                                    true,
                                                    ytm,
                                                    |this, _, _| {
                                                        this.refresh_auth();
                                                    },
                                                    cx,
                                                ))
                                                .when(is_signed_in || is_expired, |el| {
                                                    el.child(render_ytm_pill(
                                                        "auth-sign-out",
                                                        "Sign Out",
                                                        false,
                                                        true,
                                                        ytm,
                                                        |this, _, _| {
                                                            this.sign_out();
                                                        },
                                                        cx,
                                                    ))
                                                }),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .flex_wrap()
                                        .when(is_signing_in, |el| {
                                            el.child(render_ytm_pill(
                                                "auth-cancel-browser-signin",
                                                "Cancel",
                                                false,
                                                false,
                                                ytm,
                                                |this, _, _| {
                                                    this.cancel_browser_sign_in();
                                                },
                                                cx,
                                            ))
                                        })
                                        .when(!is_signing_in && is_expired, |el| {
                                            el.child(render_ytm_pill(
                                                "auth-reconnect-browser",
                                                "Reconnect",
                                                true,
                                                false,
                                                ytm,
                                                |this, _, _| {
                                                    this.start_browser_sign_in();
                                                },
                                                cx,
                                            ))
                                            .child(render_ytm_pill(
                                                "auth-import-firefox",
                                                "Import from Firefox",
                                                false,
                                                false,
                                                ytm,
                                                |this, _, _| {
                                                    this.import_firefox_cookies();
                                                },
                                                cx,
                                            ))
                                        })
                                        .when(!is_signing_in && !is_expired, |el| {
                                            el.child(render_ytm_pill(
                                                "auth-browser-signin",
                                                "Sign in with Google",
                                                true,
                                                false,
                                                ytm,
                                                |this, _, _| {
                                                    this.start_browser_sign_in();
                                                },
                                                cx,
                                            ))
                                            .child(render_ytm_pill(
                                                "auth-import-firefox",
                                                "Import from Firefox",
                                                false,
                                                false,
                                                ytm,
                                                |this, _, _| {
                                                    this.import_firefox_cookies();
                                                },
                                                cx,
                                            ))
                                        }),
                                )
                                .child(
                                    h_flex().child(
                                        div()
                                            .id("auth-toggle-advanced")
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(ytm.text_secondary)
                                            .cursor_pointer()
                                            .hover(move |s| s.text_color(ytm.text_primary))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.toggle_auth_advanced(cx);
                                            }))
                                            .child(if auth_advanced_expanded {
                                                "Hide Advanced / Manual cookie sign-in"
                                            } else {
                                                "Advanced / Manual cookie sign-in"
                                            }),
                                    ),
                                )
                                .when(auth_advanced_expanded, |el| {
                                    el.child(
                                        v_flex()
                                            .gap_2()
                                            .pt_1()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(ytm.text_secondary)
                                                    .child("Paste a Cookie header (containing SAPISID / __Secure-3PAPISID) or Netscape cookies.txt content / file path. Stored in system keyring."),
                                            )
                                            .child(
                                                Input::new(&shell.auth_cookie_input)
                                                    .small()
                                                    .mask_toggle(),
                                            )
                                            .child(
                                                h_flex()
                                                    .gap_2()
                                                    .child(render_ytm_pill(
                                                        "auth-save-cookie-header",
                                                        "Save Cookie Header",
                                                        false,
                                                        false,
                                                        ytm,
                                                        |this, window, cx| {
                                                            this.submit_cookie_header(window, cx);
                                                        },
                                                        cx,
                                                    ))
                                                    .child(render_ytm_pill(
                                                        "auth-import-cookies-txt",
                                                        "Import cookies.txt",
                                                        false,
                                                        false,
                                                        ytm,
                                                        |this, window, cx| {
                                                            this.submit_cookies_txt(window, cx);
                                                        },
                                                        cx,
                                                    )),
                                            ),
                                    )
                                }),
                        )
                        // Section 2: Appearance
                        .child(
                            v_flex()
                                .p_5()
                                .gap_4()
                                .border_b_1()
                                .border_color(ytm.divider)
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(ytm.text_secondary)
                                        .child("APPEARANCE"),
                                )
                                .child(
                                    h_flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_4()
                                        .child(
                                            v_flex()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .text_color(ytm.text_primary)
                                                        .child("Theme Mode"),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(ytm.text_secondary)
                                                        .child("Switch between Dark, Light, or System appearance"),
                                                ),
                                        )
                                        .child(
                                            h_flex()
                                                .gap_2()
                                                .child(render_ytm_pill(
                                                    "set-theme-dark",
                                                    "Dark",
                                                    theme_mode == ThemeMode::Dark,
                                                    false,
                                                    ytm,
                                                    |this, _, cx| {
                                                        this.set_theme_mode(ThemeMode::Dark, cx);
                                                    },
                                                    cx,
                                                ))
                                                .child(render_ytm_pill(
                                                    "set-theme-light",
                                                    "Light",
                                                    theme_mode == ThemeMode::Light,
                                                    false,
                                                    ytm,
                                                    |this, _, cx| {
                                                        this.set_theme_mode(ThemeMode::Light, cx);
                                                    },
                                                    cx,
                                                ))
                                                .child(render_ytm_pill(
                                                    "set-theme-system",
                                                    "System",
                                                    theme_mode == ThemeMode::System,
                                                    false,
                                                    ytm,
                                                    |this, _, cx| {
                                                        this.set_theme_mode(ThemeMode::System, cx);
                                                    },
                                                    cx,
                                                )),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_4()
                                        .child(
                                            v_flex()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .text_color(ytm.text_primary)
                                                        .child("Accent Color"),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(ytm.text_secondary)
                                                        .child("Choose a static accent color (disables dynamic cover accent)"),
                                                ),
                                        )
                                        .child(
                                            h_flex().gap_2().children(
                                                accent_presets().into_iter().enumerate().map(
                                                    |(idx, (_name, rgb))| {
                                                        let color = rgb.map_or_else(
                                                            theme::pear_brand_accent,
                                                            theme::rgb_to_accent_hsla,
                                                        );
                                                        let is_selected = !dynamic_accent
                                                            && custom_accent_rgb == rgb;
                                                        div()
                                                            .id(("accent-swatch", idx))
                                                            .size(px(24.0))
                                                            .rounded_full()
                                                            .bg(color)
                                                            .border_2()
                                                            .border_color(if is_selected {
                                                                ytm.text_primary
                                                            } else {
                                                                ytm.border_strong
                                                            })
                                                            .cursor_pointer()
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    this.set_custom_accent(rgb, cx);
                                                                },
                                                            ))
                                                    },
                                                ),
                                            ),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_4()
                                        .child(
                                            div()
                                                .text_sm()
                                                .text_color(ytm.text_primary)
                                                .child("Compact Sidebar"),
                                        )
                                        .child(render_ytm_pill(
                                            "set-compact-sidebar",
                                            if compact_sidebar { "Enabled" } else { "Disabled" },
                                            compact_sidebar,
                                            false,
                                            ytm,
                                            |this, _, cx| {
                                                this.toggle_compact_sidebar(cx);
                                            },
                                            cx,
                                        )),
                                )
                                .child(
                                    h_flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_4()
                                        .child(
                                            v_flex()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .text_color(ytm.text_primary)
                                                        .child("Dynamic Cover Art Accent"),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(ytm.text_secondary)
                                                        .child("Automatically extract accent palette from album art"),
                                                ),
                                        )
                                        .child(render_ytm_pill(
                                            "set-dynamic-accent",
                                            if dynamic_accent { "Enabled" } else { "Disabled" },
                                            dynamic_accent,
                                            false,
                                            ytm,
                                            |this, _, cx| {
                                                this.toggle_dynamic_accent(cx);
                                            },
                                            cx,
                                        )),
                                ),
                        )
                        // Section 3: Playback & Audio Engine
                        .child(
                            v_flex()
                                .p_5()
                                .gap_4()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(ytm.text_secondary)
                                        .child("PLAYBACK & AUDIO"),
                                )
                                .child(
                                    h_flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_4()
                                        .child(
                                            v_flex()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .text_color(ytm.text_primary)
                                                        .child("Playback Speed"),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(ytm.text_secondary)
                                                        .child("Adjusts real-time audio playback speed"),
                                                ),
                                        )
                                        .child(
                                            h_flex().gap_1().children(
                                                SPEED_PRESETS.iter().copied().enumerate().map(
                                                    |(idx, speed)| {
                                                        let selected =
                                                            (current_speed - speed).abs() < 0.01;
                                                        let label = format!("{speed:.2}x");
                                                        render_ytm_pill(
                                                            ("set-speed", idx),
                                                            label,
                                                            selected,
                                                            true,
                                                            ytm,
                                                            move |this, _, _| {
                                                                this.dispatch(
                                                                    AppCommand::SetPlaybackSpeed(
                                                                        speed,
                                                                    ),
                                                                );
                                                            },
                                                            cx,
                                                        )
                                                    },
                                                ),
                                            ),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_4()
                                        .child(
                                            v_flex()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .text_color(ytm.text_primary)
                                                        .child("Audio Quality"),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(ytm.text_secondary)
                                                        .child("Preferred YouTube Music stream bitrate tier"),
                                                ),
                                        )
                                        .child(
                                            h_flex().gap_1().children(
                                                [
                                                    AudioQuality::Low,
                                                    AudioQuality::Normal,
                                                    AudioQuality::High,
                                                    AudioQuality::Best,
                                                ]
                                                .into_iter()
                                                .enumerate()
                                                .map(|(idx, quality)| {
                                                    let selected =
                                                        shell.config.audio.audio_quality == quality;
                                                    let label = match quality {
                                                        AudioQuality::Low => "Low",
                                                        AudioQuality::Normal => "Normal",
                                                        AudioQuality::High => "High",
                                                        AudioQuality::Best => "Best",
                                                    };
                                                    render_ytm_pill(
                                                        ("set-audio-quality", idx),
                                                        label,
                                                        selected,
                                                        true,
                                                        ytm,
                                                        move |this, _, _| {
                                                            this.dispatch(
                                                                AppCommand::SetAudioQuality(quality),
                                                            );
                                                        },
                                                        cx,
                                                    )
                                                }),
                                            ),
                                        ),
                                )
                                .child(
                                    v_flex()
                                        .gap_2()
                                        .child(
                                            h_flex()
                                                .items_center()
                                                .justify_between()
                                                .gap_4()
                                                .child(
                                                    v_flex()
                                                        .child(
                                                            div()
                                                                .text_sm()
                                                                .text_color(ytm.text_primary)
                                                                .child("Output Device"),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(ytm.text_secondary)
                                                                .child("Hot-swap CPAL audio output without restarting playback"),
                                                        ),
                                                )
                                                .child(render_ytm_pill(
                                                    "set-refresh-audio-devices",
                                                    "Refresh",
                                                    false,
                                                    true,
                                                    ytm,
                                                    |this, _, cx| {
                                                        this.refresh_audio_devices(cx);
                                                    },
                                                    cx,
                                                )),
                                        )
                                        .child({
                                            let preferred =
                                                shell.config.audio.preferred_device.clone();
                                            let default_selected = preferred.is_none();
                                            let mut row = h_flex().flex_wrap().gap_2().child(
                                                render_ytm_pill(
                                                    "set-device-default",
                                                    "System Default",
                                                    default_selected,
                                                    true,
                                                    ytm,
                                                    |this, _, cx| {
                                                        this.select_audio_device(None, cx);
                                                    },
                                                    cx,
                                                ),
                                            );
                                            for (idx, dev) in
                                                shell.audio_devices.iter().enumerate()
                                            {
                                                let dev_id = dev.id.clone();
                                                let selected =
                                                    preferred.as_deref() == Some(dev.id.as_str());
                                                let label = if dev.is_default {
                                                    format!("{} (Default)", dev.name)
                                                } else {
                                                    dev.name.clone()
                                                };
                                                row = row.child(render_ytm_pill(
                                                    ("set-device", idx),
                                                    label,
                                                    selected,
                                                    true,
                                                    ytm,
                                                    move |this, _, cx| {
                                                        this.select_audio_device(
                                                            Some(dev_id.clone()),
                                                            cx,
                                                        );
                                                    },
                                                    cx,
                                                ));
                                            }
                                            row
                                        }),
                                )
                                .child(
                                    h_flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_4()
                                        .child(
                                            v_flex()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .text_color(ytm.text_primary)
                                                        .child("PO Token (BotGuard)"),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(ytm.text_secondary)
                                                        .child("Uses rustypipe-botguard sidecar for anonymous YouTube Music playback (changing botguard_bin in config.toml requires restart)"),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(ytm.text_secondary)
                                                .child(botguard_label),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_4()
                                        .child(
                                            div()
                                                .text_sm()
                                                .text_color(ytm.text_primary)
                                                .child("Streaming Ring Buffer"),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(ytm.text_secondary)
                                                .child(format!(
                                                    "{buffer_kb} KB - Config schema v{schema_ver}"
                                                )),
                                        ),
                                ),
                        ),
                ),
        )
}
