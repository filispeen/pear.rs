use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, px,
};

use crate::app::AppShell;
use crate::data::LoadState;
use crate::theme::ytm_palette;
use crate::ui::track_list;

/// Explore screen with YouTube Music 3-tile header (New releases, Charts, Moods & genres)
/// and live `FEmusic_explore` shelves.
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
        .px_8()
        .py_6()
        .gap_8()
        // YouTube Music 3-button Explore banner row: New releases | Charts | Moods & genres.
        .child(
            h_flex()
                .w_full()
                .gap_4()
                .items_center()
                .child(
                    h_flex()
                        .id("explore-tile-new-releases")
                        .flex_1()
                        .h(px(56.0))
                        .px_4()
                        .gap_3()
                        .items_center()
                        .rounded_lg()
                        .bg(if new_releases_active {
                            ytm.active
                        } else {
                            ytm.surface
                        })
                        .border_1()
                        .border_color(ytm.divider)
                        .cursor_pointer()
                        .hover(move |s| s.bg(ytm.hover_strong))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.load_explore(cx);
                        }))
                        .child(
                            div()
                                .text_color(ytm.text_secondary)
                                .child(Icon::new(IconName::Star).size_5()),
                        )
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::BOLD)
                                .text_color(ytm.text_primary)
                                .child("New releases"),
                        ),
                )
                .child(
                    h_flex()
                        .id("explore-charts")
                        .flex_1()
                        .h(px(56.0))
                        .px_4()
                        .gap_3()
                        .items_center()
                        .rounded_lg()
                        .bg(if charts_active {
                            ytm.active
                        } else {
                            ytm.surface
                        })
                        .border_1()
                        .border_color(ytm.divider)
                        .cursor_pointer()
                        .hover(move |s| s.bg(ytm.hover_strong))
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
                                .child(Icon::new(IconName::Globe).size_5()),
                        )
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::BOLD)
                                .text_color(ytm.text_primary)
                                .child("Charts"),
                        ),
                )
                .child(
                    h_flex()
                        .id("explore-tile-moods")
                        .flex_1()
                        .h(px(56.0))
                        .px_4()
                        .gap_3()
                        .items_center()
                        .rounded_lg()
                        .bg(if active_mood.is_some() {
                            ytm.active
                        } else {
                            ytm.surface
                        })
                        .border_1()
                        .border_color(ytm.divider)
                        .cursor_pointer()
                        .hover(move |s| s.bg(ytm.hover_strong))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.select_mood(None, cx);
                        }))
                        .child(
                            div()
                                .text_color(ytm.text_secondary)
                                .child(Icon::new(IconName::LayoutDashboard).size_5()),
                        )
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::BOLD)
                                .text_color(ytm.text_primary)
                                .child("Moods & genres"),
                        ),
                )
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
        )
        .when(!explore_moods.is_empty(), |col| {
            let all_selected = !charts_active && active_mood.is_none();
            let mood_chips: Vec<_> = explore_moods
                .iter()
                .enumerate()
                .map(|(idx, mood)| {
                    let selected = !charts_active && active_mood == Some(mood.id.as_str());
                    let mood_id = mood.id.clone();
                    track_list::render_ytm_chip(
                        ("explore-mood", idx),
                        mood.title.clone(),
                        selected,
                        move |this, _, cx| {
                            if selected {
                                this.select_mood(None, cx);
                            } else {
                                this.select_mood(Some(mood_id.clone()), cx);
                            }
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
                            .text_2xl()
                            .font_weight(FontWeight::BOLD)
                            .text_color(ytm.text_primary)
                            .child("Moods & genres"),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_2()
                            .child(track_list::render_ytm_chip(
                                "explore-mood-all",
                                "All",
                                all_selected,
                                |this, _, cx| {
                                    this.select_mood(None, cx);
                                },
                                cx,
                            ))
                            .children(mood_chips),
                    ),
            )
        })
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
}
