use std::ops::Range;

use gpui_kit::component::{ActiveTheme as _, Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    Role, StatefulInteractiveElement as _, Styled as _, div, hsla, px, uniform_list,
};
use pear_core::{AppCommand, PlaylistSummary, Track};

use crate::app::{AppShell, LibraryTab};
use crate::router::Route;
use crate::theme::{YTM_CONTENT_MAX_WIDTH_PX, ytm_palette};
use crate::ui::track_list;

/// Formats a Library playlist card subtitle using real author and track-count metadata.
fn format_library_playlist_subtitle(
    pl: &PlaylistSummary,
    liked: bool,
    liked_count: usize,
) -> String {
    if liked {
        let count = if liked_count > 0 {
            Some(liked_count)
        } else {
            pl.track_count
        };
        return match count {
            Some(n) if n > 0 => format!("Auto playlist - {n} songs"),
            _ => "Auto playlist".to_owned(),
        };
    }
    match (&pl.author, pl.track_count) {
        (Some(author), Some(n)) => {
            let lower = author.name.to_ascii_lowercase();
            if lower.contains("song") || lower.contains("track") {
                author.name.clone()
            } else {
                format!("{} - {n} songs", author.name)
            }
        }
        (Some(author), None) => author.name.clone(),
        (None, Some(n)) => format!("{n} songs"),
        (None, None) if pl.is_local => "Local playlist".to_owned(),
        (None, None) => "YouTube Music".to_owned(),
    }
}

fn is_liked_playlist(pl: &PlaylistSummary) -> bool {
    let id = pl.id.as_str();
    id == "LM" || id == "VLLM" || pl.title.trim().eq_ignore_ascii_case("Liked Music")
}

fn deduplicate_playlists(
    synced: Vec<PlaylistSummary>,
    local: Vec<PlaylistSummary>,
) -> Vec<PlaylistSummary> {
    let mut combined = Vec::with_capacity(synced.len() + local.len());
    let mut seen_liked = false;
    for pl in synced.into_iter().chain(local) {
        if is_liked_playlist(&pl) {
            if seen_liked {
                continue;
            }
            seen_liked = true;
        } else if combined
            .iter()
            .any(|existing: &PlaylistSummary| existing.id == pl.id)
        {
            continue;
        }
        combined.push(pl);
    }
    combined
}

/// Library screen with YouTube Music category chips and real playlists, songs, albums, artists, and history.
pub fn render_library(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    let ytm = ytm_palette(cx.theme());
    let active_tab = shell.library_tab;

    v_flex()
        .flex_1()
        .min_h_0()
        .w_full()
        .items_center()
        .px_8()
        .py_6()
        .child(
            v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .max_w(px(YTM_CONTENT_MAX_WIDTH_PX))
                .gap_6()
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_4()
                        .child(
                            h_flex()
                                .flex_wrap()
                                .gap_2()
                                .children(LibraryTab::all().iter().copied().enumerate().map(
                                    |(idx, tab)| {
                                        let selected = active_tab == tab;
                                        track_list::render_ytm_chip(
                                            ("lib-tab", idx),
                                            tab.label(),
                                            selected,
                                            move |this, _, cx| {
                                                this.library_tab = tab;
                                                if matches!(
                                                    tab,
                                                    LibraryTab::Playlists
                                                        | LibraryTab::Liked
                                                        | LibraryTab::History
                                                ) {
                                                    this.load_library(cx);
                                                }
                                                cx.notify();
                                            },
                                            cx,
                                        )
                                    },
                                )),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .flex_shrink_0()
                                .child(
                                    h_flex()
                                        .id("library-sync-ytm")
                                        .role(Role::Button)
                                        .h(px(32.0))
                                        .px_3()
                                        .gap_2()
                                        .items_center()
                                        .rounded_full()
                                        .bg(ytm.chip_bg)
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(ytm.text_primary)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(ytm.chip_hover))
                                        .on_click(cx.listener(|this, _, _, _| {
                                            this.dispatch(AppCommand::SyncLibrary);
                                        }))
                                        .child(Icon::new(IconName::RotateCw).size_3())
                                        .child("Sync YTM"),
                                )
                                .child(
                                    h_flex()
                                        .id("library-refresh")
                                        .role(Role::Button)
                                        .h(px(32.0))
                                        .px_3()
                                        .items_center()
                                        .rounded_full()
                                        .border_1()
                                        .border_color(ytm.border_strong)
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(ytm.text_primary)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(ytm.hover))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.load_library(cx);
                                        }))
                                        .child("Refresh"),
                                ),
                        ),
                )
                .child(match active_tab {
                    LibraryTab::Playlists => render_playlists_tab(shell, cx),
                    LibraryTab::Liked => render_liked_tab(shell, cx),
                    LibraryTab::Albums => render_albums_tab(shell, ytm, cx),
                    LibraryTab::Artists => render_artists_tab(shell, ytm, cx),
                    LibraryTab::History => render_history_tab(shell, cx),
                }),
        )
}

fn render_playlists_tab(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let ytm = ytm_palette(cx.theme());
    let (local_playlists, synced_playlists, liked_count) = {
        let lib = shell.library_store.read(cx);
        (
            lib.local_playlists.clone(),
            lib.synced_playlists.clone(),
            lib.liked_tracks.len(),
        )
    };
    let synced_liked_cover = synced_playlists
        .iter()
        .find(|pl| is_liked_playlist(pl))
        .and_then(|pl| track_list::pick_thumbnail_url(&pl.thumbnails, 256))
        .and_then(|url| shell.player_store.read(cx).cover_path(url))
        .map(std::path::Path::to_path_buf);

    let all_playlists = deduplicate_playlists(synced_playlists, local_playlists);
    if all_playlists.is_empty() {
        return v_flex()
            .p_6()
            .gap_2()
            .rounded_lg()
            .bg(ytm.surface)
            .border_1()
            .border_color(ytm.divider)
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ytm.text_primary)
                    .child("No playlists yet"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(ytm.text_secondary)
                    .child("Local playlists and synced YouTube Music playlists will appear here."),
            )
            .into_any_element();
    }

    let cards: Vec<_> = all_playlists
        .iter()
        .enumerate()
        .map(|(idx, pl)| {
            let liked = is_liked_playlist(pl);
            let cover = track_list::pick_thumbnail_url(&pl.thumbnails, 256)
                .and_then(|url| shell.player_store.read(cx).cover_path(url))
                .map(std::path::Path::to_path_buf)
                .or_else(|| if liked { synced_liked_cover.clone() } else { None });
            let subtitle = format_library_playlist_subtitle(pl, liked, liked_count);
            if liked && cover.is_none() {
                let route = Route::Playlist(pl.id.clone());
                v_flex()
                    .id(("lib-pl", idx))
                    .w(px(200.0))
                    .flex_shrink_0()
                    .p_2()
                    .gap_2()
                    .rounded_lg()
                    .cursor_pointer()
                    .hover(move |s| s.bg(ytm.hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.navigate(route.clone(), cx);
                    }))
                    .child(track_list::render_liked_music_cover_art(184.0))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ytm.text_primary)
                            .truncate()
                            .child(pl.title.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(ytm.text_secondary)
                            .truncate()
                            .child(subtitle),
                    )
                    .into_any_element()
            } else {
                track_list::render_nav_card(
                    "lib-pl",
                    idx,
                    pl.title.clone(),
                    subtitle,
                    cover.as_deref(),
                    Route::Playlist(pl.id.clone()),
                    cx,
                )
            }
        })
        .collect();

    v_flex()
        .id("lib-playlists-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .child(h_flex().flex_wrap().gap_4().children(cards))
        .into_any_element()
}

fn render_albums_tab(
    shell: &AppShell,
    ytm: crate::theme::YtmPalette,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let albums = shell.library_store.read(cx).synced_albums.clone();
    if albums.is_empty() {
        return v_flex()
            .p_6()
            .gap_2()
            .rounded_lg()
            .bg(ytm.surface)
            .border_1()
            .border_color(ytm.divider)
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ytm.text_primary)
                    .child("No saved albums yet"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(ytm.text_secondary)
                    .child("Sign in and click Sync YTM to load your saved YouTube Music albums."),
            )
            .into_any_element();
    }

    let cards: Vec<_> = albums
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
                "lib-album",
                idx,
                album.title.clone(),
                subtitle,
                cover.as_deref(),
                Route::Album(album.id.clone()),
                cx,
            )
        })
        .collect();

    v_flex()
        .id("lib-albums-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .child(h_flex().flex_wrap().gap_4().children(cards))
        .into_any_element()
}

fn render_artists_tab(
    shell: &AppShell,
    ytm: crate::theme::YtmPalette,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let artists = {
        let lib = shell.library_store.read(cx);
        let mut combined = lib.subscriptions.clone();
        for artist in &lib.synced_artists {
            if !combined.iter().any(|existing| existing.id == artist.id) {
                combined.push(artist.clone());
            }
        }
        combined
    };

    if artists.is_empty() {
        return v_flex()
            .p_6()
            .gap_2()
            .rounded_lg()
            .bg(ytm.surface)
            .border_1()
            .border_color(ytm.divider)
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ytm.text_primary)
                    .child("No artists or subscriptions yet"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(ytm.text_secondary)
                    .child("Sign in and click Sync YTM to load your subscribed artists."),
            )
            .into_any_element();
    }

    let cards: Vec<_> = artists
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
                "lib-artist",
                idx,
                artist.name.clone(),
                subtitle,
                cover.as_deref(),
                Route::Artist(artist.id.clone()),
                cx,
            )
        })
        .collect();

    v_flex()
        .id("lib-artists-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .child(h_flex().flex_wrap().gap_4().children(cards))
        .into_any_element()
}

fn render_liked_tab(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let ytm = ytm_palette(cx.theme());
    let is_dark = cx.theme().mode.is_dark();
    let count = shell.library_store.read(cx).liked_tracks.len();

    if count == 0 {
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
                    .child("No liked songs yet. Click thumbs-up in the player bar to like a track."),
            )
            .into_any_element();
    }

    let meta = format!("Auto playlist - {count} songs");

    h_flex()
        .relative()
        .flex_1()
        .min_h_0()
        .w_full()
        .items_stretch()
        .gap(px(40.0))
        .when(is_dark, |row| {
            const BANDS: [f32; 6] = [0.16, 0.13, 0.10, 0.07, 0.04, 0.015];
            row.child(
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
        // Left centered 340px hero column matching music.youtube.com/playlist?list=LM.
        .child(
            v_flex()
                .w(px(340.0))
                .flex_shrink_0()
                .items_center()
                .gap_4()
                .pt_4()
                .child(track_list::render_liked_music_cover_art(240.0))
                .child(
                    div()
                        .w_full()
                        .text_center()
                        .text_2xl()
                        .font_weight(FontWeight::BOLD)
                        .text_color(ytm.text_primary)
                        .child("Liked Music"),
                )
                .child(
                    v_flex()
                        .w_full()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(ytm.text_secondary)
                                .text_center()
                                .child(meta),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(ytm.text_muted)
                                .text_center()
                                .child("Music you like will appear here."),
                        ),
                )
                .child(
                    h_flex()
                        .items_center()
                        .justify_center()
                        .gap_4()
                        .pt_2()
                        .child(
                            div()
                                .id("lib-liked-shuffle")
                                .role(Role::Button)
                                .size(px(40.0))
                                .rounded_full()
                                .bg(ytm.chip_bg)
                                .text_color(ytm.text_primary)
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(move |s| s.bg(ytm.chip_hover))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let tracks = this.library_store.read(cx).liked_tracks.clone();
                                    if !tracks.is_empty() {
                                        this.dispatch(AppCommand::PlayTracks {
                                            tracks,
                                            start_index: 0,
                                        });
                                        this.dispatch(AppCommand::ToggleShuffle);
                                    }
                                }))
                                .child(Icon::new(IconName::Replace).size_4()),
                        )
                        .child(
                            div()
                                .id("lib-liked-play-all")
                                .role(Role::Button)
                                .size(px(52.0))
                                .rounded_full()
                                .bg(ytm.pill_bg)
                                .text_color(ytm.pill_fg)
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let tracks = this.library_store.read(cx).liked_tracks.clone();
                                    if !tracks.is_empty() {
                                        this.dispatch(AppCommand::PlayTracks {
                                            tracks,
                                            start_index: 0,
                                        });
                                    }
                                }))
                                .child(Icon::new(IconName::Play).size_6()),
                        )
                        .child(
                            div()
                                .id("lib-liked-sync")
                                .role(Role::Button)
                                .size(px(40.0))
                                .rounded_full()
                                .bg(ytm.chip_bg)
                                .text_color(ytm.text_primary)
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(move |s| s.bg(ytm.chip_hover))
                                .on_click(cx.listener(|this, _, _, _| {
                                    this.dispatch(AppCommand::SyncLibrary);
                                }))
                                .child(Icon::new(IconName::RotateCw).size_4()),
                        ),
                ),
        )
        // Right virtualized track list (newest-to-oldest).
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .h_full()
                .child(
                    uniform_list(
                        "lib-liked-list",
                        count,
                        cx.processor(|this, range: Range<usize>, _window, cx| {
                            let (current_id, slice): (Option<_>, Vec<_>) = {
                                let lib = this.library_store.read(cx);
                                let player = this.player_store.read(cx);
                                let cid =
                                    player.snapshot.current_track.as_ref().map(|t| t.id.clone());
                                let items = range
                                    .filter_map(|idx| {
                                        let track = lib.liked_tracks.get(idx)?.clone();
                                        let cover = track
                                            .best_thumbnail(120)
                                            .and_then(|t| player.cover_path(&t.url))
                                            .map(std::path::Path::to_path_buf);
                                        Some((idx, track, cover))
                                    })
                                    .collect();
                                (cid, items)
                            };
                            let mut rows = Vec::with_capacity(slice.len());
                            for (idx, track, cover) in slice {
                                let is_playing = current_id.as_ref() == Some(&track.id);
                                rows.push(track_list::render_track_row(
                                    "lib-liked-row",
                                    idx,
                                    &track,
                                    cover.as_deref(),
                                    is_playing,
                                    move |this, cx| {
                                        let tracks =
                                            this.library_store.read(cx).liked_tracks.clone();
                                        if idx < tracks.len() {
                                            this.dispatch(AppCommand::PlayTracks {
                                                tracks,
                                                start_index: idx,
                                            });
                                        }
                                    },
                                    cx,
                                ));
                            }
                            rows
                        }),
                    )
                    .flex_1()
                    .h_full(),
                ),
        )
        .into_any_element()
}

fn render_history_tab(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let ytm = ytm_palette(cx.theme());
    let (local_count, synced_count) = {
        let lib = shell.library_store.read(cx);
        (lib.play_history.len(), lib.synced_history.len())
    };
    let use_synced = local_count == 0 && synced_count > 0;
    let count = if use_synced { synced_count } else { local_count };
    if count == 0 {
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
                    .child("Playback history is empty. Play a song or sync your YouTube Music library."),
            )
            .into_any_element();
    }

    uniform_list(
        "lib-history-list",
        count,
        cx.processor(move |this, range: Range<usize>, _window, cx| {
            let (current_id, slice): (Option<_>, Vec<_>) = {
                let player = this.player_store.read(cx);
                let library = this.library_store.read(cx);
                let current_id = player.snapshot.current_track.as_ref().map(|t| t.id.clone());
                let rows = range
                    .filter_map(|idx| {
                        let track = if use_synced {
                            library.synced_history.get(idx)?.clone()
                        } else {
                            library.play_history.get(idx)?.track.clone()
                        };
                        let cover_path = track
                            .best_thumbnail(120)
                            .and_then(|t| player.cover_path(&t.url))
                            .map(std::path::Path::to_path_buf);
                        Some((idx, track, cover_path))
                    })
                    .collect();
                (current_id, rows)
            };
            let mut items = Vec::with_capacity(slice.len());
            for (idx, track, cover_path) in slice {
                let is_playing = current_id.as_ref() == Some(&track.id);
                items.push(track_list::render_track_row(
                    "lib-history-row",
                    idx,
                    &track,
                    cover_path.as_deref(),
                    is_playing,
                    move |this, cx| {
                        let lib = this.library_store.read(cx);
                        let tracks: Vec<Track> = if use_synced {
                            lib.synced_history.clone()
                        } else {
                            lib.play_history.iter().map(|h| h.track.clone()).collect()
                        };
                        if idx < tracks.len() {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use pear_core::{ArtistRef, PlaylistId};

    fn sample_pl(id: &str, title: &str) -> PlaylistSummary {
        PlaylistSummary {
            id: PlaylistId::from(id),
            title: title.to_owned(),
            author: None,
            track_count: None,
            thumbnails: Vec::new(),
            is_local: false,
        }
    }

    #[test]
    fn deduplicate_playlists_merges_liked_and_unique_ids() {
        let synced = vec![sample_pl("LM", "Liked Music"), sample_pl("PL1", "Mix")];
        let local = vec![sample_pl("VLLM", "Liked Music"), sample_pl("PL1", "Mix Dup"), sample_pl("L1", "Local")];
        let deduped = deduplicate_playlists(synced, local);
        assert_eq!(deduped.len(), 3);
        assert_eq!(deduped[0].id.as_str(), "LM");
        assert_eq!(deduped[1].id.as_str(), "PL1");
        assert_eq!(deduped[2].id.as_str(), "L1");
    }

    #[test]
    fn library_playlist_subtitle_prefers_real_author_and_count() {
        let mut pl = sample_pl("PL1", "TikTok Songs");
        pl.author = Some(ArtistRef {
            id: None,
            name: "FILISPEEN - 182 tracks".to_owned(),
        });
        assert_eq!(
            format_library_playlist_subtitle(&pl, false, 0),
            "FILISPEEN - 182 tracks"
        );

        let liked = sample_pl("LM", "Liked Music");
        assert_eq!(
            format_library_playlist_subtitle(&liked, true, 204),
            "Auto playlist - 204 songs"
        );
    }
}
