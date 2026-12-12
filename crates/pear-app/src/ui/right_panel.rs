use std::ops::Range;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Selectable as _, Sizable as _, h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, px, uniform_list,
};
use pear_core::{AppCommand, BrowseItem};
use pear_plugins::{LyricsState, active_line_index};

use crate::app::{AppShell, RightPanelTab};
use crate::data::LoadState;
use crate::router::Route;
use crate::ui::track_list;

/// Right drawer panel with Queue, Lyrics, and Related tabs.
#[inline(never)]
pub fn render_right_panel(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let active_tab = shell.right_panel_tab;

    v_flex()
        .w(px(340.0))
        .h_full()
        .flex_shrink_0()
        .bg(cx.theme().sidebar)
        .border_l_1()
        .border_color(cx.theme().border)
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(
                    h_flex().gap_1().children(
                        [
                            RightPanelTab::Queue,
                            RightPanelTab::Lyrics,
                            RightPanelTab::Related,
                        ]
                        .into_iter()
                        .map(|tab| {
                            let selected = active_tab == tab;
                            Button::new(match tab {
                                RightPanelTab::Queue => "rp-tab-queue",
                                RightPanelTab::Lyrics => "rp-tab-lyrics",
                                RightPanelTab::Related => "rp-tab-related",
                            })
                            .ghost()
                            .xsmall()
                            .label(tab.label())
                            .selected(selected)
                            .toggled(selected)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.right_panel_tab = tab;
                                if tab == RightPanelTab::Related {
                                    this.ensure_related_loaded(cx);
                                }
                                cx.notify();
                            }))
                        }),
                    ),
                )
                .child(
                    Button::new("rp-close")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .tooltip("Close Panel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_right_panel(cx);
                        })),
                ),
        )
        .child(match active_tab {
            RightPanelTab::Queue => render_queue_tab(shell, cx).into_any_element(),
            RightPanelTab::Lyrics => render_lyrics_tab(shell, cx).into_any_element(),
            RightPanelTab::Related => render_related_tab(shell, cx).into_any_element(),
        })
        .into_any_element()
}

fn render_queue_tab(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    let count = shell.player_store.read(cx).queue_entries.len();
    if count == 0 {
        return v_flex()
            .flex_1()
            .min_h_0()
            .p_2()
            .items_center()
            .justify_center()
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child("Queue is empty"),
            )
            .into_any_element();
    }

    uniform_list(
        "rp-queue-list",
        count,
        cx.processor(|this, range: Range<usize>, _window, cx| {
            let (current_idx, slice): (Option<usize>, Vec<_>) = {
                let player = this.player_store.read(cx);
                let items = range
                    .filter_map(|index| {
                        let track = player.queue_entries.get(index)?.track.clone();
                        let cover_path = track
                            .best_thumbnail(96)
                            .and_then(|thumb| player.cover_path(&thumb.url))
                            .map(std::path::Path::to_path_buf);
                        Some((index, track, cover_path))
                    })
                    .collect();
                (player.queue_current_index, items)
            };
            let mut rows = Vec::with_capacity(slice.len());
            for (index, track, cover_path) in slice {
                let is_current = current_idx == Some(index);
                rows.push(track_list::render_queue_row(
                    index,
                    &track,
                    cover_path.as_deref(),
                    is_current,
                    cx,
                ));
            }
            rows
        }),
    )
    .flex_1()
    .h_full()
    .p_2()
    .into_any_element()
}

fn render_lyrics_tab(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    let (track_label, position_ms, lyrics_state) = {
        let player = shell.player_store.read(cx);
        let track_label = player
            .snapshot
            .current_track
            .as_ref()
            .map_or_else(|| "No active track".to_owned(), |t| t.title.clone());
        let lyrics_state = player
            .lyrics_store
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or(LyricsState::Idle);
        (track_label, player.snapshot.position_ms, lyrics_state)
    };

    match lyrics_state {
        LyricsState::Idle => v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .p_6()
            .gap_2()
            .child(Icon::new(IconName::FileText).size_6())
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .child(track_label),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("Start playback with Synced Lyrics enabled to load lyrics."),
            )
            .into_any_element(),
        LyricsState::Loading(_) => v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .p_6()
            .gap_2()
            .child(Icon::new(IconName::FileText).size_6())
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .child(track_label),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("Loading synced lyrics..."),
            )
            .into_any_element(),
        LyricsState::Unavailable(_) => v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .p_6()
            .gap_2()
            .child(Icon::new(IconName::FileText).size_6())
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .child(track_label),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("No lyrics found for this track."),
            )
            .into_any_element(),
        LyricsState::Loaded(snapshot) => {
            let active_idx = active_line_index(&snapshot.synced, position_ms);

            let mut container = v_flex()
                .id("rp-lyrics-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_4()
                .gap_2()
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .pb_2()
                        .border_b_1()
                        .border_color(cx.theme().border)
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .child(track_label),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(snapshot.source),
                        ),
                );

            if !snapshot.synced.is_empty() {
                container = container.children(snapshot.synced.into_iter().enumerate().map(
                    |(idx, line)| {
                        let is_active = active_idx == Some(idx);
                        let seek_ms = line.time_ms;
                        let text = if line.text.is_empty() {
                            "...".to_owned()
                        } else {
                            line.text
                        };
                        let mut row = div()
                            .id(("lyric-line", idx))
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .hover(|style| style.bg(cx.theme().muted))
                            .on_click(cx.listener(move |this, _, _, _| {
                                this.dispatch(AppCommand::SeekTo {
                                    position_ms: seek_ms,
                                });
                            }))
                            .child(text);
                        if is_active {
                            row = row
                                .bg(cx.theme().secondary)
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(cx.theme().primary);
                        } else {
                            row = row.text_sm().text_color(cx.theme().muted_foreground);
                        }
                        row
                    },
                ));
            } else if let Some(plain) = snapshot.plain {
                container = container.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().foreground)
                        .child(plain),
                );
            }

            container.into_any_element()
        }
    }
}

fn render_related_tab(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    let active_track = shell.player_store.read(cx).snapshot.current_track.clone();
    let Some(current_track) = active_track else {
        return v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .p_6()
            .gap_2()
            .child(Icon::new(IconName::Star).size_6())
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .child("Related Tracks & Radio"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("Start playing a track to load related recommendations."),
            )
            .into_any_element();
    };

    let related_state = {
        let catalog = shell.catalog_store.read(cx);
        if catalog.related_track_id.as_ref() == Some(&current_track.id) {
            catalog.related_sections.clone()
        } else {
            LoadState::Loading
        }
    };
    match related_state {
        LoadState::Idle | LoadState::Loading => v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .p_6()
            .gap_2()
            .child(Icon::new(IconName::Star).size_6())
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .child(current_track.title),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("Loading related tracks..."),
            )
            .into_any_element(),
        LoadState::Error(err) => v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .p_6()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .child("Failed to load related tracks"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(err),
            )
            .child(
                Button::new("rp-related-retry")
                    .xsmall()
                    .label("Retry")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.reload_related(cx);
                    })),
            )
            .into_any_element(),
        LoadState::Loaded(sections) if sections.is_empty() => v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .p_6()
            .gap_2()
            .child(Icon::new(IconName::Star).size_6())
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("No related recommendations found for this track."),
            )
            .into_any_element(),
        LoadState::Loaded(sections) => {
            let mut container = v_flex()
                .id("rp-related-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_3()
                .gap_3();

            for (sec_idx, section) in sections.into_iter().enumerate() {
                let mut sec_col = v_flex().gap_1().child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(cx.theme().muted_foreground)
                        .child(section.title),
                );

                for (item_idx, item) in section.items.into_iter().take(12).enumerate() {
                    let row_id = ("rp-related-item", sec_idx * 100 + item_idx);
                    match item {
                        BrowseItem::Track(track) => {
                            let title = track.title.clone();
                            let subtitle = track.artists_display();
                            let track_for_play = track;
                            sec_col = sec_col.child(
                                v_flex()
                                    .id(row_id)
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .hover(|style| style.bg(cx.theme().muted))
                                    .on_click(cx.listener(move |this, _, _, _| {
                                        this.dispatch(AppCommand::PlayTracks {
                                            tracks: vec![track_for_play.clone()],
                                            start_index: 0,
                                        });
                                    }))
                                    .child(div().text_xs().font_weight(FontWeight::MEDIUM).truncate().child(title))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .truncate()
                                            .child(subtitle),
                                    ),
                            );
                        }
                        BrowseItem::Album(album) => {
                            let album_id = album.id.clone();
                            let title = album.title.clone();
                            let subtitle = album
                                .artists
                                .iter()
                                .map(|a| a.name.as_str())
                                .collect::<Vec<_>>()
                                .join(", ");
                            sec_col = sec_col.child(
                                v_flex()
                                    .id(row_id)
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .hover(|style| style.bg(cx.theme().muted))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.navigate(Route::Album(album_id.clone()), cx);
                                    }))
                                    .child(div().text_xs().font_weight(FontWeight::MEDIUM).truncate().child(title))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .truncate()
                                            .child(if subtitle.is_empty() {
                                                "Album".to_owned()
                                            } else {
                                                format!("Album · {subtitle}")
                                            }),
                                    ),
                            );
                        }
                        BrowseItem::Playlist(playlist) => {
                            let playlist_id = playlist.id.clone();
                            let title = playlist.title.clone();
                            sec_col = sec_col.child(
                                v_flex()
                                    .id(row_id)
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .hover(|style| style.bg(cx.theme().muted))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.navigate(Route::Playlist(playlist_id.clone()), cx);
                                    }))
                                    .child(div().text_xs().font_weight(FontWeight::MEDIUM).truncate().child(title))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child("Playlist"),
                                    ),
                            );
                        }
                        BrowseItem::Artist(artist) => {
                            let artist_id = artist.id.clone();
                            let name = artist.name.clone();
                            sec_col = sec_col.child(
                                v_flex()
                                    .id(row_id)
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .hover(|style| style.bg(cx.theme().muted))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.navigate(Route::Artist(artist_id.clone()), cx);
                                    }))
                                    .child(div().text_xs().font_weight(FontWeight::MEDIUM).truncate().child(name))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child("Artist"),
                                    ),
                            );
                        }
                    }
                }
                container = container.child(sec_col);
            }

            container.into_any_element()
        }
    }
}
