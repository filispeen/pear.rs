use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, hsla, px,
};
use pear_core::AppCommand;

use crate::app::AppShell;
use crate::data::LoadState;
use crate::router::Route;
use crate::theme::{YTM_CONTENT_MAX_WIDTH_PX, ytm_palette};
use crate::ui::track_list;

/// Default YouTube Music Home mood chips shown before live Explore moods finish loading.
const DEFAULT_HOME_MOODS: &[&str] = &[
    "Energize",
    "Relax",
    "Feel good",
    "Party",
    "Workout",
    "Commute",
    "Romance",
    "Sad",
    "Focus",
    "Sleep",
];

/// Home screen displaying live YouTube Music mood filters, single-row carousels,
/// continuations, and quick queue resume inside a centered content column.
pub fn render_home(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    let ytm = ytm_palette(cx.theme());
    let is_dark = cx.theme().mode.is_dark();
    let (home_sections, has_more, moods) = {
        let catalog = shell.catalog_store.read(cx);
        (
            catalog.home_sections.clone(),
            catalog.home_continuation.is_some(),
            catalog.explore_moods.clone(),
        )
    };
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

    let mood_chips: Vec<_> = if moods.is_empty() {
        DEFAULT_HOME_MOODS
            .iter()
            .enumerate()
            .map(|(idx, label)| {
                track_list::render_ytm_chip(
                    ("home-default-mood-chip", idx),
                    (*label).to_owned(),
                    false,
                    |this, _, cx| {
                        this.load_explore(cx);
                        this.navigate(Route::Explore, cx);
                    },
                    cx,
                )
            })
            .collect()
    } else {
        moods
            .into_iter()
            .take(10)
            .enumerate()
            .map(|(idx, mood)| {
                let mood_id = mood.id.clone();
                track_list::render_ytm_chip(
                    ("home-mood-chip", idx),
                    mood.title,
                    false,
                    move |this, _, cx| {
                        this.select_mood(Some(mood_id.clone()), cx);
                        this.navigate(Route::Explore, cx);
                    },
                    cx,
                )
            })
            .collect()
    };

    v_flex()
        .id("page-home-scroll")
        .relative()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .items_center()
        .px_8()
        .py_6()
        // Smooth feathered atmospheric wash behind the top of Home in dark mode.
        .when(is_dark, |page| {
            const BANDS: [f32; 10] = [
                0.15, 0.13, 0.11, 0.09, 0.072, 0.055, 0.04, 0.026, 0.015, 0.006,
            ];
            page.child(
                v_flex()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .children(BANDS.into_iter().map(|alpha| {
                        div()
                            .w_full()
                            .h(px(26.0))
                            .bg(hsla(214.0 / 360.0, 0.44, 0.24, alpha))
                    })),
            )
        })
        .child(
            v_flex()
                .w_full()
                .max_w(px(YTM_CONTENT_MAX_WIDTH_PX))
                .gap_8()
                // Top row: translucent YTM mood filter chips + unobtrusive icon-only Refresh.
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_4()
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .flex_wrap()
                                .gap_2()
                                .children(mood_chips),
                        )
                        .child(
                            Button::new("home-refresh")
                                .ghost()
                                .xsmall()
                                .icon(IconName::RotateCw)
                                .tooltip("Refresh Home")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.load_home(cx);
                                })),
                        ),
                )
                .child(match &home_sections {
                    LoadState::Idle | LoadState::Loading => v_flex()
                        .p_6()
                        .rounded_lg()
                        .bg(ytm.surface)
                        .border_1()
                        .border_color(ytm.divider)
                        .child(
                            div()
                                .text_sm()
                                .text_color(ytm.text_secondary)
                                .child("Loading YouTube Music home feed..."),
                        )
                        .into_any_element(),
                    LoadState::Error(err) => v_flex()
                        .p_6()
                        .gap_3()
                        .rounded_lg()
                        .bg(ytm.surface)
                        .border_1()
                        .border_color(ytm.divider)
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ytm.text_primary)
                                .child("Could not load Home feed"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(ytm.text_secondary)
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
                        .bg(ytm.surface)
                        .border_1()
                        .border_color(ytm.divider)
                        .child(
                            div()
                                .text_sm()
                                .text_color(ytm.text_secondary)
                                .child("No sections returned by YouTube Music."),
                        )
                        .into_any_element(),
                    LoadState::Loaded(sections) => v_flex()
                        .gap_8()
                        .children(
                            sections
                                .iter()
                                .enumerate()
                                .map(|(idx, section)| {
                                    track_list::render_browse_section(idx, section, shell, cx)
                                }),
                        )
                        .when(has_more, |col| {
                            col.child(
                                h_flex().justify_center().pt_2().child(
                                    div()
                                        .id("home-load-more")
                                        .h(px(36.0))
                                        .px_5()
                                        .rounded_full()
                                        .bg(ytm.chip_bg)
                                        .border_1()
                                        .border_color(ytm.divider)
                                        .text_color(ytm.text_primary)
                                        .text_sm()
                                        .font_weight(FontWeight::MEDIUM)
                                        .flex()
                                        .items_center()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(ytm.chip_hover))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.catalog_store.update(cx, |catalog, cx| {
                                                catalog.load_home_more(cx);
                                            });
                                        }))
                                        .child("Load more"),
                                ),
                            )
                        })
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
                                v_flex()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(ytm.text_secondary)
                                            .child("FROM YOUR QUEUE"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(30.0))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(ytm.text_primary)
                                            .child("Continue listening"),
                                    ),
                            )
                            .child(v_flex().children(quick_rows)),
                    )
                }),
        )
}
