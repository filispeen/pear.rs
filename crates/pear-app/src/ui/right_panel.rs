use std::ops::Range;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, Entity, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window, div, px,
    uniform_list,
};
use pear_core::{AppCommand, BrowseItem, EventBus, TrackId};
use pear_plugins::{LyricsState, active_line_index};
use tracing::error;

use crate::app::{AppShell, RightPanelTab};
use crate::data::LoadState;
use crate::router::Route;
use crate::stores::{CatalogStore, PlayerStore};
use crate::theme::ytm_palette;
use crate::ui::track_list;

const RIGHT_PANEL_WIDTH_PX: f32 = 368.0;
const RIGHT_PANEL_TAB_BAR_HEIGHT_PX: f32 = 48.0;

/// Standalone right drawer entity (UP NEXT, LYRICS, RELATED) observing [`PlayerStore`] and
/// [`CatalogStore`] directly without triggering full [`AppShell`] repaints on position ticks.
pub struct RightPanelView {
    bus: EventBus,
    player_store: Entity<PlayerStore>,
    catalog_store: Entity<CatalogStore>,
    shell: WeakEntity<AppShell>,
    active_tab: RightPanelTab,
    last_queue_revision: u64,
    last_cover_revision: u64,
    last_track_id: Option<TrackId>,
    _subscriptions: Vec<Subscription>,
}

impl RightPanelView {
    pub fn new(
        bus: EventBus,
        player_store: Entity<PlayerStore>,
        catalog_store: Entity<CatalogStore>,
        shell: WeakEntity<AppShell>,
        initial_tab: RightPanelTab,
        cx: &mut Context<Self>,
    ) -> Self {
        let player_obs = cx.observe(&player_store, |this, player_entity, cx| {
            let (queue_rev, cover_rev, track_id) = {
                let player = player_entity.read(cx);
                (
                    player.queue_revision,
                    player.cover_revision,
                    player.snapshot.current_track.as_ref().map(|t| t.id.clone()),
                )
            };
            let queue_changed = queue_rev != this.last_queue_revision;
            let cover_changed = cover_rev != this.last_cover_revision;
            let track_changed = track_id != this.last_track_id;
            if queue_changed {
                this.last_queue_revision = queue_rev;
            }
            if cover_changed {
                this.last_cover_revision = cover_rev;
            }
            if track_changed {
                this.last_track_id = track_id;
            }
            if this.active_tab == RightPanelTab::Lyrics
                || queue_changed
                || cover_changed
                || track_changed
            {
                cx.notify();
            }
        });
        let catalog_obs = cx.observe(&catalog_store, |this, _, cx| {
            if this.active_tab == RightPanelTab::Related {
                cx.notify();
            }
        });
        Self {
            bus,
            player_store,
            catalog_store,
            shell,
            active_tab: initial_tab,
            last_queue_revision: 0,
            last_cover_revision: 0,
            last_track_id: None,
            _subscriptions: vec![player_obs, catalog_obs],
        }
    }

    pub fn set_tab(&mut self, tab: RightPanelTab, cx: &mut Context<Self>) {
        if self.active_tab != tab {
            self.active_tab = tab;
            cx.notify();
        }
    }

    pub fn dispatch(&self, command: AppCommand) {
        if let Err(err) = self.bus.send_command(command) {
            error!(%err, "failed to send command from RightPanelView");
        }
    }
}

impl Render for RightPanelView {
    #[inline(never)]
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ytm = ytm_palette(cx.theme());
        let active_tab = self.active_tab;

        v_flex()
            .w(px(RIGHT_PANEL_WIDTH_PX))
            .h_full()
            .flex_shrink_0()
            .bg(ytm.canvas)
            .border_l_1()
            .border_color(ytm.divider)
            .child(
                h_flex()
                    .h(px(RIGHT_PANEL_TAB_BAR_HEIGHT_PX))
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .px_2()
                    .border_b_1()
                    .border_color(ytm.divider)
                    .child(
                        h_flex().flex_1().h_full().children(
                            [
                                (RightPanelTab::Queue, "rp-tab-queue"),
                                (RightPanelTab::Lyrics, "rp-tab-lyrics"),
                                (RightPanelTab::Related, "rp-tab-related"),
                            ]
                            .into_iter()
                            .map(|(tab, id)| {
                                let label = tab.label();
                                let selected = active_tab == tab;
                                div()
                                    .id(id)
                                    .flex_1()
                                    .h_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if selected {
                                        ytm.text_primary
                                    } else {
                                        ytm.text_secondary
                                    })
                                    .cursor_pointer()
                                    .when(selected, |el| {
                                        el.border_b_2().border_color(ytm.text_primary)
                                    })
                                    .hover(move |s| s.text_color(ytm.text_primary))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.active_tab = tab;
                                        let _ = this.shell.update(cx, |shell, cx| {
                                            shell.sync_right_panel_tab_from_panel(tab, cx);
                                        });
                                        cx.notify();
                                    }))
                                    .child(label)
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
                                let _ = this.shell.update(cx, |shell, cx| {
                                    shell.close_right_panel(cx);
                                });
                            })),
                    ),
            )
            .child(match active_tab {
                RightPanelTab::Queue => render_queue_tab(self, cx).into_any_element(),
                RightPanelTab::Lyrics => render_lyrics_tab(self, cx).into_any_element(),
                RightPanelTab::Related => render_related_tab(self, cx).into_any_element(),
            })
    }
}

fn render_queue_tab(panel: &RightPanelView, cx: &mut Context<RightPanelView>) -> impl IntoElement {
    let ytm = ytm_palette(cx.theme());
    let count = panel.player_store.read(cx).queue_entries.len();
    if count == 0 {
        return v_flex()
            .flex_1()
            .min_h_0()
            .p_4()
            .items_center()
            .justify_center()
            .gap_2()
            .child(
                div()
                    .text_color(ytm.text_muted)
                    .child(Icon::new(IconName::GalleryVerticalEnd).size_6()),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(ytm.text_secondary)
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

fn render_lyrics_tab(panel: &RightPanelView, cx: &mut Context<RightPanelView>) -> impl IntoElement {
    let ytm = ytm_palette(cx.theme());
    let (track_label, position_ms, lyrics_state) = {
        let player = panel.player_store.read(cx);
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
            .child(
                div()
                    .text_color(ytm.text_muted)
                    .child(Icon::new(IconName::FileText).size_6()),
            )
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ytm.text_primary)
                    .child(track_label),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(ytm.text_secondary)
                    .child("Start playback with Synced Lyrics enabled to load lyrics."),
            )
            .into_any_element(),
        LyricsState::Loading(_) => v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .p_6()
            .gap_2()
            .child(
                div()
                    .text_color(ytm.text_muted)
                    .child(Icon::new(IconName::FileText).size_6()),
            )
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ytm.text_primary)
                    .child(track_label),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(ytm.text_secondary)
                    .child("Loading synced lyrics..."),
            )
            .into_any_element(),
        LyricsState::Unavailable(_) => v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .p_6()
            .gap_2()
            .child(
                div()
                    .text_color(ytm.text_muted)
                    .child(Icon::new(IconName::FileText).size_6()),
            )
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ytm.text_primary)
                    .child(track_label),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(ytm.text_secondary)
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
                        .border_color(ytm.divider)
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ytm.text_primary)
                                .truncate()
                                .child(track_label),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(ytm.text_muted)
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
                            .px_3()
                            .py_2()
                            .rounded_lg()
                            .cursor_pointer()
                            .hover(move |style| style.bg(ytm.hover))
                            .on_click(cx.listener(move |this, _, _, _| {
                                this.dispatch(AppCommand::SeekTo {
                                    position_ms: seek_ms,
                                });
                            }))
                            .child(text);
                        if is_active {
                            row = row
                                .bg(ytm.hover)
                                .text_sm()
                                .font_weight(FontWeight::BOLD)
                                .text_color(ytm.text_primary);
                        } else {
                            row = row.text_sm().text_color(ytm.text_secondary);
                        }
                        row
                    },
                ));
            } else if let Some(plain) = snapshot.plain {
                container = container.child(
                    div()
                        .text_sm()
                        .text_color(ytm.text_primary)
                        .child(plain),
                );
            }

            container.into_any_element()
        }
    }
}

fn render_related_tab(panel: &RightPanelView, cx: &mut Context<RightPanelView>) -> impl IntoElement {
    let ytm = ytm_palette(cx.theme());
    let active_track = panel.player_store.read(cx).snapshot.current_track.clone();
    let Some(current_track) = active_track else {
        return v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .p_6()
            .gap_2()
            .child(
                div()
                    .text_color(ytm.text_muted)
                    .child(Icon::new(IconName::Star).size_6()),
            )
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ytm.text_primary)
                    .child("Related Tracks & Radio"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(ytm.text_secondary)
                    .child("Start playing a track to load related recommendations."),
            )
            .into_any_element();
    };

    let related_state = {
        let catalog = panel.catalog_store.read(cx);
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
            .child(
                div()
                    .text_color(ytm.text_muted)
                    .child(Icon::new(IconName::Star).size_6()),
            )
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ytm.text_primary)
                    .child(current_track.title),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(ytm.text_secondary)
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
                    .text_color(ytm.text_primary)
                    .child("Failed to load related tracks"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(ytm.text_secondary)
                    .child(err),
            )
            .child(
                Button::new("rp-related-retry")
                    .xsmall()
                    .label("Retry")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let _ = this.shell.update(cx, |shell, cx| {
                            shell.reload_related(cx);
                        });
                    })),
            )
            .into_any_element(),
        LoadState::Loaded(sections) if sections.is_empty() => v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .p_6()
            .gap_2()
            .child(
                div()
                    .text_color(ytm.text_muted)
                    .child(Icon::new(IconName::Star).size_6()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(ytm.text_secondary)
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
                .gap_4();

            for (sec_idx, section) in sections.into_iter().enumerate() {
                let mut sec_col = v_flex().gap_1().child(
                    div()
                        .px_2()
                        .pb_1()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ytm.text_secondary)
                        .child(section.title),
                );

                for (item_idx, item) in section.items.into_iter().take(12).enumerate() {
                    let row_id = ("rp-related-item", sec_idx * 100 + item_idx);
                    match item {
                        BrowseItem::Track(track) => {
                            let cover_path = track
                                .best_thumbnail(96)
                                .and_then(|thumb| {
                                    panel.player_store.read(cx).cover_path(&thumb.url)
                                })
                                .map(std::path::Path::to_path_buf);
                            let title = track.title.clone();
                            let subtitle = track.artists_display();
                            let track_for_play = track;
                            sec_col = sec_col.child(
                                h_flex()
                                    .id(row_id)
                                    .w_full()
                                    .px_2()
                                    .py(px(6.0))
                                    .gap_3()
                                    .items_center()
                                    .rounded_lg()
                                    .cursor_pointer()
                                    .hover(move |style| style.bg(ytm.hover))
                                    .on_click(cx.listener(move |this, _, _, _| {
                                        this.dispatch(AppCommand::PlayTracks {
                                            tracks: vec![track_for_play.clone()],
                                            start_index: 0,
                                        });
                                    }))
                                    .child(track_list::render_cover_art(
                                        cover_path.as_deref(),
                                        40.0,
                                        cx,
                                    ))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_weight(FontWeight::MEDIUM)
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
                                            ),
                                    ),
                            );
                        }
                        BrowseItem::Album(album) => {
                            let cover_path = album
                                .thumbnails
                                .first()
                                .and_then(|thumb| {
                                    panel.player_store.read(cx).cover_path(&thumb.url)
                                })
                                .map(std::path::Path::to_path_buf);
                            let album_id = album.id.clone();
                            let title = album.title.clone();
                            let subtitle = album
                                .artists
                                .iter()
                                .map(|a| a.name.as_str())
                                .collect::<Vec<_>>()
                                .join(", ");
                            sec_col = sec_col.child(
                                h_flex()
                                    .id(row_id)
                                    .w_full()
                                    .px_2()
                                    .py(px(6.0))
                                    .gap_3()
                                    .items_center()
                                    .rounded_lg()
                                    .cursor_pointer()
                                    .hover(move |style| style.bg(ytm.hover))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let id = album_id.clone();
                                        let _ = this.shell.update(cx, |shell, cx| {
                                            shell.navigate(Route::Album(id), cx);
                                        });
                                    }))
                                    .child(track_list::render_cover_art(
                                        cover_path.as_deref(),
                                        40.0,
                                        cx,
                                    ))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(ytm.text_primary)
                                                    .truncate()
                                                    .child(title),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(ytm.text_secondary)
                                                    .truncate()
                                                    .child(if subtitle.is_empty() {
                                                        "Album".to_owned()
                                                    } else {
                                                        format!("Album - {subtitle}")
                                                    }),
                                            ),
                                    ),
                            );
                        }
                        BrowseItem::Playlist(playlist) => {
                            let cover_path = playlist
                                .thumbnails
                                .first()
                                .and_then(|thumb| {
                                    panel.player_store.read(cx).cover_path(&thumb.url)
                                })
                                .map(std::path::Path::to_path_buf);
                            let playlist_id = playlist.id.clone();
                            let title = playlist.title.clone();
                            sec_col = sec_col.child(
                                h_flex()
                                    .id(row_id)
                                    .w_full()
                                    .px_2()
                                    .py(px(6.0))
                                    .gap_3()
                                    .items_center()
                                    .rounded_lg()
                                    .cursor_pointer()
                                    .hover(move |style| style.bg(ytm.hover))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let id = playlist_id.clone();
                                        let _ = this.shell.update(cx, |shell, cx| {
                                            shell.navigate(Route::Playlist(id), cx);
                                        });
                                    }))
                                    .child(track_list::render_cover_art(
                                        cover_path.as_deref(),
                                        40.0,
                                        cx,
                                    ))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(ytm.text_primary)
                                                    .truncate()
                                                    .child(title),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(ytm.text_secondary)
                                                    .child("Playlist"),
                                            ),
                                    ),
                            );
                        }
                        BrowseItem::Artist(artist) => {
                            let cover_path = artist
                                .thumbnails
                                .first()
                                .and_then(|thumb| {
                                    panel.player_store.read(cx).cover_path(&thumb.url)
                                })
                                .map(std::path::Path::to_path_buf);
                            let artist_id = artist.id.clone();
                            let name = artist.name.clone();
                            sec_col = sec_col.child(
                                h_flex()
                                    .id(row_id)
                                    .w_full()
                                    .px_2()
                                    .py(px(6.0))
                                    .gap_3()
                                    .items_center()
                                    .rounded_lg()
                                    .cursor_pointer()
                                    .hover(move |style| style.bg(ytm.hover))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let id = artist_id.clone();
                                        let _ = this.shell.update(cx, |shell, cx| {
                                            shell.navigate(Route::Artist(id), cx);
                                        });
                                    }))
                                    .child(track_list::render_circle_cover_art(
                                        cover_path.as_deref(),
                                        40.0,
                                        cx,
                                    ))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(ytm.text_primary)
                                                    .truncate()
                                                    .child(name),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(ytm.text_secondary)
                                                    .child("Artist"),
                                            ),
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
