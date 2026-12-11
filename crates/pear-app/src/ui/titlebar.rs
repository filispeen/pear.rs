use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, h_flex,
};
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    Role, StatefulInteractiveElement as _, Styled as _, Window, WindowControlArea, div, hsla,
    prelude::FluentBuilder as _, px,
};

use crate::app::AppShell;

const TITLEBAR_HEIGHT_PX: f32 = 34.0;
const CAPTION_BUTTON_WIDTH_PX: f32 = 34.0;

/// Custom titlebar with browser-style Back/Forward navigation, Command Palette trigger, and theme toggle.
///
/// Interactive controls are placed outside `WindowControlArea::Drag` regions so Windows
/// `WM_NCHITTEST` (`HTCAPTION`) never intercepts hover or click events on titlebar buttons.
#[inline(never)]
pub fn render_titlebar(
    shell: &AppShell,
    window: &Window,
    cx: &mut Context<AppShell>,
) -> AnyElement {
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
    let current_title = shell.history.current().title();

    h_flex()
        .id("app-titlebar")
        .w_full()
        .h(px(TITLEBAR_HEIGHT_PX))
        .flex_shrink_0()
        .items_center()
        .bg(cx.theme().background)
        .border_b_1()
        .border_color(cx.theme().border)
        .when(cfg!(target_os = "macos") && !is_fullscreen, |bar| {
            bar.pl(px(80.0))
        })
        .when(!cfg!(target_os = "macos") || is_fullscreen, |bar| {
            bar.pl_3()
        })
        .child(
            h_flex()
                .items_center()
                .gap_1()
                .occlude()
                .child(
                    Button::new("tb-toggle-sidebar")
                        .ghost()
                        .xsmall()
                        .icon(sidebar_icon)
                        .tooltip("Toggle Compact Sidebar (Ctrl+B)")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_compact_sidebar(cx);
                        })),
                )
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
        )
        .child(
            h_flex()
                .id("tb-drag-left")
                .flex_1()
                .min_w_0()
                .h_full()
                .items_center()
                .gap_2()
                .pl_2()
                .window_control_area(WindowControlArea::Drag)
                .child(
                    div()
                        .size(px(8.0))
                        .rounded_full()
                        .flex_shrink_0()
                        .bg(cx.theme().primary),
                )
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .flex_shrink_0()
                        .child("PEAR"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .truncate()
                        .child(format!("/ {current_title}")),
                ),
        )
        .child(
            div()
                .id("tb-command-palette-trigger")
                .role(Role::Button)
                .aria_label("Open Command Palette")
                .occlude()
                .flex()
                .items_center()
                .justify_between()
                .flex_shrink_0()
                .w(px(320.0))
                .h(px(24.0))
                .px_3()
                .rounded_md()
                .bg(cx.theme().secondary)
                .border_1()
                .border_color(cx.theme().border)
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .cursor_pointer()
                .hover(|s| s.border_color(cx.theme().primary))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_command_palette(window, cx);
                }))
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(Icon::new(IconName::Search).size_3())
                        .child("Command Palette & Search..."),
                )
                .child(
                    div()
                        .px_1()
                        .rounded_sm()
                        .bg(cx.theme().muted)
                        .text_xs()
                        .child("Ctrl+K"),
                ),
        )
        .child(
            div()
                .id("tb-drag-right")
                .flex_1()
                .min_w_0()
                .h_full()
                .window_control_area(WindowControlArea::Drag),
        )
        .child(
            h_flex()
                .items_center()
                .gap_1()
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
                ),
        )
        .when(!cfg!(target_os = "macos"), |bar| {
            bar.child(render_window_controls(is_maximized, cx))
        })
        .into_any_element()
}

fn render_window_controls(is_maximized: bool, cx: &mut Context<AppShell>) -> AnyElement {
    let hover_bg = cx.theme().secondary;
    let icon_color = cx.theme().foreground;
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
