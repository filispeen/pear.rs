use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, px,
};
use pear_core::{AppCommand, SearchFilter};

use crate::app::AppShell;

/// Search screen with category filters (input and live InnerTube suggestions connect in Stages 3 and 4).
pub fn render_search(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    let active_filter = shell.search_filter;
    let entries = shell.queue_entries.clone();

    v_flex()
        .id("page-search-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .p_6()
        .gap_5()
        .child(
            div()
                .text_2xl()
                .font_weight(FontWeight::BOLD)
                .child("Search"),
        )
        .child(
            h_flex()
                .w_full()
                .max_w(px(640.0))
                .h(px(40.0))
                .px_3()
                .gap_2()
                .items_center()
                .rounded_md()
                .bg(cx.theme().sidebar)
                .border_1()
                .border_color(cx.theme().border)
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(Icon::new(IconName::Search).size_4())
                .child("Search input & InnerTube live suggestions connect in Stages 3 and 4..."),
        )
        .child(
            h_flex()
                .flex_wrap()
                .gap_2()
                .children(SearchFilter::all().iter().copied().enumerate().map(|(idx, filter)| {
                    let selected = active_filter == filter;
                    Button::new(("search-filter", idx))
                        .outline()
                        .small()
                        .label(filter.label())
                        .selected(selected)
                        .toggled(selected)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.search_filter = filter;
                            cx.notify();
                        }))
                })),
        )
        .child(
            v_flex()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("Demo Catalog ({})", active_filter.label())),
                )
                .children(entries.into_iter().enumerate().map(|(idx, entry)| {
                    let title = entry.track.title.clone();
                    let artists = entry.track.artists_display();
                    let duration = entry.track.duration_display();
                    h_flex()
                        .id(("search-demo-row", idx))
                        .w_full()
                        .items_center()
                        .justify_between()
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .bg(cx.theme().sidebar)
                        .border_1()
                        .border_color(cx.theme().border)
                        .cursor_pointer()
                        .hover(|s| s.border_color(cx.theme().primary))
                        .on_click(cx.listener(move |this, _, _, _| {
                            this.dispatch(AppCommand::JumpToQueueIndex(idx));
                        }))
                        .child(
                            v_flex()
                                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(title))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(artists),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(duration),
                        )
                })),
        )
}
