use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::{ActiveTheme as _, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _, px,
};
use pear_core::{AppCommand, AudioQuality, AuthState, BotguardStatus, ThemeMode};

use crate::app::AppShell;
use crate::theme;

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

/// Settings screen: theme, accent palette, Compact Sidebar, playback speed, and config options.
pub fn render_settings(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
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
            format!("Sign in to YouTube Music in {browser_name}, then close the browser window to finish...")
        }
        AuthState::SignedIn(Some(profile)) => {
            let mut parts = vec![profile.name.clone()];
            if let Some(handle) = &profile.handle {
                parts.push(handle.clone());
            } else if let Some(email) = &profile.email {
                parts.push(email.clone());
            }
            format!("Signed in as {}", parts.join(" • "))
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
        .p_6()
        .gap_6()
        .child(
            div()
                .text_2xl()
                .font_weight(FontWeight::BOLD)
                .child("Settings"),
        )
        // YouTube Music Account section (minimal technical auth controls)
        .child(
            v_flex()
                .p_4()
                .gap_3()
                .rounded_lg()
                .bg(cx.theme().sidebar)
                .border_1()
                .border_color(cx.theme().border)
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .child(
                            v_flex()
                                .child(
                                    div()
                                        .text_base()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child("YouTube Music Account"),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(auth_status_label),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new("auth-refresh")
                                        .outline()
                                        .xsmall()
                                        .label("Refresh")
                                        .on_click(cx.listener(|this, _, _, _| {
                                            this.refresh_auth();
                                        })),
                                )
                                .when(is_signed_in || is_expired, |el| {
                                    el.child(
                                        Button::new("auth-sign-out")
                                            .outline()
                                            .xsmall()
                                            .label("Sign Out")
                                            .on_click(cx.listener(|this, _, _, _| {
                                                this.sign_out();
                                            })),
                                    )
                                }),
                        ),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .when(is_signing_in, |el| {
                            el.child(
                                Button::new("auth-cancel-browser-signin")
                                    .outline()
                                    .small()
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, _, _| {
                                        this.cancel_browser_sign_in();
                                    })),
                            )
                        })
                        .when(!is_signing_in && is_expired, |el| {
                            el.child(
                                Button::new("auth-reconnect-browser")
                                    .primary()
                                    .small()
                                    .label("Reconnect")
                                    .on_click(cx.listener(|this, _, _, _| {
                                        this.start_browser_sign_in();
                                    })),
                            )
                            .child(
                                Button::new("auth-import-firefox")
                                    .outline()
                                    .small()
                                    .label("Import from Firefox")
                                    .on_click(cx.listener(|this, _, _, _| {
                                        this.import_firefox_cookies();
                                    })),
                            )
                        })
                        .when(!is_signing_in && !is_expired, |el| {
                            el.child(
                                Button::new("auth-browser-signin")
                                    .primary()
                                    .small()
                                    .label("Sign in with Google")
                                    .on_click(cx.listener(|this, _, _, _| {
                                        this.start_browser_sign_in();
                                    })),
                            )
                            .child(
                                Button::new("auth-import-firefox")
                                    .outline()
                                    .small()
                                    .label("Import from Firefox")
                                    .on_click(cx.listener(|this, _, _, _| {
                                        this.import_firefox_cookies();
                                    })),
                            )
                        }),
                )
                .child(
                    h_flex().child(
                        Button::new("auth-toggle-advanced")
                            .ghost()
                            .xsmall()
                            .label(if auth_advanced_expanded {
                                "Hide Advanced / Manual cookie sign-in"
                            } else {
                                "Advanced / Manual cookie sign-in"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_auth_advanced(cx);
                            })),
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
                                    .text_color(cx.theme().muted_foreground)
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
                                    .child(
                                        Button::new("auth-save-cookie-header")
                                            .outline()
                                            .small()
                                            .label("Save Cookie Header")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.submit_cookie_header(window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("auth-import-cookies-txt")
                                            .outline()
                                            .small()
                                            .label("Import cookies.txt")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.submit_cookies_txt(window, cx);
                                            })),
                                    ),
                            ),
                    )
                }),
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
                                        .selected(theme_mode == ThemeMode::Dark)
                                        .toggled(theme_mode == ThemeMode::Dark)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.set_theme_mode(ThemeMode::Dark, cx);
                                        })),
                                )
                                .child(
                                    Button::new("set-theme-light")
                                        .outline()
                                        .small()
                                        .label("Light")
                                        .selected(theme_mode == ThemeMode::Light)
                                        .toggled(theme_mode == ThemeMode::Light)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.set_theme_mode(ThemeMode::Light, cx);
                                        })),
                                )
                                .child(
                                    Button::new("set-theme-system")
                                        .outline()
                                        .small()
                                        .label("System")
                                        .selected(theme_mode == ThemeMode::System)
                                        .toggled(theme_mode == ThemeMode::System)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.set_theme_mode(ThemeMode::System, cx);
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
                                        .child("Choose a static accent color (disables dynamic cover accent)"),
                                ),
                        )
                        .child(
                            h_flex().gap_2().children(
                                accent_presets().into_iter().enumerate().map(|(idx, (_name, rgb))| {
                                    let color = rgb.map_or_else(
                                        theme::pear_brand_accent,
                                        theme::rgb_to_accent_hsla,
                                    );
                                    let is_selected = !dynamic_accent && custom_accent_rgb == rgb;
                                    div()
                                        .id(("accent-swatch", idx))
                                        .size(px(24.0))
                                        .rounded_full()
                                        .bg(color)
                                        .border_2()
                                        .border_color(if is_selected {
                                            cx.theme().foreground
                                        } else {
                                            cx.theme().border
                                        })
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.set_custom_accent(rgb, cx);
                                        }))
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
                                        .child("Adjusts real-time audio playback speed"),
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
                    h_flex()
                        .items_center()
                        .justify_between()
                        .child(
                            v_flex()
                                .child(div().text_sm().child("Audio Quality"))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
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
                                    let selected = shell.config.audio.audio_quality == quality;
                                    let label = match quality {
                                        AudioQuality::Low => "Low",
                                        AudioQuality::Normal => "Normal",
                                        AudioQuality::High => "High",
                                        AudioQuality::Best => "Best",
                                    };
                                    Button::new(("set-audio-quality", idx))
                                        .outline()
                                        .xsmall()
                                        .label(label)
                                        .tooltip(quality.label())
                                        .selected(selected)
                                        .toggled(selected)
                                        .on_click(cx.listener(move |this, _, _, _| {
                                            this.dispatch(AppCommand::SetAudioQuality(quality));
                                        }))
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
                        .child(
                            v_flex()
                                .child(div().text_sm().child("PO Token (BotGuard)"))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child("Uses rustypipe-botguard sidecar for anonymous YouTube Music playback (changing botguard_bin in config.toml requires restart)"),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(botguard_label),
                        ),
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
