pub mod explore;
pub mod home;
pub mod library;
pub mod plugins;
pub mod search;
pub mod settings;

use std::ops::Range;

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, uniform_list,
};
use pear_core::{AlbumId, AppCommand, ArtistId, PlaylistId};

use crate::app::AppShell;
use crate::data::LoadState;
use crate::router::Route;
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
    let album_id = id.clone();
    match &shell.active_album {
        LoadState::Idle | LoadState::Loading => render_detail_loading("Loading album...", cx),
        LoadState::Error(err) => render_detail_error(
            "Could not load album",
            err,
            "album-retry",
            move |this, cx| this.load_album(album_id.clone(), cx),
            cx,
        ),
        LoadState::Loaded(album) => {
            let cover = track_list::pick_thumbnail_url(&album.thumbnails, 256)
                .and_then(|url| shell.covers.get_ready(url))
                .map(std::path::PathBuf::as_path);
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
                Some(year) => format!("{artists} | {year} | {} tracks", album.tracks.len()),
                None => format!("{artists} | {} tracks", album.tracks.len()),
            };
            let title = album.title.clone();
            let count = album.tracks.len();
            let reload_id = id.clone();

            v_flex()
                .flex_1()
                .min_h_0()
                .p_6()
                .gap_5()
                .child(
                    h_flex()
                        .items_center()
                        .gap_5()
                        .child(track_list::render_cover_art(cover, 136.0, cx))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_2()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child("ALBUM"),
                                )
                                .child(
                                    div()
                                        .text_2xl()
                                        .font_weight(FontWeight::BOLD)
                                        .truncate()
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(meta),
                                )
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .pt_1()
                                        .child(
                                            Button::new("album-play-all")
                                                .outline()
                                                .small()
                                                .icon(IconName::Play)
                                                .label("Play All")
                                                .on_click(cx.listener(|this, _, _, _| {
                                                    if let LoadState::Loaded(album) =
                                                        &this.active_album
                                                        && !album.tracks.is_empty()
                                                    {
                                                        this.dispatch(AppCommand::PlayTracks {
                                                            tracks: album.tracks.clone(),
                                                            start_index: 0,
                                                        });
                                                    }
                                                })),
                                        )
                                        .child(
                                            Button::new("album-refresh")
                                                .outline()
                                                .small()
                                                .label("Refresh")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.load_album(reload_id.clone(), cx);
                                                })),
                                        ),
                                ),
                        ),
                )
                .child(if count == 0 {
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child("No tracks found in this album.")
                        .into_any_element()
                } else {
                    uniform_list(
                        "album-track-list",
                        count,
                        cx.processor(|this, range: Range<usize>, _window, cx| {
                            let current_id =
                                this.snapshot.current_track.as_ref().map(|t| t.id.clone());
                            let tracks_slice: Vec<_> = match &this.active_album {
                                LoadState::Loaded(album) => range
                                    .clone()
                                    .filter_map(|idx| album.tracks.get(idx).map(|t| (idx, t.clone())))
                                    .collect(),
                                _ => Vec::new(),
                            };
                            let mut items = Vec::with_capacity(tracks_slice.len());
                            for (idx, track) in tracks_slice {
                                let cover_url =
                                    track.best_thumbnail(120).map(|t| t.url.clone());
                                let cover_path = cover_url
                                    .as_deref()
                                    .and_then(|url| this.ensure_cover(url, cx))
                                    .map(std::path::Path::to_path_buf);
                                let is_playing = current_id.as_ref() == Some(&track.id);
                                items.push(track_list::render_track_row(
                                    "album-track-row",
                                    idx,
                                    &track,
                                    cover_path.as_deref(),
                                    is_playing,
                                    move |this, _| {
                                        if let LoadState::Loaded(album) = &this.active_album {
                                            this.dispatch(AppCommand::PlayTracks {
                                                tracks: album.tracks.clone(),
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
                })
                .into_any_element()
        }
    }
}

fn render_playlist_page(
    shell: &AppShell,
    id: &PlaylistId,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let playlist_id = id.clone();
    match &shell.active_playlist {
        LoadState::Idle | LoadState::Loading => render_detail_loading("Loading playlist...", cx),
        LoadState::Error(err) => render_detail_error(
            "Could not load playlist",
            err,
            "playlist-retry",
            move |this, cx| this.load_playlist(playlist_id.clone(), cx),
            cx,
        ),
        LoadState::Loaded(playlist) => {
            let cover = track_list::pick_thumbnail_url(&playlist.thumbnails, 256)
                .and_then(|url| shell.covers.get_ready(url))
                .map(std::path::PathBuf::as_path);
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
            let meta = format!("{author} | {} tracks", playlist.tracks.len());
            let title = playlist.title.clone();
            let count = playlist.tracks.len();
            let reload_id = id.clone();

            v_flex()
                .flex_1()
                .min_h_0()
                .p_6()
                .gap_5()
                .child(
                    h_flex()
                        .items_center()
                        .gap_5()
                        .child(track_list::render_cover_art(cover, 136.0, cx))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_2()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child("PLAYLIST"),
                                )
                                .child(
                                    div()
                                        .text_2xl()
                                        .font_weight(FontWeight::BOLD)
                                        .truncate()
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(meta),
                                )
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .pt_1()
                                        .child(
                                            Button::new("playlist-play-all")
                                                .outline()
                                                .small()
                                                .icon(IconName::Play)
                                                .label("Play All")
                                                .on_click(cx.listener(|this, _, _, _| {
                                                    if let LoadState::Loaded(pl) =
                                                        &this.active_playlist
                                                        && !pl.tracks.is_empty()
                                                    {
                                                        this.dispatch(AppCommand::PlayTracks {
                                                            tracks: pl.tracks.clone(),
                                                            start_index: 0,
                                                        });
                                                    }
                                                })),
                                        )
                                        .child(
                                            Button::new("playlist-refresh")
                                                .outline()
                                                .small()
                                                .label("Refresh")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.load_playlist(reload_id.clone(), cx);
                                                })),
                                        ),
                                ),
                        ),
                )
                .child(if count == 0 {
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child("No tracks found in this playlist.")
                        .into_any_element()
                } else {
                    uniform_list(
                        "playlist-track-list",
                        count,
                        cx.processor(|this, range: Range<usize>, _window, cx| {
                            let current_id =
                                this.snapshot.current_track.as_ref().map(|t| t.id.clone());
                            let tracks_slice: Vec<_> = match &this.active_playlist {
                                LoadState::Loaded(pl) => range
                                    .clone()
                                    .filter_map(|idx| pl.tracks.get(idx).map(|t| (idx, t.clone())))
                                    .collect(),
                                _ => Vec::new(),
                            };
                            let mut items = Vec::with_capacity(tracks_slice.len());
                            for (idx, track) in tracks_slice {
                                let cover_url =
                                    track.best_thumbnail(120).map(|t| t.url.clone());
                                let cover_path = cover_url
                                    .as_deref()
                                    .and_then(|url| this.ensure_cover(url, cx))
                                    .map(std::path::Path::to_path_buf);
                                let is_playing = current_id.as_ref() == Some(&track.id);
                                items.push(track_list::render_track_row(
                                    "playlist-track-row",
                                    idx,
                                    &track,
                                    cover_path.as_deref(),
                                    is_playing,
                                    move |this, _| {
                                        if let LoadState::Loaded(pl) = &this.active_playlist {
                                            this.dispatch(AppCommand::PlayTracks {
                                                tracks: pl.tracks.clone(),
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
                })
                .into_any_element()
        }
    }
}

fn render_artist_page(shell: &AppShell, id: &ArtistId, cx: &mut Context<AppShell>) -> AnyElement {
    let artist_id = id.clone();
    match &shell.active_artist {
        LoadState::Idle | LoadState::Loading => render_detail_loading("Loading artist...", cx),
        LoadState::Error(err) => render_detail_error(
            "Could not load artist",
            err,
            "artist-retry",
            move |this, cx| this.load_artist(artist_id.clone(), cx),
            cx,
        ),
        LoadState::Loaded(artist) => {
            let cover = track_list::pick_thumbnail_url(&artist.thumbnails, 256)
                .and_then(|url| shell.covers.get_ready(url))
                .map(std::path::PathBuf::as_path);
            let name = artist.name.clone();
            let subscribers = artist
                .subscribers
                .clone()
                .unwrap_or_else(|| "Artist".to_owned());
            let current_id = shell
                .snapshot
                .current_track
                .as_ref()
                .map(|t| t.id.clone());
            let reload_id = id.clone();

            v_flex()
                .id("page-artist-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_6()
                .gap_6()
                .child(
                    h_flex()
                        .items_center()
                        .gap_5()
                        .child(track_list::render_cover_art(cover, 136.0, cx))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_2()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child("ARTIST"),
                                )
                                .child(
                                    div()
                                        .text_2xl()
                                        .font_weight(FontWeight::BOLD)
                                        .truncate()
                                        .child(name),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(subscribers),
                                )
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .pt_1()
                                        .when(!artist.top_tracks.is_empty(), |row| {
                                            row.child(
                                                Button::new("artist-play-top")
                                                    .outline()
                                                    .small()
                                                    .icon(IconName::Play)
                                                    .label("Play Top Songs")
                                                    .on_click(cx.listener(|this, _, _, _| {
                                                        if let LoadState::Loaded(artist) =
                                                            &this.active_artist
                                                            && !artist.top_tracks.is_empty()
                                                        {
                                                            this.dispatch(AppCommand::PlayTracks {
                                                                tracks: artist.top_tracks.clone(),
                                                                start_index: 0,
                                                            });
                                                        }
                                                    })),
                                            )
                                        })
                                        .child(
                                            Button::new("artist-refresh")
                                                .outline()
                                                .small()
                                                .label("Refresh")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.load_artist(reload_id.clone(), cx);
                                                })),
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
                                .and_then(|t| shell.covers.get_ready(&t.url))
                                .map(std::path::PathBuf::as_path);
                            track_list::render_track_row(
                                "artist-top-track",
                                idx,
                                track,
                                cover,
                                is_playing,
                                move |this, _| {
                                    if let LoadState::Loaded(artist) = &this.active_artist {
                                        this.dispatch(AppCommand::PlayTracks {
                                            tracks: artist.top_tracks.clone(),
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
                                    .child("Top Songs"),
                            )
                            .child(v_flex().gap_1().children(rows)),
                    )
                })
                .when(!artist.albums.is_empty(), |col| {
                    let cards: Vec<_> = artist
                        .albums
                        .iter()
                        .enumerate()
                        .map(|(idx, album)| {
                            let cover = track_list::pick_thumbnail_url(&album.thumbnails, 256)
                                .and_then(|url| shell.covers.get_ready(url))
                                .map(std::path::PathBuf::as_path);
                            let subtitle = album
                                .year
                                .map(|y| y.to_string())
                                .unwrap_or_else(|| "Album".to_owned());
                            track_list::render_nav_card(
                                "artist-album",
                                idx,
                                album.title.clone(),
                                subtitle,
                                cover,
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
                .when(!artist.singles.is_empty(), |col| {
                    let cards: Vec<_> = artist
                        .singles
                        .iter()
                        .enumerate()
                        .map(|(idx, single)| {
                            let cover = track_list::pick_thumbnail_url(&single.thumbnails, 256)
                                .and_then(|url| shell.covers.get_ready(url))
                                .map(std::path::PathBuf::as_path);
                            let subtitle = single
                                .year
                                .map(|y| y.to_string())
                                .unwrap_or_else(|| "Single".to_owned());
                            track_list::render_nav_card(
                                "artist-single",
                                idx,
                                single.title.clone(),
                                subtitle,
                                cover,
                                Route::Album(single.id.clone()),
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
                                    .child("Singles & EPs"),
                            )
                            .child(h_flex().flex_wrap().gap_3().children(cards)),
                    )
                })
                .when(!artist.related_artists.is_empty(), |col| {
                    let cards: Vec<_> = artist
                        .related_artists
                        .iter()
                        .enumerate()
                        .map(|(idx, rel)| {
                            let cover = track_list::pick_thumbnail_url(&rel.thumbnails, 256)
                                .and_then(|url| shell.covers.get_ready(url))
                                .map(std::path::PathBuf::as_path);
                            let subtitle = rel
                                .subscribers
                                .clone()
                                .unwrap_or_else(|| "Artist".to_owned());
                            track_list::render_nav_card(
                                "artist-related",
                                idx,
                                rel.name.clone(),
                                subtitle,
                                cover,
                                Route::Artist(rel.id.clone()),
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
                                    .child("Fans Might Also Like"),
                            )
                            .child(h_flex().flex_wrap().gap_3().children(cards)),
                    )
                })
                .into_any_element()
        }
    }
}

fn render_detail_loading(message: &'static str, cx: &Context<AppShell>) -> AnyElement {
    v_flex()
        .flex_1()
        .p_6()
        .child(
            v_flex()
                .p_6()
                .rounded_lg()
                .bg(cx.theme().sidebar)
                .border_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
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
    v_flex()
        .flex_1()
        .p_6()
        .child(
            v_flex()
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
                        .child(title),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(err.to_owned()),
                )
                .child(
                    h_flex().child(
                        Button::new(retry_id)
                            .outline()
                            .small()
                            .label("Retry")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                on_retry(this, cx);
                            })),
                    ),
                ),
        )
        .into_any_element()
}
