use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div,
};
use pear_core::AppCommand;

use crate::app::AppShell;
use crate::data::LoadState;
use crate::ui::track_list;

/// Home screen displaying live YouTube Music shelves and active queue quick picks.
pub fn render_home(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    let home_sections = shell.catalog_store.read(cx).home_sections.clone();
    let (current_idx, quick_queue): (Option<usize>, Vec<_>) = {
        let player = shell.player_store.read(cx);
        let quick = player
            .queue_entries
            .iter()
            .take(8)
            .map(|entry| {
                let cover = entry
                    .track
                    .best_thumbnail(96)
                    .and_then(|t| player.cover_path(&t.url))
                    .map(std::path::Path::to_path_buf);
                (entry.track.clone(), cover)
            })
            .collect();
        (player.queue_current_index, quick)
    };

    v_flex()
        .id("page-home-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .p_6()
        .gap_6()
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_2xl()
                        .font_weight(FontWeight::BOLD)
                        .child("Home"),
                )
                .child(
                    Button::new("home-refresh")
                        .outline()
                        .small()
                        .label("Refresh")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.load_home(cx);
                        })),
                ),
        )
        .child(match &home_sections {
            LoadState::Idle | LoadState::Loading => v_flex()
                .p_6()
                .rounded_lg()
                .bg(cx.theme().sidebar)
                .border_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child("Loading YouTube Music home feed..."),
                )
                .into_any_element(),
            LoadState::Error(err) => v_flex()
                .p_6()
                .gap_3()
                .rounded_lg()
                .bg(cx.theme().sidebar)
                .border_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Could not load Home feed"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(err.clone()),
                )
                .child(
                    h_flex().child(
                        Button::new("home-retry")
                            .outline()
                            .small()
                            .label("Retry")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.load_home(cx);
                            })),
                    ),
                )
                .into_any_element(),
            LoadState::Loaded(sections) if sections.is_empty() => v_flex()
                .p_6()
                .rounded_lg()
                .bg(cx.theme().sidebar)
                .border_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child("No sections returned by YouTube Music."),
                )
                .into_any_element(),
            LoadState::Loaded(sections) => v_flex()
                .gap_6()
                .children(
                    sections
                        .iter()
                        .enumerate()
                        .map(|(idx, section)| {
                            track_list::render_browse_section(idx, section, shell, cx)
                        }),
                )
                .into_any_element(),
        })
        .when(!quick_queue.is_empty(), |col| {
            let quick_rows: Vec<_> = quick_queue
                .iter()
                .enumerate()
                .map(|(index, (track, cover))| {
                    let is_current = current_idx == Some(index);
                    track_list::render_track_row(
                        "home-queue-row",
                        index,
                        track,
                        cover.as_deref(),
                        is_current,
                        move |this, _| {
                            this.dispatch(AppCommand::JumpToQueueIndex(index));
                        },
                        cx,
                    )
                })
                .collect();

            col.child(
                v_flex()
                    .gap_3()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Continue Listening"),
                    )
                    .child(v_flex().gap_1().children(quick_rows)),
            )
        })
}
