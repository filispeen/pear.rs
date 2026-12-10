use std::ops::Range;

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, uniform_list,
};
use pear_core::{AppCommand, LikeStatus, Track};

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
                    Button::new("library-refresh")
                        .outline()
                        .small()
                        .label("Refresh")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.load_library(cx);
                        })),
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
                            if matches!(tab, LibraryTab::Playlists | LibraryTab::History) {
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
    if shell.local_playlists.is_empty() {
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
                    .child("No local playlists yet"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("Local SQLite playlists will appear here."),
            )
            .into_any_element();
    }

    let cards: Vec<_> = shell
        .local_playlists
        .iter()
        .enumerate()
        .map(|(idx, pl)| {
            let cover = track_list::pick_thumbnail_url(&pl.thumbnails, 256)
                .and_then(|url| shell.covers.get_ready(url))
                .map(std::path::PathBuf::as_path);
            let subtitle = match pl.track_count {
                Some(n) => format!("{n} tracks"),
                None => "Local playlist".to_owned(),
            };
            track_list::render_nav_card(
                "lib-local-pl",
                idx,
                pl.title.clone(),
                subtitle,
                cover,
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
        .snapshot
        .current_track
        .as_ref()
        .map(|t| t.id.clone());

    let liked_rows: Vec<_> = shell
        .queue_entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| {
            let status = shell
                .snapshot
                .current_track
                .as_ref()
                .filter(|curr| curr.id == entry.track.id)
                .map_or(entry.track.like_status, |curr| curr.like_status);
            matches!(status, LikeStatus::Like)
        })
        .map(|(idx, entry)| {
            let is_playing = current_id.as_ref() == Some(&entry.track.id);
            let cover = entry
                .track
                .best_thumbnail(120)
                .and_then(|t| shell.covers.get_ready(&t.url))
                .map(std::path::PathBuf::as_path);
            track_list::render_track_row(
                "lib-liked-row",
                idx,
                &entry.track,
                cover,
                is_playing,
                move |this, _| {
                    this.dispatch(AppCommand::JumpToQueueIndex(idx));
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
    let count = shell.play_history.len();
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
                    .child("Playback history is empty. Play a song to record it here."),
            )
            .into_any_element();
    }

    uniform_list(
        "lib-history-list",
        count,
        cx.processor(|this, range: Range<usize>, _window, cx| {
            let current_id = this.snapshot.current_track.as_ref().map(|t| t.id.clone());
            let mut items = Vec::with_capacity(range.len());
            for idx in range {
                let Some(entry) = this.play_history.get(idx) else {
                    continue;
                };
                let track = entry.track.clone();
                let cover_url = track.best_thumbnail(120).map(|t| t.url.clone());
                let cover_path = cover_url
                    .as_deref()
                    .and_then(|url| this.ensure_cover(url, cx))
                    .map(std::path::Path::to_path_buf);
                let is_playing = current_id.as_ref() == Some(&track.id);
                items.push(track_list::render_track_row(
                    "lib-history-row",
                    idx,
                    &track,
                    cover_path.as_deref(),
                    is_playing,
                    move |this, _| {
                        let tracks: Vec<Track> =
                            this.play_history.iter().map(|h| h.track.clone()).collect();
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
