use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, TitleBar, h_flex,
};
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    Role, StatefulInteractiveElement as _, Styled as _, div, px,
};

use crate::app::AppShell;
use crate::theme;

/// Custom titlebar with browser-style Back/Forward navigation, Command Palette trigger, and theme toggle.
#[inline(never)]
pub fn render_titlebar(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let can_back = shell.history.can_go_back();
    let can_forward = shell.history.can_go_forward();
    let is_dark = cx.theme().mode.is_dark();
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

    TitleBar::new().child(
        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_3()
            .pr_2()
            .child(
                h_flex()
                    .items_center()
                    .gap_1()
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
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .pl_2()
                            .child(
                                div()
                                    .size(px(8.0))
                                    .rounded_full()
                                    .bg(cx.theme().primary),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("PEAR"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format!("/ {current_title}")),
                            ),
                    ),
            )
            .child(
                div()
                    .id("tb-command-palette-trigger")
                    .role(Role::Button)
                    .aria_label("Open Command Palette")
                    .flex()
                    .items_center()
                    .justify_between()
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
                h_flex().items_center().gap_1().child(
                    Button::new("tb-toggle-theme")
                        .ghost()
                        .xsmall()
                        .icon(theme_icon)
                        .tooltip("Switch Light / Dark Theme")
                        .on_click(|_, _, cx| {
                            theme::toggle_theme_mode(cx);
                        }),
                ),
            ),
    )
    .into_any_element()
}
