use gpui_kit::component::button::Button;
use gpui_kit::component::input::Input;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    Role, StatefulInteractiveElement as _, Styled as _, div, px,
};
use pear_core::{AppCommand, SearchFilter, SearchResults};

use crate::app::AppShell;
use crate::data::LoadState;
use crate::router::Route;
use crate::theme::{YTM_CONTENT_MAX_WIDTH_PX, ytm_palette};
use crate::ui::track_list;

/// Search screen with YouTube Music style input, autocomplete suggestions panel,
/// filter chips, Top Result spotlight card, and continuations.
pub fn render_search(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    let ytm = ytm_palette(cx.theme());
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
        .items_center()
        .px_8()
        .py_6()
        .child(
            v_flex()
                .w_full()
                .max_w(px(YTM_CONTENT_MAX_WIDTH_PX))
                .gap_6()
        .child(
            v_flex()
                .w_full()
                .max_w(px(720.0))
                .gap_2()
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().min_w_0().child(Input::new(&shell.search_input)))
                        .child(
                            div()
                                .id("search-submit")
                                .role(Role::Button)
                                .h(px(36.0))
                                .px_4()
                                .rounded_full()
                                .bg(ytm.pill_bg)
                                .text_color(ytm.pill_fg)
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .flex()
                                .items_center()
                                .gap_2()
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let query = this.search_input.read(cx).value().to_string();
                                    this.submit_search(query, cx);
                                }))
                                .child(Icon::new(IconName::Search).size_3())
                                .child("Search"),
                        ),
                )
                .when(!search_suggestions.is_empty(), |col| {
                    let suggestion_rows: Vec<_> = search_suggestions
                        .iter()
                        .take(8)
                        .enumerate()
                        .map(|(idx, suggestion)| {
                            let text = suggestion.clone();
                            let label = text.clone();
                            h_flex()
                                .id(("search-suggest", idx))
                                .role(Role::Button)
                                .w_full()
                                .h(px(36.0))
                                .px_3()
                                .gap_3()
                                .items_center()
                                .rounded_md()
                                .cursor_pointer()
                                .hover(move |s| s.bg(ytm.hover))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let selected_query = text.clone();
                                    this.search_input.update(cx, |input, cx| {
                                        input.set_value(selected_query.clone(), window, cx);
                                    });
                                    this.submit_search(selected_query, cx);
                                }))
                                .child(
                                    div()
                                        .text_color(ytm.text_muted)
                                        .child(Icon::new(IconName::Search).size_3()),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(ytm.text_primary)
                                        .truncate()
                                        .child(label),
                                )
                        })
                        .collect();

                    col.child(
                        v_flex()
                            .p_1()
                            .rounded_lg()
                            .bg(ytm.surface_elevated)
                            .border_1()
                            .border_color(ytm.border_strong)
                            .children(suggestion_rows),
                    )
                }),
        )
        .child(
            h_flex()
                .flex_wrap()
                .gap_2()
                .children(SearchFilter::all().iter().copied().enumerate().map(|(idx, filter)| {
                    let selected = active_filter == filter;
                    track_list::render_ytm_chip(
                        ("search-filter", idx),
                        filter.label(),
                        selected,
                        move |this, _, cx| {
                            this.set_search_filter(filter, cx);
                        },
                        cx,
                    )
                })),
        )
        .child(match &search_results {
            LoadState::Idle => v_flex()
                .p_6()
                .rounded_lg()
                .bg(ytm.surface)
                .border_1()
                .border_color(ytm.divider)
                .child(
                    div()
                        .text_sm()
                        .text_color(ytm.text_secondary)
                        .child("Type a query above and press Enter to search YouTube Music."),
                )
                .into_any_element(),
            LoadState::Loading => v_flex()
                .p_6()
                .rounded_lg()
                .bg(ytm.surface)
                .border_1()
                .border_color(ytm.divider)
                .child(
                    div()
                        .text_sm()
                        .text_color(ytm.text_secondary)
                        .child(format!("Searching for \"{search_query}\"...")),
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
                        .child("Search failed"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(ytm.text_secondary)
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
        }),
        )
}

fn render_search_results(
    shell: &AppShell,
    results: &SearchResults,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let ytm = ytm_palette(cx.theme());
    if results.is_empty() {
        return v_flex()
            .p_6()
            .rounded_lg()
            .bg(ytm.surface)
            .border_1()
            .border_color(ytm.divider)
            .child(
                div()
                    .text_sm()
                    .text_color(ytm.text_secondary)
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
    let has_more = results.continuation.is_some();

    v_flex()
        .gap_8()
        // YouTube Music Top Result spotlight card when a primary song match exists.
        .when_some(results.tracks.first().cloned(), |col, top_track| {
            let cover = top_track
                .best_thumbnail(256)
                .and_then(|t| shell.player_store.read(cx).cover_path(&t.url))
                .map(std::path::Path::to_path_buf);
            let title = top_track.title.clone();
            let subtitle = format!(
                "Song - {} - {}",
                top_track.artists_display(),
                top_track.duration_display()
            );
            let play_track = top_track.clone();
            let radio_track = top_track;

            col.child(
                v_flex()
                    .gap_3()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::BOLD)
                            .text_color(ytm.text_primary)
                            .child("Top result"),
                    )
                    .child(
                        h_flex()
                            .max_w(px(640.0))
                            .p_4()
                            .gap_4()
                            .items_center()
                            .rounded_lg()
                            .bg(ytm.surface)
                            .border_1()
                            .border_color(ytm.divider)
                            .child(track_list::render_card_cover_art(
                                cover.as_deref(),
                                96.0,
                                false,
                                cx,
                            ))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_lg()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(ytm.text_primary)
                                            .truncate()
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(ytm.text_secondary)
                                            .truncate()
                                            .child(subtitle),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .pt_1()
                                            .child(
                                                h_flex()
                                                    .id("search-top-play")
                                                    .role(Role::Button)
                                                    .h(px(34.0))
                                                    .px_4()
                                                    .gap_2()
                                                    .items_center()
                                                    .rounded_full()
                                                    .bg(ytm.pill_bg)
                                                    .text_color(ytm.pill_fg)
                                                    .text_xs()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .cursor_pointer()
                                                    .on_click(cx.listener(move |this, _, _, _| {
                                                        this.dispatch(AppCommand::PlayTracks {
                                                            tracks: vec![play_track.clone()],
                                                            start_index: 0,
                                                        });
                                                    }))
                                                    .child(Icon::new(IconName::Play).size_3())
                                                    .child("Play"),
                                            )
                                            .child(
                                                h_flex()
                                                    .id("search-top-radio")
                                                    .role(Role::Button)
                                                    .h(px(34.0))
                                                    .px_4()
                                                    .items_center()
                                                    .rounded_full()
                                                    .border_1()
                                                    .border_color(ytm.border_strong)
                                                    .text_color(ytm.text_primary)
                                                    .text_xs()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .cursor_pointer()
                                                    .hover(move |s| s.bg(ytm.hover))
                                                    .on_click(cx.listener(move |this, _, _, _| {
                                                        this.dispatch(AppCommand::StartRadio(
                                                            radio_track.id.clone(),
                                                        ));
                                                    }))
                                                    .child("Radio"),
                                            ),
                                    ),
                            ),
                    ),
            )
        })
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
                    .gap_3()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::BOLD)
                            .text_color(ytm.text_primary)
                            .child("Songs"),
                    )
                    .child(v_flex().children(rows)),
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
                            .text_xl()
                            .font_weight(FontWeight::BOLD)
                            .text_color(ytm.text_primary)
                            .child("Albums"),
                    )
                    .child(h_flex().flex_wrap().gap_4().children(cards)),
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
                            .text_xl()
                            .font_weight(FontWeight::BOLD)
                            .text_color(ytm.text_primary)
                            .child("Playlists"),
                    )
                    .child(h_flex().flex_wrap().gap_4().children(cards)),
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
                    track_list::render_artist_card(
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
                            .text_xl()
                            .font_weight(FontWeight::BOLD)
                            .text_color(ytm.text_primary)
                            .child("Artists"),
                    )
                    .child(h_flex().flex_wrap().gap_4().children(cards)),
            )
        })
        .when(has_more, |col| {
            col.child(
                h_flex().justify_center().pt_2().child(
                    div()
                        .id("search-load-more")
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
                                catalog.load_search_more(cx);
                            });
                        }))
                        .child("Load more"),
                ),
            )
        })
        .into_any_element()
}
