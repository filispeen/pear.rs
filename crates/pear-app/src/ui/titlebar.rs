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
use crate::theme::{YTM_CONTENT_MAX_WIDTH_PX, ytm_palette};

const TITLEBAR_HEIGHT_PX: f32 = 64.0;
const CAPTION_BUTTON_WIDTH_PX: f32 = 44.0;

/// YouTube Music top navigation bar (64px) with sidebar toggle, ringed brand mark,
/// Bauhaus search trigger, account pill, and native-style caption controls.
///
/// Interactive controls are placed outside `WindowControlArea::Drag` regions and marked
/// with `.occlude()` so Windows `WM_NCHITTEST` (`HTCAPTION`) never intercepts clicks.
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
        .when(cfg!(target_os = "macos") && !is_fullscreen, |bar| {
            bar.pl(px(80.0)).pr_4()
        })
        .when(!cfg!(target_os = "macos") || is_fullscreen, |bar| {
            bar.pl_4()
        })
        // Left cluster: 40x40 guide toggle, YTM ringed red logo + Music wordmark, history arrows.
        .child(
            h_flex()
                .when(!shell.compact_sidebar && !cfg!(target_os = "macos"), |el| {
                    el.w(px(224.0))
                })
                .flex_shrink_0()
                .items_center()
                .gap_3()
                .occlude()
                .child(
                    div()
                        .id("tb-toggle-sidebar")
                        .role(Role::Button)
                        .aria_label("Toggle Sidebar")
                        .occlude()
                        .size(px(40.0))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(ytm.text_primary)
                        .cursor_pointer()
                        .hover(move |s| s.bg(ytm.hover))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_compact_sidebar(cx);
                        }))
                        .child(Icon::new(sidebar_icon).size_4()),
                )
                .child(
                    h_flex()
                        .id("tb-brand-home")
                        .role(Role::Button)
                        .aria_label("YouTube Music Home")
                        .occlude()
                        .items_center()
                        .gap_2()
                        .px_1()
                        .py_1()
                        .rounded_lg()
                        .cursor_pointer()
                        .hover(move |s| s.bg(ytm.hover))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.navigate(Route::Home, cx);
                        }))
                        .child(
                            // YouTube Music 24x24 ringed red badge.
                            div()
                                .size(px(24.0))
                                .rounded_full()
                                .bg(ytm.brand_red)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .size(px(19.0))
                                        .rounded_full()
                                        .border_1()
                                        .border_color(hsla(0.0, 0.0, 1.0, 0.92))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_color(hsla(0.0, 0.0, 1.0, 1.0))
                                        .child(Icon::new(IconName::Play).size_3()),
                                ),
                        )
                        .child(
                            div()
                                .text_lg()
                                .font_weight(FontWeight::BOLD)
                                .text_color(ytm.text_primary)
                                .child("Music"),
                        ),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .pl_1()
                        .occlude()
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
        // Right-of-sidebar region mirroring the centered 1280px page column so the Bauhaus
        // search box aligns with the left edge of page content at every window width.
        .child(
            h_flex()
                .relative()
                .flex_1()
                .min_w_0()
                .h_full()
                .items_center()
                // Left symmetric drag margin matching page px_8 + centering.
                .child(
                    div()
                        .id("tb-drag-left")
                        .flex_1()
                        .min_w(px(32.0))
                        .h_full()
                        .window_control_area(WindowControlArea::Drag),
                )
                // Centered 1280px content-aligned track containing the 480px Bauhaus search box.
                .child(
                    h_flex()
                        .w(px(YTM_CONTENT_MAX_WIDTH_PX))
                        .min_w_0()
                        .h_full()
                        .items_center()
                        .child(
                            div()
                                .id("tb-command-palette-trigger")
                                .role(Role::Button)
                                .aria_label("Search songs, albums, artists, podcasts")
                                .occlude()
                                .flex()
                                .flex_1()
                                .min_w(px(140.0))
                                .max_w(px(480.0))
                                .items_center()
                                .h(px(40.0))
                                .px_4()
                                .rounded_lg()
                                .bg(ytm.search_bg)
                                .border_1()
                                .border_color(ytm.search_border)
                                .text_sm()
                                .text_color(ytm.text_secondary)
                                .cursor_pointer()
                                .hover(move |s| {
                                    s.bg(ytm.hover_strong).border_color(ytm.text_secondary)
                                })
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
                                ),
                        )
                        // Center drag region reserving space for the right utility/caption overlay.
                        .child(
                            div()
                                .id("tb-drag-center")
                                .flex_1()
                                .min_w(px(220.0))
                                .h_full()
                                .window_control_area(WindowControlArea::Drag),
                        ),
                )
                // Right symmetric drag margin.
                .child(
                    div()
                        .id("tb-drag-right")
                        .flex_1()
                        .min_w(px(32.0))
                        .h_full()
                        .window_control_area(WindowControlArea::Drag),
                )
                // Right-anchored utility cluster + native caption controls outside any Drag region.
                .child(
                    h_flex()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right_0()
                        .items_center()
                        .bg(ytm.canvas)
                        .occlude()
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .items_center()
                                .gap_3()
                                .pl_3()
                                .pr_3()
                                .occlude()
                                .child(
                                    Button::new("tb-toggle-theme")
                                        .ghost()
                                        .small()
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
                        }),
                ),
        )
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
                .occlude()
                .size(px(32.0))
                .rounded_full()
                .bg(cx.theme().primary)
                .text_color(hsla(0.0, 0.0, 1.0, 1.0))
                .text_sm()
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
            .occlude()
            .px_4()
            .h(px(32.0))
            .rounded_full()
            .bg(ytm.chip_bg)
            .text_sm()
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
            .occlude()
            .px_4()
            .h(px(32.0))
            .rounded_full()
            .bg(ytm.pill_bg)
            .text_color(ytm.pill_fg)
            .text_sm()
            .font_weight(FontWeight::MEDIUM)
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
