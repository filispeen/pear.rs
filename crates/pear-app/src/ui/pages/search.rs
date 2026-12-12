use gpui_kit::component::button::Button;
use gpui_kit::component::input::Input;
use gpui_kit::component::{
    ActiveTheme as _, IconName, Selectable as _, Sizable as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, px,
};
use pear_core::{AppCommand, SearchFilter, SearchResults};

use crate::app::AppShell;
use crate::data::LoadState;
use crate::router::Route;
use crate::ui::track_list;

/// Search screen with live GPUI text input, autocomplete suggestions, category filters, and results.
pub fn render_search(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    let (active_filter, search_query, search_suggestions, search_results) = {
        let catalog = shell.catalog_store.read(cx);
        (
            catalog.search_filter,
            catalog.search_query.clone(),
            catalog.search_suggestions.clone(),
            catalog.search_results.clone(),
        )
    };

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
                .max_w(px(720.0))
                .items_center()
                .gap_2()
                .child(div().flex_1().min_w_0().child(Input::new(&shell.search_input)))
                .child(
                    Button::new("search-submit")
                        .outline()
                        .small()
                        .icon(IconName::Search)
                        .label("Search")
                        .on_click(cx.listener(|this, _, _, cx| {
                            let query = this.search_input.read(cx).value().to_string();
                            this.submit_search(query, cx);
                        })),
                ),
        )
        .when(!search_suggestions.is_empty(), |col| {
            let suggestion_chips: Vec<_> = search_suggestions
                .iter()
                .take(8)
                .enumerate()
                .map(|(idx, suggestion)| {
                    let text = suggestion.clone();
                    Button::new(("search-suggest", idx))
                        .outline()
                        .xsmall()
                        .label(text.clone())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let selected_query = text.clone();
                            this.search_input.update(cx, |input, cx| {
                                input.set_value(selected_query.clone(), window, cx);
                            });
                            this.submit_search(selected_query, cx);
                        }))
                })
                .collect();

            col.child(h_flex().flex_wrap().gap_2().children(suggestion_chips))
        })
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
                            this.set_search_filter(filter, cx);
                        }))
                })),
        )
        .child(match &search_results {
            LoadState::Idle => v_flex()
                .p_6()
                .rounded_lg()
                .bg(cx.theme().sidebar)
                .border_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child("Type a query above and press Enter to search YouTube Music."),
                )
                .into_any_element(),
            LoadState::Loading => v_flex()
                .p_6()
                .rounded_lg()
                .bg(cx.theme().sidebar)
                .border_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("Searching for \"{search_query}\"...")),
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
                        .child("Search failed"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(err.clone()),
                )
                .child(
                    h_flex().child(
                        Button::new("search-retry")
                            .outline()
                            .small()
                            .label("Retry")
                            .on_click(cx.listener(|this, _, _, cx| {
                                let q = this.catalog_store.read(cx).search_query.clone();
                                this.submit_search(q, cx);
                            })),
                    ),
                )
                .into_any_element(),
            LoadState::Loaded(results) => render_search_results(shell, results, cx),
        })
}

fn render_search_results(
    shell: &AppShell,
    results: &SearchResults,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    if results.is_empty() {
        return v_flex()
            .p_6()
            .rounded_lg()
            .bg(cx.theme().sidebar)
            .border_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("No results found for \"{}\".", results.query)),
            )
            .into_any_element();
    }

    let current_id = shell
        .player_store
        .read(cx)
        .snapshot
        .current_track
        .as_ref()
        .map(|t| t.id.clone());

    v_flex()
        .gap_6()
        .when(!results.tracks.is_empty(), |col| {
            let rows: Vec<_> = results
                .tracks
                .iter()
                .enumerate()
                .map(|(idx, track)| {
                    let is_playing = current_id.as_ref() == Some(&track.id);
                    let cover = track
                        .best_thumbnail(120)
                        .and_then(|t| shell.player_store.read(cx).cover_path(&t.url))
                        .map(std::path::Path::to_path_buf);
                    track_list::render_track_row(
                        "search-track-row",
                        idx,
                        track,
                        cover.as_deref(),
                        is_playing,
                        move |this, cx| {
                            let tracks = match &this.catalog_store.read(cx).search_results {
                                LoadState::Loaded(res) => Some(res.tracks.clone()),
                                _ => None,
                            };
                            if let Some(tracks) = tracks {
                                this.dispatch(AppCommand::PlayTracks {
                                    tracks,
                                    start_index: idx,
                                });
                            }
                        },
                        cx,
                    )
                })
                .collect();

            col.child(
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Songs & Videos"),
                    )
                    .child(v_flex().gap_1().children(rows)),
            )
        })
        .when(!results.albums.is_empty(), |col| {
            let cards: Vec<_> = results
                .albums
                .iter()
                .enumerate()
                .map(|(idx, album)| {
                    let cover = track_list::pick_thumbnail_url(&album.thumbnails, 256)
                        .and_then(|url| shell.player_store.read(cx).cover_path(url))
                        .map(std::path::Path::to_path_buf);
                    let subtitle = if album.artists.is_empty() {
                        "Album".to_owned()
                    } else {
                        album
                            .artists
                            .iter()
                            .map(|a| a.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    };
                    track_list::render_nav_card(
                        "search-album-card",
                        idx,
                        album.title.clone(),
                        subtitle,
                        cover.as_deref(),
                        Route::Album(album.id.clone()),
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
                            .child("Albums"),
                    )
                    .child(h_flex().flex_wrap().gap_3().children(cards)),
            )
        })
        .when(!results.playlists.is_empty(), |col| {
            let cards: Vec<_> = results
                .playlists
                .iter()
                .enumerate()
                .map(|(idx, pl)| {
                    let cover = track_list::pick_thumbnail_url(&pl.thumbnails, 256)
                        .and_then(|url| shell.player_store.read(cx).cover_path(url))
                        .map(std::path::Path::to_path_buf);
                    let subtitle = pl
                        .author
                        .as_ref()
                        .map(|a| a.name.clone())
                        .unwrap_or_else(|| "Playlist".to_owned());
                    track_list::render_nav_card(
                        "search-playlist-card",
                        idx,
                        pl.title.clone(),
                        subtitle,
                        cover.as_deref(),
                        Route::Playlist(pl.id.clone()),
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
                            .child("Playlists"),
                    )
                    .child(h_flex().flex_wrap().gap_3().children(cards)),
            )
        })
        .when(!results.artists.is_empty(), |col| {
            let cards: Vec<_> = results
                .artists
                .iter()
                .enumerate()
                .map(|(idx, artist)| {
                    let cover = track_list::pick_thumbnail_url(&artist.thumbnails, 256)
                        .and_then(|url| shell.player_store.read(cx).cover_path(url))
                        .map(std::path::Path::to_path_buf);
                    let subtitle = artist
                        .subscribers
                        .clone()
                        .unwrap_or_else(|| "Artist".to_owned());
                    track_list::render_nav_card(
                        "search-artist-card",
                        idx,
                        artist.name.clone(),
                        subtitle,
                        cover.as_deref(),
                        Route::Artist(artist.id.clone()),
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
                            .child("Artists"),
                    )
                    .child(h_flex().flex_wrap().gap_3().children(cards)),
            )
        })
        .into_any_element()
}
