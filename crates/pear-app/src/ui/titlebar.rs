use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, h_flex,
};
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    Role, StatefulInteractiveElement as _, Styled as _, Window, WindowControlArea, div, hsla,
    prelude::FluentBuilder as _, px,
};
use pear_core::AuthState;

use crate::app::AppShell;
use crate::router::Route;
use crate::theme::ytm_palette;

const TITLEBAR_HEIGHT_PX: f32 = 52.0;
const CAPTION_BUTTON_WIDTH_PX: f32 = 42.0;

/// YouTube Music style top navigation bar with brand mark, search bar, account pill,
/// and native-style caption controls.
///
/// Interactive controls are placed outside `WindowControlArea::Drag` regions so Windows
/// `WM_NCHITTEST` (`HTCAPTION`) never intercepts hover or click events on titlebar buttons.
#[inline(never)]
pub fn render_titlebar(
    shell: &AppShell,
    window: &Window,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let ytm = ytm_palette(cx.theme());
    let can_back = shell.history.can_go_back();
    let can_forward = shell.history.can_go_forward();
    let is_dark = cx.theme().mode.is_dark();
    let is_maximized = window.is_maximized();
    let is_fullscreen = window.is_fullscreen();
    let theme_icon = if is_dark {
        IconName::Sun
    } else {
        IconName::Moon
    };
    let sidebar_icon = if shell.compact_sidebar {
        IconName::PanelLeftOpen
    } else {
        IconName::PanelLeftClose
    };
    let auth_state = shell.library_store.read(cx).auth_state.clone();

    h_flex()
        .id("app-titlebar")
        .aria_label(format!("YouTube Music - {}", shell.history.current().title()))
        .w_full()
        .h(px(TITLEBAR_HEIGHT_PX))
        .flex_shrink_0()
        .items_center()
        .bg(ytm.canvas)
        .border_b_1()
        .border_color(ytm.divider)
        .when(cfg!(target_os = "macos") && !is_fullscreen, |bar| {
            bar.pl(px(80.0))
        })
        .when(!cfg!(target_os = "macos") || is_fullscreen, |bar| {
            bar.pl_3()
        })
        // Left cluster: sidebar toggle, YouTube Music brand mark, Back/Forward.
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .occlude()
                .child(
                    Button::new("tb-toggle-sidebar")
                        .ghost()
                        .small()
                        .icon(sidebar_icon)
                        .tooltip("Toggle Sidebar (Ctrl+B)")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_compact_sidebar(cx);
                        })),
                )
                .child(
                    h_flex()
                        .id("tb-brand-home")
                        .items_center()
                        .gap_2()
                        .px_1()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .hover(move |s| s.bg(ytm.hover))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.navigate(Route::Home, cx);
                        }))
                        .child(
                            div()
                                .size(px(24.0))
                                .rounded_full()
                                .bg(ytm.brand_red)
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(hsla(0.0, 0.0, 1.0, 1.0))
                                .child(Icon::new(IconName::Play).size_3()),
                        )
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::BOLD)
                                .text_color(ytm.text_primary)
                                .child("Music"),
                        ),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .pl_2()
                        .child(
                            Button::new("tb-nav-back")
                                .ghost()
                                .xsmall()
                                .icon(IconName::ChevronLeft)
                                .disabled(!can_back)
                                .tooltip("Back (Alt+Left)")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.go_back(cx);
                                })),
                        )
                        .child(
                            Button::new("tb-nav-forward")
                                .ghost()
                                .xsmall()
                                .icon(IconName::ChevronRight)
                                .disabled(!can_forward)
                                .tooltip("Forward (Alt+Right)")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.go_forward(cx);
                                })),
                        ),
                ),
        )
        // Left drag spacer.
        .child(
            div()
                .id("tb-drag-left")
                .w(px(24.0))
                .h_full()
                .flex_shrink_0()
                .window_control_area(WindowControlArea::Drag),
        )
        // YouTube Music style search bar (opens Command Palette / quick search).
        .child(
            div()
                .id("tb-command-palette-trigger")
                .role(Role::Button)
                .aria_label("Search songs, albums, artists, podcasts")
                .occlude()
                .flex()
                .items_center()
                .justify_between()
                .flex_shrink_0()
                .w(px(440.0))
                .h(px(36.0))
                .px_3()
                .rounded_lg()
                .bg(ytm.search_bg)
                .border_1()
                .border_color(ytm.search_border)
                .text_sm()
                .text_color(ytm.text_secondary)
                .cursor_pointer()
                .hover(move |s| s.border_color(ytm.text_secondary))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_command_palette(window, cx);
                }))
                .child(
                    h_flex()
                        .items_center()
                        .gap_3()
                        .min_w_0()
                        .child(Icon::new(IconName::Search).size_4())
                        .child(
                            div()
                                .truncate()
                                .child("Search songs, albums, artists, podcasts"),
                        ),
                )
                .child(
                    div()
                        .px_1()
                        .rounded_sm()
                        .bg(ytm.chip_bg)
                        .text_xs()
                        .text_color(ytm.text_muted)
                        .flex_shrink_0()
                        .child("Ctrl+K"),
                ),
        )
        // Flexible right drag spacer.
        .child(
            div()
                .id("tb-drag-right")
                .flex_1()
                .min_w_0()
                .h_full()
                .window_control_area(WindowControlArea::Drag),
        )
        // Right utility cluster: theme toggle + YTM account avatar / Sign in pill.
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .pr_2()
                .occlude()
                .child(
                    Button::new("tb-toggle-theme")
                        .ghost()
                        .xsmall()
                        .icon(theme_icon)
                        .tooltip("Switch Light / Dark Theme")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_theme_mode(cx);
                        })),
                )
                .child(render_account_badge(&auth_state, ytm, cx)),
        )
        .when(!cfg!(target_os = "macos"), |bar| {
            bar.child(render_window_controls(is_maximized, ytm, cx))
        })
        .into_any_element()
}

fn render_account_badge(
    auth_state: &AuthState,
    ytm: crate::theme::YtmPalette,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    match auth_state {
        AuthState::SignedIn(profile) => {
            let initial = profile
                .as_ref()
                .and_then(|p| p.name.chars().find(|c| !c.is_whitespace()))
                .map_or('Y', |c| c.to_ascii_uppercase())
                .to_string();
            div()
                .id("tb-account-avatar")
                .role(Role::Button)
                .aria_label("Account settings")
                .size(px(28.0))
                .rounded_full()
                .bg(cx.theme().primary)
                .text_color(hsla(0.0, 0.0, 1.0, 1.0))
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.navigate(Route::Settings, cx);
                }))
                .child(initial)
                .into_any_element()
        }
        AuthState::SigningIn { .. } => div()
            .id("tb-account-signing-in")
            .px_3()
            .h(px(28.0))
            .rounded_full()
            .bg(ytm.chip_bg)
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(ytm.text_secondary)
            .flex()
            .items_center()
            .child("Signing in...")
            .into_any_element(),
        AuthState::SignedOut | AuthState::Expired => div()
            .id("tb-account-sign-in")
            .role(Role::Button)
            .aria_label("Sign in to YouTube Music")
            .px_3()
            .h(px(28.0))
            .rounded_full()
            .bg(ytm.pill_bg)
            .text_color(ytm.pill_fg)
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .flex()
            .items_center()
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.navigate(Route::Settings, cx);
            }))
            .child("Sign in")
            .into_any_element(),
    }
}

fn render_window_controls(
    is_maximized: bool,
    ytm: crate::theme::YtmPalette,
    #[cfg_attr(not(target_os = "linux"), allow(unused_variables))] cx: &mut Context<AppShell>,
) -> AnyElement {
    let hover_bg = ytm.hover;
    let icon_color = ytm.text_primary;
    let close_hover_bg = hsla(355.0 / 360.0, 0.86, 0.49, 1.0);
    let close_hover_fg = hsla(0.0, 0.0, 1.0, 1.0);

    let max_icon = if is_maximized {
        IconName::WindowRestore
    } else {
        IconName::WindowMaximize
    };

    let min_btn = div()
        .id("tb-win-minimize")
        .flex()
        .items_center()
        .justify_center()
        .w(px(CAPTION_BUTTON_WIDTH_PX))
        .h_full()
        .text_color(icon_color)
        .hover(move |s| s.bg(hover_bg))
        .occlude()
        .window_control_area(WindowControlArea::Min)
        .child(Icon::new(IconName::WindowMinimize).size_3());

    let max_btn = div()
        .id("tb-win-maximize")
        .flex()
        .items_center()
        .justify_center()
        .w(px(CAPTION_BUTTON_WIDTH_PX))
        .h_full()
        .text_color(icon_color)
        .hover(move |s| s.bg(hover_bg))
        .occlude()
        .window_control_area(WindowControlArea::Max)
        .child(Icon::new(max_icon).size_3());

    let close_btn = div()
        .id("tb-win-close")
        .flex()
        .items_center()
        .justify_center()
        .w(px(CAPTION_BUTTON_WIDTH_PX))
        .h_full()
        .text_color(icon_color)
        .hover(move |s| s.bg(close_hover_bg).text_color(close_hover_fg))
        .occlude()
        .window_control_area(WindowControlArea::Close)
        .child(Icon::new(IconName::WindowClose).size_3());

    #[cfg(target_os = "linux")]
    let (min_btn, max_btn, close_btn) = (
        min_btn.on_click(|_, window, _| window.minimize_window()),
        max_btn.on_click(|_, window, _| window.zoom_window()),
        close_btn.on_click(cx.listener(|this, _, _, cx| {
            this.os_integration.shutdown();
            cx.quit();
        })),
    );

    h_flex()
        .h_full()
        .flex_shrink_0()
        .items_center()
        .child(min_btn)
        .child(max_btn)
        .child(close_btn)
        .into_any_element()
}
