pub mod explore;
pub mod home;
pub mod library;
pub mod plugins;
pub mod search;
pub mod settings;

use std::ops::Range;

use gpui_kit::component::{ActiveTheme as _, Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, hsla, px, uniform_list,
};
use pear_core::{AlbumId, AppCommand, ArtistId, PlaylistId};

use crate::app::AppShell;
use crate::data::LoadState;
use crate::router::Route;
use crate::theme::{YTM_CONTENT_MAX_WIDTH_PX, ytm_palette};
use crate::ui::track_list;

/// Renders the active page based on the current `NavigationHistory` route.
pub fn render_active_page(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    match shell.history.current() {
        Route::Home => home::render_home(shell, cx).into_any_element(),
        Route::Explore => explore::render_explore(shell, cx).into_any_element(),
        Route::Library => library::render_library(shell, cx).into_any_element(),
        Route::Search => search::render_search(shell, cx).into_any_element(),
        Route::Settings => settings::render_settings(shell, cx).into_any_element(),
        Route::Plugins => plugins::render_plugins(shell, cx).into_any_element(),
        Route::Album(id) => render_album_page(shell, id, cx),
        Route::Playlist(id) => render_playlist_page(shell, id, cx),
        Route::Artist(id) => render_artist_page(shell, id, cx),
    }
}

fn render_album_page(shell: &AppShell, id: &AlbumId, cx: &mut Context<AppShell>) -> AnyElement {
    let ytm = ytm_palette(cx.theme());
    let album_id = id.clone();
    let active_album = shell.catalog_store.read(cx).active_album.clone();
    match &active_album {
        LoadState::Idle | LoadState::Loading => render_detail_loading("Loading album...", cx),
        LoadState::Error(err) => render_detail_error(
            "Could not load album",
            err,
            "album-retry",
            move |this, cx| this.load_album(album_id.clone(), cx),
            cx,
        ),
        LoadState::Loaded(album) => {
            let cover = track_list::pick_thumbnail_url(&album.thumbnails, 512)
                .and_then(|url| shell.player_store.read(cx).cover_path(url))
                .map(std::path::Path::to_path_buf);
            let artists = if album.artists.is_empty() {
                "Unknown artist".to_owned()
            } else {
                album
                    .artists
                    .iter()
                    .map(|a| a.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let meta = match album.year {
                Some(year) => format!("Album - {year} - {} songs", album.tracks.len()),
                None => format!("Album - {} songs", album.tracks.len()),
            };
            let title = album.title.clone();
            let count = album.tracks.len();
            let reload_id = id.clone();

            v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .items_center()
                .px_8()
                .py_6()
                .child(
                    h_flex()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .max_w(px(YTM_CONTENT_MAX_WIDTH_PX))
                        .items_stretch()
                        .gap(px(40.0))
                        // Left centered hero column (340px).
                        .child(
                            v_flex()
                                .w(px(340.0))
                                .flex_shrink_0()
                                .items_center()
                                .gap_4()
                                .pt_4()
                                .child(track_list::render_card_cover_art(
                                    cover.as_deref(),
                                    240.0,
                                    false,
                                    cx,
                                ))
                                .child(
                                    div()
                                        .w_full()
                                        .text_center()
                                        .text_2xl()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(ytm.text_primary)
                                        .child(title),
                                )
                                .child(
                                    v_flex()
                                        .w_full()
                                        .items_center()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(ytm.text_primary)
                                                .text_center()
                                                .child(artists),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(ytm.text_secondary)
                                                .text_center()
                                                .child(meta),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .items_center()
                                        .justify_center()
                                        .gap_4()
                                        .pt_2()
                                        .child(
                                            h_flex()
                                                .id("album-refresh")
                                                .size(px(40.0))
                                                .items_center()
                                                .justify_center()
                                                .rounded_full()
                                                .bg(ytm.chip_bg)
                                                .text_color(ytm.text_primary)
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(ytm.chip_hover))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.load_album(reload_id.clone(), cx);
                                                }))
                                                .child(Icon::new(IconName::RotateCw).size_4()),
                                        )
                                        .child(
                                            h_flex()
                                                .id("album-play-all")
                                                .size(px(52.0))
                                                .items_center()
                                                .justify_center()
                                                .rounded_full()
                                                .bg(ytm.pill_bg)
                                                .text_color(ytm.pill_fg)
                                                .cursor_pointer()
                                                .hover(move |s| {
                                                    s.bg(ytm.pill_bg.opacity(0.88))
                                                })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    let tracks = match &this
                                                        .catalog_store
                                                        .read(cx)
                                                        .active_album
                                                    {
                                                        LoadState::Loaded(album)
                                                            if !album.tracks.is_empty() =>
                                                        {
                                                            Some(album.tracks.clone())
                                                        }
                                                        _ => None,
                                                    };
                                                    if let Some(tracks) = tracks {
                                                        this.dispatch(AppCommand::PlayTracks {
                                                            tracks,
                                                            start_index: 0,
                                                        });
                                                    }
                                                }))
                                                .child(Icon::new(IconName::Play).size_6()),
                                        ),
                                ),
                        )
                        // Right virtualized track list column.
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .min_h_0()
                                .h_full()
                                .child(if count == 0 {
                                    div()
                                        .text_sm()
                                        .text_color(ytm.text_secondary)
                                        .child("No tracks found in this album.")
                                        .into_any_element()
                                } else {
                                    uniform_list(
                                        "album-track-list",
                                        count,
                                        cx.processor(|this, range: Range<usize>, _window, cx| {
                                            let (current_id, tracks_slice): (Option<_>, Vec<_>) = {
                                                let player = this.player_store.read(cx);
                                                let catalog = this.catalog_store.read(cx);
                                                let current_id = player
                                                    .snapshot
                                                    .current_track
                                                    .as_ref()
                                                    .map(|t| t.id.clone());
                                                let rows = match &catalog.active_album {
                                                    LoadState::Loaded(album) => range
                                                        .filter_map(|idx| {
                                                            let track =
                                                                album.tracks.get(idx)?.clone();
                                                            let cover_path = track
                                                                .best_thumbnail(120)
                                                                .and_then(|t| {
                                                                    player.cover_path(&t.url)
                                                                })
                                                                .map(std::path::Path::to_path_buf);
                                                            Some((idx, track, cover_path))
                                                        })
                                                        .collect(),
                                                    _ => Vec::new(),
                                                };
                                                (current_id, rows)
                                            };
                                            let mut items = Vec::with_capacity(tracks_slice.len());
                                            for (idx, track, cover_path) in tracks_slice {
                                                let is_playing =
                                                    current_id.as_ref() == Some(&track.id);
                                                items.push(track_list::render_track_row(
                                                    "album-track-row",
                                                    idx,
                                                    &track,
                                                    cover_path.as_deref(),
                                                    is_playing,
                                                    move |this, cx| {
                                                        let tracks = match &this
                                                            .catalog_store
                                                            .read(cx)
                                                            .active_album
                                                        {
                                                            LoadState::Loaded(album) => {
                                                                Some(album.tracks.clone())
                                                            }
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
                                                ));
                                            }
                                            items
                                        }),
                                    )
                                    .flex_1()
                                    .min_h_0()
                                    .w_full()
                                    .into_any_element()
                                }),
                        ),
                )
                .into_any_element()
        }
    }
}

fn render_playlist_page(
    shell: &AppShell,
    id: &PlaylistId,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let ytm = ytm_palette(cx.theme());
    let playlist_id = id.clone();
    let active_playlist = shell.catalog_store.read(cx).active_playlist.clone();
    match &active_playlist {
        LoadState::Idle | LoadState::Loading => render_detail_loading("Loading playlist...", cx),
        LoadState::Error(err) => render_detail_error(
            "Could not load playlist",
            err,
            "playlist-retry",
            move |this, cx| this.load_playlist(playlist_id.clone(), cx),
            cx,
        ),
        LoadState::Loaded(playlist) => {
            let is_liked = id.as_str() == "LM"
                || id.as_str() == "VLLM"
                || playlist.title.trim().eq_ignore_ascii_case("Liked Music");
            let cover = track_list::pick_thumbnail_url(&playlist.thumbnails, 512)
                .and_then(|url| shell.player_store.read(cx).cover_path(url))
                .map(std::path::Path::to_path_buf);
            let author = playlist
                .author
                .as_ref()
                .map(|a| a.name.clone())
                .unwrap_or_else(|| {
                    if playlist.is_local {
                        "Local Playlist".to_owned()
                    } else {
                        "YouTube Music".to_owned()
                    }
                });
            let meta = format!("Playlist - {} songs", playlist.tracks.len());
            let title = playlist.title.clone();
            let count = playlist.tracks.len();
            let has_more = playlist.continuation.is_some();
            let reload_id = id.clone();

            let hero_cover = if is_liked && cover.is_none() {
                track_list::render_liked_music_cover_art(240.0)
            } else {
                track_list::render_card_cover_art(cover.as_deref(), 240.0, false, cx)
            };

            let is_dark = cx.theme().mode.is_dark();
            v_flex()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .items_center()
                .px_8()
                .py_6()
                .when(is_liked && is_dark, |page| {
                    const BANDS: [f32; 8] = [0.18, 0.15, 0.12, 0.09, 0.065, 0.042, 0.022, 0.008];
                    page.child(
                        v_flex()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .children(BANDS.into_iter().map(|alpha| {
                                div()
                                    .w_full()
                                    .h(px(30.0))
                                    .bg(hsla(0.76, 0.56, 0.30, alpha))
                            })),
                    )
                })
                .child(
                    h_flex()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .max_w(px(YTM_CONTENT_MAX_WIDTH_PX))
                        .items_stretch()
                        .gap(px(40.0))
                        // Left centered hero column (340px).
                        .child(
                            v_flex()
                                .w(px(340.0))
                                .flex_shrink_0()
                                .items_center()
                                .gap_4()
                                .pt_4()
                                .child(hero_cover)
                                .child(
                                    div()
                                        .w_full()
                                        .text_center()
                                        .text_2xl()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(ytm.text_primary)
                                        .child(title),
                                )
                                .child(
                                    v_flex()
                                        .w_full()
                                        .items_center()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(ytm.text_primary)
                                                .text_center()
                                                .child(author),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(ytm.text_secondary)
                                                .text_center()
                                                .child(meta),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .items_center()
                                        .justify_center()
                                        .gap_4()
                                        .pt_2()
                                        .child(
                                            h_flex()
                                                .id("playlist-refresh")
                                                .size(px(40.0))
                                                .items_center()
                                                .justify_center()
                                                .rounded_full()
                                                .bg(ytm.chip_bg)
                                                .text_color(ytm.text_primary)
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(ytm.chip_hover))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.load_playlist(reload_id.clone(), cx);
                                                }))
                                                .child(Icon::new(IconName::RotateCw).size_4()),
                                        )
                                        .child(
                                            h_flex()
                                                .id("playlist-play-all")
                                                .size(px(52.0))
                                                .items_center()
                                                .justify_center()
                                                .rounded_full()
                                                .bg(ytm.pill_bg)
                                                .text_color(ytm.pill_fg)
                                                .cursor_pointer()
                                                .hover(move |s| {
                                                    s.bg(ytm.pill_bg.opacity(0.88))
                                                })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    let tracks = match &this
                                                        .catalog_store
                                                        .read(cx)
                                                        .active_playlist
                                                    {
                                                        LoadState::Loaded(pl)
                                                            if !pl.tracks.is_empty() =>
                                                        {
                                                            Some(pl.tracks.clone())
                                                        }
                                                        _ => None,
                                                    };
                                                    if let Some(tracks) = tracks {
                                                        this.dispatch(AppCommand::PlayTracks {
                                                            tracks,
                                                            start_index: 0,
                                                        });
                                                    }
                                                }))
                                                .child(Icon::new(IconName::Play).size_6()),
                                        )
                                        .when(has_more, |row| {
                                            row.child(
                                                h_flex()
                                                    .id("playlist-load-more")
                                                    .h(px(40.0))
                                                    .px_4()
                                                    .items_center()
                                                    .justify_center()
                                                    .rounded_full()
                                                    .bg(ytm.chip_bg)
                                                    .text_color(ytm.text_primary)
                                                    .text_xs()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .cursor_pointer()
                                                    .hover(move |s| s.bg(ytm.chip_hover))
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.catalog_store.update(
                                                            cx,
                                                            |catalog, cx| {
                                                                catalog.load_playlist_more(cx);
                                                            },
                                                        );
                                                    }))
                                                    .child("More"),
                                            )
                                        }),
                                ),
                        )
                        // Right virtualized track list column.
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .min_h_0()
                                .h_full()
                                .child(if count == 0 {
                                    div()
                                        .text_sm()
                                        .text_color(ytm.text_secondary)
                                        .child("No tracks found in this playlist.")
                                        .into_any_element()
                                } else {
                                    uniform_list(
                                        "playlist-track-list",
                                        count,
                                        cx.processor(|this, range: Range<usize>, _window, cx| {
                                            let (current_id, tracks_slice): (Option<_>, Vec<_>) = {
                                                let player = this.player_store.read(cx);
                                                let catalog = this.catalog_store.read(cx);
                                                let current_id = player
                                                    .snapshot
                                                    .current_track
                                                    .as_ref()
                                                    .map(|t| t.id.clone());
                                                let rows = match &catalog.active_playlist {
                                                    LoadState::Loaded(pl) => range
                                                        .filter_map(|idx| {
                                                            let track =
                                                                pl.tracks.get(idx)?.clone();
                                                            let cover_path = track
                                                                .best_thumbnail(120)
                                                                .and_then(|t| {
                                                                    player.cover_path(&t.url)
                                                                })
                                                                .map(std::path::Path::to_path_buf);
                                                            Some((idx, track, cover_path))
                                                        })
                                                        .collect(),
                                                    _ => Vec::new(),
                                                };
                                                (current_id, rows)
                                            };
                                            let mut items = Vec::with_capacity(tracks_slice.len());
                                            for (idx, track, cover_path) in tracks_slice {
                                                let is_playing =
                                                    current_id.as_ref() == Some(&track.id);
                                                items.push(track_list::render_track_row(
                                                    "playlist-track-row",
                                                    idx,
                                                    &track,
                                                    cover_path.as_deref(),
                                                    is_playing,
                                                    move |this, cx| {
                                                        let tracks = match &this
                                                            .catalog_store
                                                            .read(cx)
                                                            .active_playlist
                                                        {
                                                            LoadState::Loaded(pl) => {
                                                                Some(pl.tracks.clone())
                                                            }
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
                                                ));
                                            }
                                            items
                                        }),
                                    )
                                    .flex_1()
                                    .min_h_0()
                                    .w_full()
                                    .into_any_element()
                                }),
                        ),
                )
                .into_any_element()
        }
    }
}

fn render_artist_page(shell: &AppShell, id: &ArtistId, cx: &mut Context<AppShell>) -> AnyElement {
    let ytm = ytm_palette(cx.theme());
    let artist_id = id.clone();
    let active_artist = shell.catalog_store.read(cx).active_artist.clone();
    match &active_artist {
        LoadState::Idle | LoadState::Loading => render_detail_loading("Loading artist...", cx),
        LoadState::Error(err) => render_detail_error(
            "Could not load artist",
            err,
            "artist-retry",
            move |this, cx| this.load_artist(artist_id.clone(), cx),
            cx,
        ),
        LoadState::Loaded(artist) => {
            let cover = track_list::pick_thumbnail_url(&artist.thumbnails, 512)
                .and_then(|url| shell.player_store.read(cx).cover_path(url))
                .map(std::path::Path::to_path_buf);
            let name = artist.name.clone();
            let subscribers = artist
                .subscribers
                .clone()
                .unwrap_or_else(|| "Artist".to_owned());
            let is_subscribed = shell
                .library_store
                .read(cx)
                .subscriptions
                .iter()
                .any(|sub| sub.id == artist.id);
            let sub_channel_id = artist.id.clone();
            let current_id = shell
                .player_store
                .read(cx)
                .snapshot
                .current_track
                .as_ref()
                .map(|t| t.id.clone());
            let reload_id = id.clone();
            let pure_white = hsla(0.0, 0.0, 1.0, 1.0);

            v_flex()
                .id("page-artist-scroll")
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
                        // YouTube Music Artist Hero Header.
                        .child(
                            h_flex()
                                .items_center()
                                .gap_6()
                                .child(track_list::render_circle_cover_art(
                                    cover.as_deref(),
                                    160.0,
                                    cx,
                                ))
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap_2()
                                        .child(
                                            div()
                                                .text_3xl()
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(ytm.text_primary)
                                                .truncate()
                                                .child(name),
                                        )
                                        .child(
                                            div()
                                                .text_sm()
                                                .text_color(ytm.text_secondary)
                                                .child(subscribers),
                                        )
                                        .child(
                                            h_flex()
                                                .items_center()
                                                .gap_3()
                                                .pt_2()
                                                .when(!artist.top_tracks.is_empty(), |row| {
                                                    row.child(
                                                        h_flex()
                                                            .id("artist-play-top")
                                                            .h(px(36.0))
                                                            .px_5()
                                                            .gap_2()
                                                            .items_center()
                                                            .rounded_full()
                                                            .bg(ytm.pill_bg)
                                                            .text_color(ytm.pill_fg)
                                                            .text_sm()
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .cursor_pointer()
                                                            .hover(move |s| {
                                                                s.bg(ytm.pill_bg.opacity(0.88))
                                                            })
                                                            .on_click(cx.listener(
                                                                |this, _, _, cx| {
                                                                    let tracks = match &this
                                                                        .catalog_store
                                                                        .read(cx)
                                                                        .active_artist
                                                                    {
                                                                        LoadState::Loaded(
                                                                            artist,
                                                                        ) if !artist
                                                                            .top_tracks
                                                                            .is_empty() =>
                                                                        {
                                                                            Some(
                                                                                artist
                                                                                    .top_tracks
                                                                                    .clone(),
                                                                            )
                                                                        }
                                                                        _ => None,
                                                                    };
                                                                    if let Some(tracks) = tracks {
                                                                        this.dispatch(
                                                                            AppCommand::PlayTracks {
                                                                                tracks,
                                                                                start_index: 0,
                                                                            },
                                                                        );
                                                                    }
                                                                },
                                                            ))
                                                            .child(Icon::new(IconName::Play).size_4())
                                                            .child("Play"),
                                                    )
                                                })
                                                .child(
                                                    h_flex()
                                                        .id("artist-subscribe")
                                                        .h(px(36.0))
                                                        .px_5()
                                                        .items_center()
                                                        .rounded_full()
                                                        .border_1()
                                                        .border_color(if is_subscribed {
                                                            ytm.border_strong
                                                        } else {
                                                            ytm.brand_red
                                                        })
                                                        .bg(if is_subscribed {
                                                            ytm.hover
                                                        } else {
                                                            ytm.brand_red
                                                        })
                                                        .text_color(if is_subscribed {
                                                            ytm.text_primary
                                                        } else {
                                                            pure_white
                                                        })
                                                        .text_sm()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .cursor_pointer()
                                                        .hover(move |s| {
                                                            if is_subscribed {
                                                                s.bg(ytm.hover_strong)
                                                            } else {
                                                                s.bg(ytm.brand_red.opacity(0.88))
                                                            }
                                                        })
                                                        .on_click(cx.listener(
                                                            move |this, _, _, _| {
                                                                this.dispatch(
                                                                    AppCommand::SetArtistSubscribed {
                                                                        channel_id: sub_channel_id
                                                                            .clone(),
                                                                        subscribed: !is_subscribed,
                                                                    },
                                                                );
                                                            },
                                                        ))
                                                        .child(if is_subscribed {
                                                            "Subscribed"
                                                        } else {
                                                            "Subscribe"
                                                        }),
                                                )
                                                .child(
                                                    h_flex()
                                                        .id("artist-refresh")
                                                        .h(px(36.0))
                                                        .px_4()
                                                        .gap_2()
                                                        .items_center()
                                                        .rounded_full()
                                                        .border_1()
                                                        .border_color(ytm.border_strong)
                                                        .text_color(ytm.text_primary)
                                                        .text_xs()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .cursor_pointer()
                                                        .hover(move |s| s.bg(ytm.hover))
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.load_artist(
                                                                    reload_id.clone(),
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                        .child(
                                                            Icon::new(IconName::RotateCw).size_3(),
                                                        )
                                                        .child("Refresh"),
                                                ),
                                        ),
                                ),
                        )
                        .when(!artist.top_tracks.is_empty(), |col| {
                            let rows: Vec<_> = artist
                                .top_tracks
                                .iter()
                                .enumerate()
                                .map(|(idx, track)| {
                                    let is_playing = current_id.as_ref() == Some(&track.id);
                                    let cover = track
                                        .best_thumbnail(120)
                                        .and_then(|t| shell.player_store.read(cx).cover_path(&t.url))
                                        .map(std::path::Path::to_path_buf);
                                    track_list::render_track_row(
                                        "artist-top-track",
                                        idx,
                                        track,
                                        cover.as_deref(),
                                        is_playing,
                                        move |this, cx| {
                                            let tracks =
                                                match &this.catalog_store.read(cx).active_artist {
                                                    LoadState::Loaded(artist) => {
                                                        Some(artist.top_tracks.clone())
                                                    }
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
                                            .text_2xl()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(ytm.text_primary)
                                            .child("Songs"),
                                    )
                                    .child(v_flex().children(rows)),
                            )
                        })
                        .when(!artist.albums.is_empty(), |col| {
                            let cards: Vec<_> = artist
                                .albums
                                .iter()
                                .enumerate()
                                .map(|(idx, album)| {
                                    let cover = track_list::pick_thumbnail_url(&album.thumbnails, 256)
                                        .and_then(|url| shell.player_store.read(cx).cover_path(url))
                                        .map(std::path::Path::to_path_buf);
                                    let subtitle = album
                                        .year
                                        .map(|y| y.to_string())
                                        .unwrap_or_else(|| "Album".to_owned());
                                    track_list::render_nav_card(
                                        "artist-album",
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
                                    .gap_4()
                                    .child(
                                        div()
                                            .text_2xl()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(ytm.text_primary)
                                            .child("Albums"),
                                    )
                                    .child(
                                        h_flex()
                                            .id("artist-albums-carousel")
                                            .w_full()
                                            .overflow_x_scroll()
                                            .gap_5()
                                            .pb_2()
                                            .children(cards),
                                    ),
                            )
                        })
                        .when(!artist.singles.is_empty(), |col| {
                            let cards: Vec<_> = artist
                                .singles
                                .iter()
                                .enumerate()
                                .map(|(idx, single)| {
                                    let cover = track_list::pick_thumbnail_url(&single.thumbnails, 256)
                                        .and_then(|url| shell.player_store.read(cx).cover_path(url))
                                        .map(std::path::Path::to_path_buf);
                                    let subtitle = single
                                        .year
                                        .map(|y| y.to_string())
                                        .unwrap_or_else(|| "Single".to_owned());
                                    track_list::render_nav_card(
                                        "artist-single",
                                        idx,
                                        single.title.clone(),
                                        subtitle,
                                        cover.as_deref(),
                                        Route::Album(single.id.clone()),
                                        cx,
                                    )
                                })
                                .collect();

                            col.child(
                                v_flex()
                                    .gap_4()
                                    .child(
                                        div()
                                            .text_2xl()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(ytm.text_primary)
                                            .child("Singles"),
                                    )
                                    .child(
                                        h_flex()
                                            .id("artist-singles-carousel")
                                            .w_full()
                                            .overflow_x_scroll()
                                            .gap_5()
                                            .pb_2()
                                            .children(cards),
                                    ),
                            )
                        })
                        .when(!artist.videos.is_empty(), |col| {
                            let rows: Vec<_> = artist
                                .videos
                                .iter()
                                .enumerate()
                                .map(|(idx, track)| {
                                    let is_playing = current_id.as_ref() == Some(&track.id);
                                    let cover = track
                                        .best_thumbnail(120)
                                        .and_then(|t| shell.player_store.read(cx).cover_path(&t.url))
                                        .map(std::path::Path::to_path_buf);
                                    track_list::render_track_row(
                                        "artist-video-row",
                                        idx,
                                        track,
                                        cover.as_deref(),
                                        is_playing,
                                        move |this, cx| {
                                            let tracks =
                                                match &this.catalog_store.read(cx).active_artist {
                                                    LoadState::Loaded(artist) => {
                                                        Some(artist.videos.clone())
                                                    }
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
                                            .text_2xl()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(ytm.text_primary)
                                            .child("Videos"),
                                    )
                                    .child(v_flex().children(rows)),
                            )
                        })
                        .when(!artist.related_artists.is_empty(), |col| {
                            let cards: Vec<_> = artist
                                .related_artists
                                .iter()
                                .enumerate()
                                .map(|(idx, rel)| {
                                    let cover = track_list::pick_thumbnail_url(&rel.thumbnails, 256)
                                        .and_then(|url| shell.player_store.read(cx).cover_path(url))
                                        .map(std::path::Path::to_path_buf);
                                    let subtitle = rel
                                        .subscribers
                                        .clone()
                                        .unwrap_or_else(|| "Artist".to_owned());
                                    track_list::render_artist_card(
                                        "artist-related",
                                        idx,
                                        rel.name.clone(),
                                        subtitle,
                                        cover.as_deref(),
                                        Route::Artist(rel.id.clone()),
                                        cx,
                                    )
                                })
                                .collect();

                            col.child(
                                v_flex()
                                    .gap_4()
                                    .child(
                                        div()
                                            .text_2xl()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(ytm.text_primary)
                                            .child("Fans might also like"),
                                    )
                                    .child(
                                        h_flex()
                                            .id("artist-related-carousel")
                                            .w_full()
                                            .overflow_x_scroll()
                                            .gap_5()
                                            .pb_2()
                                            .children(cards),
                                    ),
                            )
                        }),
                )
                .into_any_element()
        }
    }
}

fn render_detail_loading(message: &'static str, cx: &Context<AppShell>) -> AnyElement {
    let ytm = ytm_palette(cx.theme());
    v_flex()
        .flex_1()
        .w_full()
        .items_center()
        .px_8()
        .py_6()
        .child(
            v_flex()
                .w_full()
                .max_w(px(YTM_CONTENT_MAX_WIDTH_PX))
                .p_6()
                .rounded_lg()
                .bg(ytm.surface)
                .border_1()
                .border_color(ytm.divider)
                .child(
                    div()
                        .text_sm()
                        .text_color(ytm.text_secondary)
                        .child(message),
                ),
        )
        .into_any_element()
}

fn render_detail_error(
    title: &'static str,
    err: &str,
    retry_id: &'static str,
    on_retry: impl Fn(&mut AppShell, &mut Context<AppShell>) + 'static,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let ytm = ytm_palette(cx.theme());
    v_flex()
        .flex_1()
        .w_full()
        .items_center()
        .px_8()
        .py_6()
        .child(
            v_flex()
                .w_full()
                .max_w(px(YTM_CONTENT_MAX_WIDTH_PX))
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
                        .child(title),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(ytm.text_secondary)
                        .child(err.to_owned()),
                )
                .child(
                    h_flex().child(
                        h_flex()
                            .id(retry_id)
                            .h(px(34.0))
                            .px_4()
                            .items_center()
                            .rounded_full()
                            .border_1()
                            .border_color(ytm.border_strong)
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(ytm.text_primary)
                            .cursor_pointer()
                            .hover(move |s| s.bg(ytm.hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                on_retry(this, cx);
                            }))
                            .child("Retry"),
                    ),
                ),
        )
        .into_any_element()
}

/// Full-window YouTube Music Watch / Now Playing view shown over the main content area
/// when clicking the bottom player bar, pairing large centered cover art with the right panel.
pub fn render_watch_page(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let ytm = ytm_palette(cx.theme());
    let (title, subtitle, cover_path) = {
        let player = shell.player_store.read(cx);
        let track = player.snapshot.current_track.as_ref();
        let title = track.map_or_else(|| "Nothing Playing".to_owned(), |t| t.title.clone());
        let subtitle = track.map_or_else(
            || "Select a song to start listening".to_owned(),
            |t| {
                let artists = t.artists_display();
                match t.album.as_ref().filter(|a| !a.title.is_empty()) {
                    Some(album) => format!("{artists} - {}", album.title),
                    None => artists,
                }
            },
        );
        let cover = track
            .and_then(|t| t.best_thumbnail(512))
            .and_then(|thumb| player.cover_path(&thumb.url))
            .map(std::path::Path::to_path_buf);
        (title, subtitle, cover)
    };

    h_flex()
        .id("watch-page")
        .flex_1()
        .h_full()
        .min_w_0()
        .min_h_0()
        .items_stretch()
        .bg(ytm.canvas)
        .child(
            v_flex()
                .flex_1()
                .h_full()
                .min_w_0()
                .items_center()
                .justify_center()
                .p_8()
                .gap_5()
                .child(track_list::render_card_cover_art(
                    cover_path.as_deref(),
                    420.0,
                    false,
                    cx,
                ))
                .child(
                    v_flex()
                        .w_full()
                        .max_w(px(460.0))
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .w_full()
                                .text_center()
                                .text_xl()
                                .font_weight(FontWeight::BOLD)
                                .text_color(ytm.text_primary)
                                .truncate()
                                .child(title),
                        )
                        .child(
                            div()
                                .w_full()
                                .text_center()
                                .text_sm()
                                .text_color(ytm.text_secondary)
                                .truncate()
                                .child(subtitle),
                        ),
                ),
        )
        .child(shell.right_panel_view.clone())
        .into_any_element()
}
