use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, hsla, px,
};

use crate::app::AppShell;
use crate::data::LoadState;
use crate::theme::ytm_palette;
use crate::ui::track_list;

/// 12-color YouTube Music palette for the 6px left accent stripe on Moods & genres tiles.
fn mood_stripe_color(index: usize) -> Hsla {
    const PALETTE: [(f32, f32, f32); 12] = [
        (0.38, 0.72, 0.52), // green
        (0.49, 0.75, 0.48), // teal
        (0.02, 0.84, 0.62), // coral
        (0.13, 0.90, 0.56), // yellow
        (0.58, 0.82, 0.58), // blue
        (0.76, 0.68, 0.62), // purple
        (0.92, 0.78, 0.60), // pink
        (0.07, 0.88, 0.56), // orange
        (0.53, 0.80, 0.55), // cyan
        (0.24, 0.72, 0.52), // lime
        (0.66, 0.74, 0.60), // indigo
        (0.99, 0.80, 0.54), // red
    ];
    let (h, s, l) = PALETTE[index % PALETTE.len()];
    hsla(h, s, l, 1.0)
}

/// Explore screen matching YouTube Music: tall 3-tile header, horizontal release shelves,
/// and signature colored-stripe Moods & genres grid inside a centered column.
pub fn render_explore(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    let ytm = ytm_palette(cx.theme());
    let (active_mood_id, charts_active, explore_moods, explore_sections) = {
        let catalog = shell.catalog_store.read(cx);
        let sections = if catalog.charts_active {
            catalog.charts_sections.clone()
        } else {
            catalog.explore_sections.clone()
        };
        (
            catalog.active_mood_id.clone(),
            catalog.charts_active,
            catalog.explore_moods.clone(),
            sections,
        )
    };
    let active_mood = active_mood_id.as_deref();
    let new_releases_active = !charts_active && active_mood.is_none();

    v_flex()
        .id("page-explore-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .items_center()
        .px_8()
        .py_6()
        .child(
            v_flex()
                .w_full()
                .max_w(px(1280.0))
                .gap_8()
                // Tall 108px YouTube Music 3-tile banner row: New releases | Charts | Moods & genres.
                .child(
                    h_flex()
                        .w_full()
                        .gap_4()
                        .items_stretch()
                        .child(
                            v_flex()
                                .id("explore-tile-new-releases")
                                .flex_1()
                                .h(px(108.0))
                                .p_5()
                                .justify_between()
                                .rounded_lg()
                                .bg(if new_releases_active {
                                    ytm.active
                                } else {
                                    ytm.surface_elevated
                                })
                                .cursor_pointer()
                                .hover(move |s| s.bg(ytm.chip_hover))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.load_explore(cx);
                                }))
                                .child(
                                    div()
                                        .text_color(ytm.text_secondary)
                                        .child(Icon::new(IconName::Star).size_6()),
                                )
                                .child(
                                    div()
                                        .text_lg()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(ytm.text_primary)
                                        .child("New releases"),
                                ),
                        )
                        .child(
                            v_flex()
                                .id("explore-charts")
                                .flex_1()
                                .h(px(108.0))
                                .p_5()
                                .justify_between()
                                .rounded_lg()
                                .bg(if charts_active {
                                    ytm.active
                                } else {
                                    ytm.surface_elevated
                                })
                                .cursor_pointer()
                                .hover(move |s| s.bg(ytm.chip_hover))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if charts_active {
                                        this.load_explore(cx);
                                    } else {
                                        this.load_charts(None, cx);
                                    }
                                }))
                                .child(
                                    div()
                                        .text_color(ytm.text_secondary)
                                        .child(Icon::new(IconName::Globe).size_6()),
                                )
                                .child(
                                    div()
                                        .text_lg()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(ytm.text_primary)
                                        .child("Charts"),
                                ),
                        )
                        .child(
                            v_flex()
                                .id("explore-tile-moods")
                                .flex_1()
                                .h(px(108.0))
                                .p_5()
                                .justify_between()
                                .rounded_lg()
                                .bg(if active_mood.is_some() {
                                    ytm.active
                                } else {
                                    ytm.surface_elevated
                                })
                                .cursor_pointer()
                                .hover(move |s| s.bg(ytm.chip_hover))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.select_mood(None, cx);
                                }))
                                .child(
                                    div()
                                        .text_color(ytm.text_secondary)
                                        .child(Icon::new(IconName::LayoutDashboard).size_6()),
                                )
                                .child(
                                    div()
                                        .text_lg()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(ytm.text_primary)
                                        .child("Moods & genres"),
                                ),
                        )
                        .child(
                            v_flex()
                                .justify_start()
                                .child(
                                    Button::new("explore-refresh")
                                        .ghost()
                                        .small()
                                        .icon(IconName::RotateCw)
                                        .tooltip("Refresh Explore")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if charts_active {
                                                this.load_charts(None, cx);
                                            } else {
                                                this.load_explore(cx);
                                            }
                                        })),
                                ),
                        ),
                )
                // Explore / New albums & singles / Charts shelves ABOVE Moods & genres.
                .child(match &explore_sections {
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
                                .child(if charts_active {
                                    "Loading Charts..."
                                } else {
                                    "Loading Explore sections..."
                                }),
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
                                .child(if charts_active {
                                    "Could not load Charts"
                                } else {
                                    "Could not load Explore"
                                }),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(ytm.text_secondary)
                                .child(err.clone()),
                        )
                        .child(
                            h_flex().child(
                                Button::new("explore-retry")
                                    .outline()
                                    .small()
                                    .label("Retry")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if charts_active {
                                            this.load_charts(None, cx);
                                        } else {
                                            this.load_explore(cx);
                                        }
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
                                .child("No items found for this category."),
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
                        .into_any_element(),
                })
                // Signature YouTube Music Moods & genres 6px colored-stripe grid.
                .when(!explore_moods.is_empty(), |col| {
                    let mood_tiles: Vec<_> = explore_moods
                        .iter()
                        .enumerate()
                        .map(|(idx, mood)| {
                            let selected =
                                !charts_active && active_mood == Some(mood.id.as_str());
                            let mood_id = mood.id.clone();
                            let stripe = mood_stripe_color(idx);
                            h_flex()
                                .id(("explore-mood", idx))
                                .w(px(196.0))
                                .h(px(48.0))
                                .items_center()
                                .rounded_sm()
                                .overflow_hidden()
                                .bg(ytm.surface_elevated)
                                .when(selected, |tile| {
                                    tile.border_1().border_color(ytm.text_primary)
                                })
                                .cursor_pointer()
                                .hover(move |s| s.bg(ytm.chip_hover))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if selected {
                                        this.select_mood(None, cx);
                                    } else {
                                        this.select_mood(Some(mood_id.clone()), cx);
                                    }
                                }))
                                .child(div().w(px(6.0)).h_full().flex_shrink_0().bg(stripe))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .px_3()
                                        .text_sm()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(ytm.text_primary)
                                        .truncate()
                                        .child(mood.title.clone()),
                                )
                        })
                        .collect();

                    col.child(
                        v_flex()
                            .gap_4()
                            .child(
                                h_flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_2xl()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(ytm.text_primary)
                                            .child("Moods & genres"),
                                    )
                                    .when(active_mood.is_some(), |hdr| {
                                        hdr.child(track_list::render_ytm_chip(
                                            "explore-mood-all",
                                            "Clear filter",
                                            false,
                                            |this, _, cx| {
                                                this.select_mood(None, cx);
                                            },
                                            cx,
                                        ))
                                    }),
                            )
                            .child(h_flex().flex_wrap().gap_3().children(mood_tiles)),
                    )
                }),
        )
}
