use std::ops::Range;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Selectable as _, Sizable as _, h_flex, v_flex,
};
use gpui_kit::{
    Context, FontWeight, IntoElement, ParentElement as _, Styled as _, div, px, uniform_list,
};

use crate::app::{AppShell, RightPanelTab};
use crate::ui::track_list;

/// Right drawer panel with Queue, Lyrics, and Related tabs.
pub fn render_right_panel(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    let active_tab = shell.right_panel_tab;

    v_flex()
        .w(px(340.0))
        .h_full()
        .flex_shrink_0()
        .bg(cx.theme().sidebar)
        .border_l_1()
        .border_color(cx.theme().border)
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(
                    h_flex().gap_1().children(
                        [
                            RightPanelTab::Queue,
                            RightPanelTab::Lyrics,
                            RightPanelTab::Related,
                        ]
                        .into_iter()
                        .map(|tab| {
                            let selected = active_tab == tab;
                            Button::new(match tab {
                                RightPanelTab::Queue => "rp-tab-queue",
                                RightPanelTab::Lyrics => "rp-tab-lyrics",
                                RightPanelTab::Related => "rp-tab-related",
                            })
                            .ghost()
                            .xsmall()
                            .label(tab.label())
                            .selected(selected)
                            .toggled(selected)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.right_panel_tab = tab;
                                cx.notify();
                            }))
                        }),
                    ),
                )
                .child(
                    Button::new("rp-close")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .tooltip("Close Panel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_right_panel(cx);
                        })),
                ),
        )
        .child(match active_tab {
            RightPanelTab::Queue => render_queue_tab(shell, cx).into_any_element(),
            RightPanelTab::Lyrics => render_lyrics_tab(shell, cx).into_any_element(),
            RightPanelTab::Related => render_related_tab(cx).into_any_element(),
        })
}

fn render_queue_tab(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    let count = shell.queue_entries.len();
    if count == 0 {
        return v_flex()
            .flex_1()
            .min_h_0()
            .p_2()
            .items_center()
            .justify_center()
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child("Queue is empty"),
            )
            .into_any_element();
    }

    uniform_list(
        "rp-queue-list",
        count,
        cx.processor(|this, range: Range<usize>, _window, cx| {
            let current_idx = this.queue_current_index;
            let mut rows = Vec::with_capacity(range.len());
            for index in range {
                let Some(track) = this.queue_entries.get(index).map(|e| e.track.clone()) else {
                    continue;
                };
                let is_current = current_idx == Some(index);
                let cover_path = track
                    .best_thumbnail(96)
                    .map(|thumb| thumb.url.clone())
                    .and_then(|url| this.ensure_cover(&url, cx).map(std::path::Path::to_path_buf));
                rows.push(track_list::render_queue_row(
                    index,
                    &track,
                    cover_path.as_deref(),
                    is_current,
                    cx,
                ));
            }
            rows
        }),
    )
    .flex_1()
    .h_full()
    .p_2()
    .into_any_element()
}

fn render_lyrics_tab(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    let track_label = shell
        .snapshot
        .current_track
        .as_ref()
        .map_or_else(|| "No active track".to_owned(), |t| t.title.clone());

    v_flex()
        .flex_1()
        .items_center()
        .justify_center()
        .p_6()
        .gap_2()
        .child(Icon::new(IconName::FileText).size_6())
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .child(track_label),
        )
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child("Synced LRC lyrics (LRCLib + YT Music) will connect in Stage 5."),
        )
}

fn render_related_tab(cx: &mut Context<AppShell>) -> impl IntoElement {
    v_flex()
        .flex_1()
        .items_center()
        .justify_center()
        .p_6()
        .gap_2()
        .child(Icon::new(IconName::Star).size_6())
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .child("Related Tracks & Radio"),
        )
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child("Similar songs and albums from InnerTube will load in Stages 3 and 4."),
        )
}
