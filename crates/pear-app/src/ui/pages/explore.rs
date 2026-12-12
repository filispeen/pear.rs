use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, hsla, px,
};
use pear_ytm::MoodCategory;

use crate::app::AppShell;
use crate::data::LoadState;
use crate::theme::{YTM_CONTENT_MAX_WIDTH_PX, YtmPalette, ytm_palette};
use crate::ui::track_list;

/// Standard 24 YouTube Music moods & genres shown when live mood categories are not yet populated.
const DEFAULT_EXPLORE_MOODS: &[&str] = &[
    "Feel good",
    "Dance & electronic",
    "Romance",
    "1970s",
    "Workout",
    "Focus",
    "Blues",
    "R&B & soul",
    "1990s",
    "Classical",
    "Folk & acoustic",
    "Commute",
    "Sleep",
    "Jazz",
    "Pop",
    "1980s",
    "Indie & alternative",
    "Sad",
    "Energize",
    "Chill",
    "K-Pop",
    "Soundtracks",
    "Hip-hop",
    "Metal",
];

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

/// Renders the signature YouTube Music 6-column colored-stripe Moods & genres grid.
fn render_moods_and_genres_grid(
    explore_moods: &[MoodCategory],
    charts_active: bool,
    active_mood: Option<&str>,
    ytm: YtmPalette,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let mood_tiles: Vec<AnyElement> = if explore_moods.is_empty() {
        DEFAULT_EXPLORE_MOODS
            .iter()
            .enumerate()
            .map(|(idx, title)| {
                let stripe = mood_stripe_color(idx);
                h_flex()
                    .id(("explore-default-mood", idx))
                    .flex_1().min_w_0()
                    .h(px(48.0))
                    .items_center()
                    .rounded_lg()
                    .overflow_hidden()
                    .bg(ytm.surface_elevated)
                    .cursor_pointer()
                    .hover(move |s| s.bg(ytm.chip_hover))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.load_explore(cx);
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
                            .child(*title),
                    )
                    .into_any_element()
            })
            .collect()
    } else {
        explore_moods
            .iter()
            .take(24)
            .enumerate()
            .map(|(idx, mood)| {
                let selected = !charts_active && active_mood == Some(mood.id.as_str());
                let mood_id = mood.id.clone();
                let stripe = mood_stripe_color(idx);
                h_flex()
                    .id(("explore-mood", idx))
                    .flex_1().min_w_0()
                    .h(px(48.0))
                    .items_center()
                    .rounded_lg()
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
                    .into_any_element()
            })
            .collect()
    };

    v_flex()
        .gap_4()
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(30.0))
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
        .child({
            let mut rows_col = v_flex().w_full().gap_3();
            let mut iter = mood_tiles.into_iter();
            loop {
                let row_items: Vec<AnyElement> = iter.by_ref().take(6).collect();
                if row_items.is_empty() {
                    break;
                }
                let missing = 6usize.saturating_sub(row_items.len());
                let mut row = h_flex().w_full().gap_3().children(row_items);
                for _ in 0..missing {
                    row = row.child(div().flex_1().min_w_0());
                }
                rows_col = rows_col.child(row);
            }
            rows_col
        })
        .into_any_element()
}

/// Explore screen matching YouTube Music: full-width 3-tile header, New albums & singles,
/// signature 6-column colored-stripe Moods & genres grid, and Trending / remaining shelves.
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

    let moods_grid =
        render_moods_and_genres_grid(&explore_moods, charts_active, active_mood, ytm, cx);

    let sections_body: AnyElement = match &explore_sections {
        LoadState::Idle | LoadState::Loading => v_flex()
            .gap_8()
            .child(
                v_flex()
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
                    ),
            )
            .child(moods_grid)
            .into_any_element(),
        LoadState::Error(err) => v_flex()
            .gap_8()
            .child(
                v_flex()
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
                    ),
            )
            .child(moods_grid)
            .into_any_element(),
        LoadState::Loaded(sections) if sections.is_empty() => v_flex()
            .gap_8()
            .child(
                v_flex()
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
                    ),
            )
            .child(moods_grid)
            .into_any_element(),
        LoadState::Loaded(sections) if new_releases_active => {
            // Exact music.youtube.com/explore order:
            // 1. First shelf (New albums & singles)
            // 2. Moods & genres 6-column stripe grid
            // 3. Trending and remaining shelves
            let first_shelf = sections
                .first()
                .map(|section| track_list::render_browse_section(0, section, shell, cx));
            let remaining_shelves: Vec<_> = sections
                .iter()
                .enumerate()
                .skip(1)
                .map(|(idx, section)| track_list::render_browse_section(idx, section, shell, cx))
                .collect();
            v_flex()
                .gap_8()
                .when_some(first_shelf, |col, shelf| col.child(shelf))
                .child(moods_grid)
                .children(remaining_shelves)
                .into_any_element()
        }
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
            .child(moods_grid)
            .into_any_element(),
    };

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
                .max_w(px(YTM_CONTENT_MAX_WIDTH_PX))
                .gap_8()
                // Full-width tall 108px YouTube Music 3-tile banner row: New releases | Charts | Moods & genres.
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
                        ),
                )
                .child(sections_body),
        )
}
