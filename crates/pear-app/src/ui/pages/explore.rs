use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div,
};

use crate::app::AppShell;
use crate::data::LoadState;
use crate::ui::track_list;

/// Explore screen with live YouTube Music moods/genres and browse shelves.
pub fn render_explore(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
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

    v_flex()
        .id("page-explore-scroll")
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
                        .child("Explore"),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("explore-charts")
                                .outline()
                                .small()
                                .label("Charts")
                                .selected(charts_active)
                                .toggled(charts_active)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if charts_active {
                                        this.load_explore(cx);
                                    } else {
                                        this.load_charts(None, cx);
                                    }
                                })),
                        )
                        .child(
                            Button::new("explore-refresh")
                                .outline()
                                .small()
                                .label("Refresh")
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
        .when(!explore_moods.is_empty(), |col| {
            let all_selected = !charts_active && active_mood.is_none();
            let mood_buttons: Vec<_> = explore_moods
                .iter()
                .enumerate()
                .map(|(idx, mood)| {
                    let selected = !charts_active && active_mood == Some(mood.id.as_str());
                    let mood_id = mood.id.clone();
                    let label = mood.title.clone();
                    Button::new(("explore-mood", idx))
                        .outline()
                        .small()
                        .label(label)
                        .selected(selected)
                        .toggled(selected)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if selected {
                                this.select_mood(None, cx);
                            } else {
                                this.select_mood(Some(mood_id.clone()), cx);
                            }
                        }))
                })
                .collect();

            col.child(
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(cx.theme().muted_foreground)
                            .child("Moods & Genres"),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                Button::new("explore-mood-all")
                                    .outline()
                                    .small()
                                    .label("All")
                                    .selected(all_selected)
                                    .toggled(all_selected)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.select_mood(None, cx);
                                    })),
                            )
                            .children(mood_buttons),
                    ),
            )
        })
        .child(match &explore_sections {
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
                .bg(cx.theme().sidebar)
                .border_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(if charts_active {
                            "Could not load Charts"
                        } else {
                            "Could not load Explore"
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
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
                .bg(cx.theme().sidebar)
                .border_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child("No items found for this category."),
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
}
