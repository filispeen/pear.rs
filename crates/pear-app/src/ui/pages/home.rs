use gpui_kit::component::button::Button;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Selectable as _, Sizable as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, px,
};
use pear_core::{AlbumId, AppCommand, ArtistId, PlaylistId};

use crate::app::AppShell;
use crate::router::Route;

const MOOD_CHIPS: &[&str] = &["Focus", "Energize", "Workout", "Relax", "Commute", "Party"];

struct ShelfCard {
    id: &'static str,
    title: &'static str,
    subtitle: &'static str,
    route: Route,
}

fn featured_cards() -> [ShelfCard; 4] {
    [
        ShelfCard {
            id: "home-card-ram",
            title: "Random Access Memories",
            subtitle: "Album • Daft Punk",
            route: Route::Album(AlbumId::new("MPREb_ram")),
        },
        ShelfCard {
            id: "home-card-synthwave",
            title: "Night Drive Synthwave",
            subtitle: "Playlist • PEAR Curated",
            route: Route::Playlist(PlaylistId::new("PL_synthwave")),
        },
        ShelfCard {
            id: "home-card-m83",
            title: "M83",
            subtitle: "Artist • Electronic",
            route: Route::Artist(ArtistId::new("UC_m83")),
        },
        ShelfCard {
            id: "home-card-focus",
            title: "Deep Coding Focus",
            subtitle: "Playlist • Instrumental",
            route: Route::Playlist(PlaylistId::new("PL_focus_coding")),
        },
    ]
}

/// Головний екран Home: швидкі настрої, Quick Picks (інтерактивні з чергою) та вітрина рекомендацій.
pub fn render_home(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    let selected_mood = shell.selected_mood;
    let current_idx = shell.queue_current_index;
    let entries = shell.queue_entries.clone();

    v_flex()
        .id("page-home-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .p_6()
        .gap_6()
        // Панель настроїв
        .child(
            h_flex()
                .flex_wrap()
                .gap_2()
                .children(MOOD_CHIPS.iter().copied().enumerate().map(|(idx, mood)| {
                    let active = selected_mood == Some(mood);
                    Button::new(("home-mood", idx))
                        .outline()
                        .small()
                        .label(mood)
                        .selected(active)
                        .toggled(active)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected_mood = if active { None } else { Some(mood) };
                            cx.notify();
                        }))
                })),
        )
        // Quick Picks
        .child(
            v_flex()
                .gap_3()
                .child(
                    v_flex()
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child("START RADIO FROM A SONG"),
                        )
                        .child(
                            div()
                                .text_xl()
                                .font_weight(FontWeight::BOLD)
                                .child("Quick Picks"),
                        ),
                )
                .child(
                    v_flex().gap_1().children(
                        entries.into_iter().enumerate().map(|(index, entry)| {
                            let is_current = current_idx == Some(index);
                            let title = entry.track.title.clone();
                            let artists = entry.track.artists_display();
                            let album = entry
                                .track
                                .album
                                .as_ref()
                                .map_or_else(|| "Single".to_owned(), |a| a.title.clone());
                            let duration = entry.track.duration_display();

                            h_flex()
                                .id(("home-quick-pick", index))
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .px_3()
                                .py_2()
                                .rounded_md()
                                .cursor_pointer()
                                .when(is_current, |row| row.bg(cx.theme().secondary))
                                .hover(|s| s.bg(cx.theme().muted))
                                .on_click(cx.listener(move |this, _, _, _| {
                                    this.dispatch(AppCommand::JumpToQueueIndex(index));
                                }))
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .items_center()
                                        .gap_3()
                                        .child(
                                            div()
                                                .size(px(40.0))
                                                .flex_shrink_0()
                                                .rounded_sm()
                                                .bg(cx.theme().secondary)
                                                .border_1()
                                                .border_color(cx.theme().border)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .child(Icon::new(IconName::Play).size_4()),
                                        )
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(if is_current {
                                                            cx.theme().primary
                                                        } else {
                                                            cx.theme().foreground
                                                        })
                                                        .truncate()
                                                        .child(title),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(cx.theme().muted_foreground)
                                                        .truncate()
                                                        .child(format!("{artists} • {album}")),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(duration),
                                )
                        }),
                    ),
                ),
        )
        // Вітрина рекомендацій
        .child(
            v_flex()
                .gap_3()
                .child(
                    div()
                        .text_xl()
                        .font_weight(FontWeight::BOLD)
                        .child("Recommended for You"),
                )
                .child(
                    h_flex().flex_wrap().gap_4().children(
                        featured_cards().into_iter().map(|card| {
                            let target = card.route;
                            v_flex()
                                .id(card.id)
                                .w(px(184.0))
                                .p_3()
                                .gap_2()
                                .rounded_lg()
                                .bg(cx.theme().sidebar)
                                .border_1()
                                .border_color(cx.theme().border)
                                .cursor_pointer()
                                .hover(|s| s.border_color(cx.theme().primary))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.navigate(target.clone(), cx);
                                }))
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(140.0))
                                        .rounded_md()
                                        .bg(cx.theme().secondary)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(Icon::new(IconName::Play).size_6()),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .truncate()
                                        .child(card.title),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .truncate()
                                        .child(card.subtitle),
                                )
                        }),
                    ),
                ),
        )
}
