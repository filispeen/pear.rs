use std::ops::Range;

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, uniform_list,
};
use pear_core::{AppCommand, Track};

use crate::app::{AppShell, LibraryTab};
use crate::router::Route;
use crate::ui::track_list;

/// Library screen with local SQLite playlists, liked songs, and virtualized playback history.
pub fn render_library(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    let active_tab = shell.library_tab;

    v_flex()
        .flex_1()
        .min_h_0()
        .p_6()
        .gap_5()
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_2xl()
                        .font_weight(FontWeight::BOLD)
                        .child("Library"),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("library-sync-ytm")
                                .outline()
                                .small()
                                .label("Sync YTM")
                                .on_click(cx.listener(|this, _, _, _| {
                                    this.dispatch(AppCommand::SyncLibrary);
                                })),
                        )
                        .child(
                            Button::new("library-refresh")
                                .outline()
                                .small()
                                .label("Refresh")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.load_library(cx);
                                })),
                        ),
                ),
        )
        .child(
            h_flex()
                .flex_wrap()
                .gap_2()
                .children(LibraryTab::all().iter().copied().enumerate().map(|(idx, tab)| {
                    let selected = active_tab == tab;
                    Button::new(("lib-tab", idx))
                        .outline()
                        .small()
                        .label(tab.label())
                        .selected(selected)
                        .toggled(selected)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.library_tab = tab;
                            if matches!(
                                tab,
                                LibraryTab::Playlists | LibraryTab::Liked | LibraryTab::History
                            ) {
                                this.load_library(cx);
                            }
                            cx.notify();
                        }))
                })),
        )
        .child(match active_tab {
            LibraryTab::Playlists => render_playlists_tab(shell, cx),
            LibraryTab::Liked => render_liked_tab(shell, cx),
            LibraryTab::History => render_history_tab(shell, cx),
            other => v_flex()
                .p_6()
                .gap_2()
                .rounded_lg()
                .bg(cx.theme().sidebar)
                .border_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(other.label()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("Remote account library sync will be enabled once YouTube Music authentication is configured. You can browse albums and artists via Home, Explore, or Search."),
                )
                .into_any_element(),
        })
}

fn render_playlists_tab(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let (local_playlists, synced_playlists) = {
        let lib = shell.library_store.read(cx);
        (lib.local_playlists.clone(), lib.synced_playlists.clone())
    };
    let all_playlists: Vec<_> = synced_playlists
        .into_iter()
        .chain(local_playlists)
        .collect();
    if all_playlists.is_empty() {
        return v_flex()
            .p_6()
            .gap_2()
            .rounded_lg()
            .bg(cx.theme().sidebar)
            .border_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("No playlists yet"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("Local playlists and synced YouTube Music playlists will appear here."),
            )
            .into_any_element();
    }

    let cards: Vec<_> = all_playlists
        .iter()
        .enumerate()
        .map(|(idx, pl)| {
            let cover = track_list::pick_thumbnail_url(&pl.thumbnails, 256)
                .and_then(|url| shell.player_store.read(cx).cover_path(url))
                .map(std::path::Path::to_path_buf);
            let subtitle = match pl.track_count {
                Some(n) => format!("{n} tracks"),
                None if pl.is_local => "Local playlist".to_owned(),
                None => "YouTube Music".to_owned(),
            };
            track_list::render_nav_card(
                "lib-pl",
                idx,
                pl.title.clone(),
                subtitle,
                cover.as_deref(),
                Route::Playlist(pl.id.clone()),
                cx,
            )
        })
        .collect();

    v_flex()
        .id("lib-playlists-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .child(h_flex().flex_wrap().gap_3().children(cards))
        .into_any_element()
}

fn render_liked_tab(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let current_id = shell
        .player_store
        .read(cx)
        .snapshot
        .current_track
        .as_ref()
        .map(|t| t.id.clone());
    let liked_tracks = shell.library_store.read(cx).liked_tracks.clone();

    let liked_rows: Vec<_> = liked_tracks
        .iter()
        .enumerate()
        .map(|(idx, track)| {
            let is_playing = current_id.as_ref() == Some(&track.id);
            let cover = track
                .best_thumbnail(120)
                .and_then(|t| shell.player_store.read(cx).cover_path(&t.url))
                .map(std::path::Path::to_path_buf);
            track_list::render_track_row(
                "lib-liked-row",
                idx,
                track,
                cover.as_deref(),
                is_playing,
                move |this, cx| {
                    let tracks = this.library_store.read(cx).liked_tracks.clone();
                    if idx < tracks.len() {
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

    if liked_rows.is_empty() {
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
                    .child("No liked songs yet. Click thumbs-up in the player bar to like a track."),
            )
            .into_any_element();
    }

    v_flex()
        .id("lib-liked-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .gap_1()
        .children(liked_rows)
        .into_any_element()
}

fn render_history_tab(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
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
            .bg(cx.theme().sidebar)
            .border_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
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
