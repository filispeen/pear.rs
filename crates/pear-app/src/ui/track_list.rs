use std::path::Path;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, ElementId, FontWeight, InteractiveElement as _,
    IntoElement, ObjectFit, ParentElement as _, Render, Role, StatefulInteractiveElement as _,
    Styled as _, StyledImage as _, Window, div, hsla, img, px,
};
use pear_core::{AppCommand, BrowseItem, BrowseSection, Thumbnail, Track};

use crate::app::AppShell;
use crate::router::Route;
use crate::theme::ytm_palette;
use crate::ui::right_panel::RightPanelView;

/// Drag payload for reordering tracks in the playback queue.
#[derive(Clone)]
struct DraggedQueueRow {
    index: usize,
    title: String,
}

struct QueueDragPreview {
    title: String,
}

impl Render for QueueDragPreview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ytm = ytm_palette(cx.theme());
        div()
            .px_3()
            .py_1()
            .rounded_md()
            .bg(ytm.surface_elevated)
            .border_1()
            .border_color(cx.theme().primary)
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(ytm.text_primary)
            .child(format!("Move: {}", self.title))
    }
}

/// Fixed row height in pixels for virtualized `uniform_list` track rows.
pub const QUEUE_ROW_HEIGHT_PX: f32 = 56.0;

/// Returns a formatted duration string only when the track carries a known duration,
/// omitting placeholder dashes (`--:--`) on rows like Explore Trending or music videos.
fn optional_duration_display(track: &Track) -> Option<String> {
    track.duration_ms.map(|_| track.duration_display())
}

/// Picks the best thumbnail URL from a slice of [`Thumbnail`] entries.
#[must_use]
pub fn pick_thumbnail_url(thumbnails: &[Thumbnail], target_width: u32) -> Option<&str> {
    let smallest_matching = thumbnails
        .iter()
        .filter(|t| t.width.is_some_and(|w| w >= target_width))
        .min_by_key(|t| (t.width.unwrap_or(u32::MAX), t.area()));
    smallest_matching
        .or_else(|| {
            thumbnails
                .iter()
                .max_by_key(|t| (t.width.unwrap_or(0), t.area()))
        })
        .or_else(|| thumbnails.first())
        .map(|t| t.url.as_str())
}

/// Renders a YouTube Music style filter chip (solid white fill / dark ink when active).
pub fn render_ytm_chip(
    id: impl Into<ElementId>,
    label: impl Into<String>,
    active: bool,
    on_click: impl Fn(&mut AppShell, &mut Window, &mut Context<AppShell>) + 'static,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let ytm = ytm_palette(cx.theme());
    let text = label.into();

    div()
        .id(id.into())
        .role(Role::Button)
        .h(px(36.0))
        .px_3()
        .rounded_lg()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .bg(if active { ytm.pill_bg } else { ytm.chip_bg })
        .text_color(if active {
            ytm.pill_fg
        } else {
            ytm.text_primary
        })
        .when(!active, |el| {
            el.border_1()
                .border_color(ytm.divider)
                .hover(move |s| s.bg(ytm.chip_hover))
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            on_click(this, window, cx);
        }))
        .child(text)
        .into_any_element()
}

/// Renders a compact rounded square cover-art thumbnail (`rounded_sm`) for track rows and player bar.
pub fn render_cover_art(path: Option<&Path>, size_px: f32, cx: &App) -> AnyElement {
    let ytm = ytm_palette(cx.theme());
    let container = div()
        .size(px(size_px))
        .flex_shrink_0()
        .rounded_sm()
        .overflow_hidden()
        .bg(ytm.surface_elevated)
        .flex()
        .items_center()
        .justify_center();

    if let Some(local_path) = path {
        container
            .child(
                img(local_path.to_path_buf())
                    .size_full()
                    .object_fit(ObjectFit::Cover),
            )
            .into_any_element()
    } else {
        container
            .text_color(ytm.text_muted)
            .child(Icon::new(IconName::Play).size_4())
            .into_any_element()
    }
}

/// Renders a YouTube Music shelf/hero cover-art image (`rounded_lg` 8px radius) with an optional
/// bottom-right circular play cue matching `ytmusic-two-row-item-renderer`.
pub fn render_card_cover_art(
    path: Option<&Path>,
    size_px: f32,
    show_play_badge: bool,
    cx: &App,
) -> AnyElement {
    let ytm = ytm_palette(cx.theme());
    let mut container = div()
        .relative()
        .size(px(size_px))
        .flex_shrink_0()
        .rounded_lg()
        .overflow_hidden()
        .bg(ytm.surface_elevated)
        .flex()
        .items_center()
        .justify_center();

    if let Some(local_path) = path {
        container = container.child(
            img(local_path.to_path_buf())
                .size_full()
                .object_fit(ObjectFit::Cover),
        );
    } else {
        container = container
            .text_color(ytm.text_muted)
            .child(Icon::new(IconName::Play).size_6());
    }

    if show_play_badge {
        container = container.child(
            div()
                .absolute()
                .bottom_2()
                .right_2()
                .size(px(34.0))
                .rounded_full()
                .bg(hsla(0.0, 0.0, 0.0, 0.65))
                .text_color(hsla(0.0, 0.0, 1.0, 1.0))
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(IconName::Play).size_4()),
        );
    }

    container.into_any_element()
}

/// Renders the iconic YouTube Music purple/indigo thumbs-up cover art for Liked Music
/// when no cached thumbnail is available yet.
pub fn render_liked_music_cover_art(size_px: f32) -> AnyElement {
    div()
        .size(px(size_px))
        .flex_shrink_0()
        .rounded_lg()
        .overflow_hidden()
        .bg(hsla(0.76, 0.72, 0.58, 1.0))
        .text_color(hsla(0.0, 0.0, 1.0, 1.0))
        .flex()
        .items_center()
        .justify_center()
        .child(Icon::new(IconName::ThumbsUp).size_6())
        .into_any_element()
}

/// Renders a circular artist avatar thumbnail from a cached local PNG path, or a clean placeholder.
pub fn render_circle_cover_art(path: Option<&Path>, size_px: f32, cx: &App) -> AnyElement {
    let ytm = ytm_palette(cx.theme());
    let container = div()
        .size(px(size_px))
        .flex_shrink_0()
        .rounded_full()
        .overflow_hidden()
        .bg(ytm.surface_elevated)
        .flex()
        .items_center()
        .justify_center();

    if let Some(local_path) = path {
        container
            .child(
                img(local_path.to_path_buf())
                    .size_full()
                    .object_fit(ObjectFit::Cover),
            )
            .into_any_element()
    } else {
        container
            .text_color(ytm.text_muted)
            .child(Icon::new(IconName::Play).size_4())
            .into_any_element()
    }
}

/// Renders a fixed-height queue track row suitable for `uniform_list` virtualization.
pub fn render_queue_row(
    index: usize,
    track: &Track,
    cover_path: Option<&Path>,
    is_current: bool,
    cx: &mut Context<RightPanelView>,
) -> AnyElement {
    let ytm = ytm_palette(cx.theme());
    let title = track.title.clone();
    let artists = track.artists_display();
    let duration = optional_duration_display(track);

    let a11y_label = format!("{title} by {artists}");
    let drag_title = title.clone();

    h_flex()
        .id(("queue-row", index))
        .role(Role::ListItem)
        .aria_label(a11y_label)
        .w_full()
        .h(px(QUEUE_ROW_HEIGHT_PX))
        .items_center()
        .justify_between()
        .gap_3()
        .px_2()
        .border_b_1()
        .border_color(ytm.divider)
        .cursor_pointer()
        .when(is_current, |row| row.bg(ytm.active))
        .hover(move |s| s.bg(ytm.hover))
        .on_drag(
            DraggedQueueRow {
                index,
                title: drag_title,
            },
            |dragged, _offset, _window, cx| {
                let preview_title = dragged.title.clone();
                cx.new(|_| QueueDragPreview {
                    title: preview_title,
                })
            },
        )
        .drag_over::<DraggedQueueRow>(|style, _, _, cx| {
            style.border_t_2().border_color(cx.theme().primary)
        })
        .on_drop(cx.listener(move |this, dragged: &DraggedQueueRow, _, _| {
            if dragged.index != index {
                this.dispatch(AppCommand::MoveQueueEntry {
                    from: dragged.index,
                    to: index,
                });
            }
        }))
        .on_click(cx.listener(move |this, _, _, _| {
            this.dispatch(AppCommand::JumpToQueueIndex(index));
        }))
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap_3()
                .child(render_cover_art(cover_path, 40.0, cx))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(if is_current {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(if is_current {
                                    cx.theme().primary
                                } else {
                                    ytm.text_primary
                                })
                                .truncate()
                                .child(title),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(ytm.text_secondary)
                                .truncate()
                                .child(artists),
                        ),
                ),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap_1()
                .when_some(duration, |row, dur| {
                    row.child(div().text_xs().text_color(ytm.text_muted).child(dur))
                })
                .child(
                    Button::new(("queue-remove", index))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .tooltip("Remove from Queue")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.dispatch(AppCommand::RemoveQueueIndex(index));
                        })),
                ),
        )
        .into_any_element()
}

/// Renders a clean borderless YouTube Music catalog track row suitable for `uniform_list`.
pub fn render_track_row(
    id_prefix: &'static str,
    index: usize,
    track: &Track,
    cover_path: Option<&Path>,
    is_playing_track: bool,
    on_activate: impl Fn(&mut AppShell, &mut Context<AppShell>) + 'static,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let ytm = ytm_palette(cx.theme());
    let title = track.title.clone();
    let artists = track.artists_display();
    let album = track
        .album
        .as_ref()
        .map(|a| a.title.clone())
        .unwrap_or_default();
    let duration = optional_duration_display(track);

    h_flex()
        .id((id_prefix, index))
        .w_full()
        .h(px(QUEUE_ROW_HEIGHT_PX))
        .items_center()
        .justify_between()
        .gap_3()
        .px_3()
        .border_b_1()
        .border_color(ytm.divider)
        .when(is_playing_track, |row| row.bg(ytm.active))
        .cursor_pointer()
        .hover(move |s| s.bg(ytm.hover))
        .on_click(cx.listener(move |this, _, _, cx| {
            on_activate(this, cx);
        }))
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .w(px(22.0))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(if is_playing_track {
                            cx.theme().primary
                        } else {
                            ytm.text_muted
                        })
                        .child(if is_playing_track {
                            ">".to_owned()
                        } else {
                            format!("{}", index + 1)
                        }),
                )
                .child(render_cover_art(cover_path, 40.0, cx))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if is_playing_track {
                                    cx.theme().primary
                                } else {
                                    ytm.text_primary
                                })
                                .truncate()
                                .child(title),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(ytm.text_secondary)
                                .truncate()
                                .child(artists),
                        ),
                ),
        )
        .when(!album.is_empty(), |row| {
            row.child(
                div()
                    .w(px(200.0))
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(ytm.text_secondary)
                    .truncate()
                    .child(album),
            )
        })
        .when_some(duration, |row, dur| {
            row.child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(ytm.text_muted)
                    .child(dur),
            )
        })
        .into_any_element()
}

/// Renders a [`BrowseSection`] shelf in YouTube Music style: compact 56px song rows for
/// track-only shelves (e.g., Quick picks) and clean borderless 200px media/artist cards for others.
pub fn render_browse_section(
    section_idx: usize,
    section: &BrowseSection,
    shell: &AppShell,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let ytm = ytm_palette(cx.theme());
    let section_tracks: Vec<Track> = section
        .items
        .iter()
        .filter_map(|item| match item {
            BrowseItem::Track(t) => Some(t.clone()),
            _ => None,
        })
        .collect();

    let all_tracks = !section.items.is_empty() && section_tracks.len() == section.items.len();

    let heading = section.title.clone();
    let subtitle = section.subtitle.clone();

    let shelf_key = format!("{}:{section_idx}", section.title);
    let page_size = if all_tracks { 12usize } else { 6usize };
    let step_size = 4usize;
    let max_offset = section.items.len().saturating_sub(page_size);
    let current_offset = shell
        .shelf_offsets
        .get(&shelf_key)
        .copied()
        .unwrap_or(0)
        .min(max_offset);

    let body = if all_tracks {
        // Quick picks / Trending songs: 3 equal columns x 4 rows (12 visible) matching YTM.
        let current_id = shell
            .player_store
            .read(cx)
            .snapshot
            .current_track
            .as_ref()
            .map(|t| t.id.clone());
        let visible: Vec<(usize, &Track)> = section_tracks
            .iter()
            .enumerate()
            .skip(current_offset)
            .take(12)
            .collect();
        let mut columns: Vec<AnyElement> = Vec::with_capacity(3);
        for col_idx in 0..3 {
            let start = col_idx * 4;
            let end = (start + 4).min(visible.len());
            let col_rows: Vec<AnyElement> = if start < visible.len() {
                visible[start..end]
                    .iter()
                    .map(|&(idx, track)| {
                        let card_key = section_idx.saturating_mul(1000).saturating_add(idx);
                        let cover = track
                            .best_thumbnail(120)
                            .and_then(|t| shell.player_store.read(cx).cover_path(&t.url))
                            .map(std::path::Path::to_path_buf);
                        let is_playing = current_id.as_ref() == Some(&track.id);
                        let tracks_ctx = section_tracks.clone();
                        let title = track.title.clone();
                        let artists = track.artists_display();
                        let duration = optional_duration_display(track);

                        h_flex()
                            .id(("browse-quick-track", card_key))
                            .w_full()
                            .h(px(QUEUE_ROW_HEIGHT_PX))
                            .px_2()
                            .gap_3()
                            .items_center()
                            .justify_between()
                            .rounded_lg()
                            .when(is_playing, |el| el.bg(ytm.active))
                            .cursor_pointer()
                            .hover(move |s| s.bg(ytm.hover))
                            .on_click(cx.listener(move |this, _, _, _| {
                                this.dispatch(AppCommand::PlayTracks {
                                    tracks: tracks_ctx.clone(),
                                    start_index: idx,
                                });
                            }))
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .items_center()
                                    .gap_3()
                                    .child(render_cover_art(cover.as_deref(), 48.0, cx))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(if is_playing {
                                                        cx.theme().primary
                                                    } else {
                                                        ytm.text_primary
                                                    })
                                                    .truncate()
                                                    .child(title),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(ytm.text_secondary)
                                                    .truncate()
                                                    .child(artists),
                                            ),
                                    ),
                            )
                            .when_some(duration, |row, dur| {
                                row.child(
                                    div()
                                        .text_xs()
                                        .text_color(ytm.text_muted)
                                        .flex_shrink_0()
                                        .child(dur),
                                )
                            })
                            .into_any_element()
                    })
                    .collect()
            } else {
                Vec::new()
            };
            columns.push(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .children(col_rows)
                    .into_any_element(),
            );
        }

        h_flex()
            .w_full()
            .items_start()
            .gap_6()
            .children(columns)
            .into_any_element()
    } else {
        let mut track_cursor = 0usize;
        let mut cards = Vec::with_capacity(section.items.len());
        for (item_idx, item) in section.items.iter().enumerate() {
            let card_key = section_idx.saturating_mul(1000).saturating_add(item_idx);
            match item {
                BrowseItem::Track(track) => {
                    let start_idx = track_cursor;
                    track_cursor += 1;
                    let cover = track
                        .best_thumbnail(256)
                        .and_then(|t| shell.player_store.read(cx).cover_path(&t.url))
                        .map(std::path::Path::to_path_buf);
                    let tracks_ctx = section_tracks.clone();
                    let title = track.title.clone();
                    let sub = track.artists_display();
                    cards.push(
                        v_flex()
                            .id(("browse-track", card_key))
                            .w(px(200.0))
                            .flex_shrink_0()
                            .p_2()
                            .gap_2()
                            .rounded_lg()
                            .cursor_pointer()
                            .hover(move |s| s.bg(ytm.hover))
                            .on_click(cx.listener(move |this, _, _, _| {
                                this.dispatch(AppCommand::PlayTracks {
                                    tracks: tracks_ctx.clone(),
                                    start_index: start_idx,
                                });
                            }))
                            .child(render_card_cover_art(cover.as_deref(), 184.0, false, cx))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(ytm.text_primary)
                                    .truncate()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(ytm.text_secondary)
                                    .truncate()
                                    .child(sub),
                            )
                            .into_any_element(),
                    );
                }
                BrowseItem::Album(album) => {
                    let cover = pick_thumbnail_url(&album.thumbnails, 256)
                        .and_then(|url| shell.player_store.read(cx).cover_path(url))
                        .map(std::path::Path::to_path_buf);
                    let id = album.id.clone();
                    let title = album.title.clone();
                    let sub = if album.artists.is_empty() {
                        "Album".to_owned()
                    } else {
                        album
                            .artists
                            .iter()
                            .map(|a| a.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    };
                    cards.push(render_nav_card(
                        "browse-album",
                        card_key,
                        title,
                        sub,
                        cover.as_deref(),
                        Route::Album(id),
                        cx,
                    ));
                }
                BrowseItem::Playlist(playlist) => {
                    let cover = pick_thumbnail_url(&playlist.thumbnails, 256)
                        .and_then(|url| shell.player_store.read(cx).cover_path(url))
                        .map(std::path::Path::to_path_buf);
                    let id = playlist.id.clone();
                    let title = playlist.title.clone();
                    let sub = playlist
                        .author
                        .as_ref()
                        .map(|a| a.name.clone())
                        .unwrap_or_else(|| "Playlist".to_owned());
                    cards.push(render_nav_card(
                        "browse-playlist",
                        card_key,
                        title,
                        sub,
                        cover.as_deref(),
                        Route::Playlist(id),
                        cx,
                    ));
                }
                BrowseItem::Artist(artist) => {
                    let cover = pick_thumbnail_url(&artist.thumbnails, 256)
                        .and_then(|url| shell.player_store.read(cx).cover_path(url))
                        .map(std::path::Path::to_path_buf);
                    let id = artist.id.clone();
                    let title = artist.name.clone();
                    let sub = artist
                        .subscribers
                        .clone()
                        .unwrap_or_else(|| "Artist".to_owned());
                    cards.push(render_artist_card(
                        "browse-artist",
                        card_key,
                        title,
                        sub,
                        cover.as_deref(),
                        Route::Artist(id),
                        cx,
                    ));
                }
            }
        }
        let visible_cards: Vec<_> = cards.into_iter().skip(current_offset).take(6).collect();

        h_flex()
            .id(("shelf-carousel", section_idx))
            .w_full()
            .gap_4()
            .pb_2()
            .children(visible_cards)
            .into_any_element()
    };

    let show_carousel_controls = section.items.len() > page_size;
    let can_prev = current_offset > 0;
    let can_next = current_offset < max_offset;

    v_flex()
        .flex_shrink_0()
        .gap_4()
        .child(
            h_flex()
                .w_full()
                .items_end()
                .justify_between()
                .gap_4()
                .child(
                    v_flex()
                        .gap_1()
                        .min_w_0()
                        .when_some(subtitle, |col, sub| {
                            col.child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(ytm.text_secondary)
                                    .child(sub.to_uppercase()),
                            )
                        })
                        .child(
                            div()
                                .text_size(px(30.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(ytm.text_primary)
                                .child(heading),
                        ),
                )
                .when(show_carousel_controls, |hdr| {
                    let prev_key = shelf_key.clone();
                    let next_key = shelf_key.clone();
                    let more_key = shelf_key;
                    let prev_target = current_offset.saturating_sub(step_size);
                    let next_target = current_offset.saturating_add(step_size).min(max_offset);
                    hdr.child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .id(("shelf-more", section_idx))
                                    .h(px(32.0))
                                    .px_3()
                                    .rounded_full()
                                    .border_1()
                                    .border_color(ytm.border_strong)
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(ytm.text_primary)
                                    .flex()
                                    .items_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(ytm.hover))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let target = if can_next { next_target } else { 0 };
                                        this.set_shelf_offset(more_key.clone(), target, cx);
                                    }))
                                    .child(if can_next { "More" } else { "Start" }),
                            )
                            .child(
                                div()
                                    .id(("shelf-prev", section_idx))
                                    .size(px(36.0))
                                    .rounded_full()
                                    .border_1()
                                    .border_color(if can_prev {
                                        ytm.border_strong
                                    } else {
                                        ytm.divider
                                    })
                                    .text_color(if can_prev {
                                        ytm.text_primary
                                    } else {
                                        ytm.text_muted
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(can_prev, |btn| {
                                        btn.cursor_pointer()
                                            .hover(move |s| s.bg(ytm.hover))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.set_shelf_offset(
                                                    prev_key.clone(),
                                                    prev_target,
                                                    cx,
                                                );
                                            }))
                                    })
                                    .child(Icon::new(IconName::ChevronLeft).size_4()),
                            )
                            .child(
                                div()
                                    .id(("shelf-next", section_idx))
                                    .size(px(36.0))
                                    .rounded_full()
                                    .border_1()
                                    .border_color(if can_next {
                                        ytm.border_strong
                                    } else {
                                        ytm.divider
                                    })
                                    .text_color(if can_next {
                                        ytm.text_primary
                                    } else {
                                        ytm.text_muted
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(can_next, |btn| {
                                        btn.cursor_pointer()
                                            .hover(move |s| s.bg(ytm.hover))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.set_shelf_offset(
                                                    next_key.clone(),
                                                    next_target,
                                                    cx,
                                                );
                                            }))
                                    })
                                    .child(Icon::new(IconName::ChevronRight).size_4()),
                            ),
                    )
                }),
        )
        .child(body)
        .into_any_element()
}

/// Renders a borderless 200px YouTube Music media card (album or playlist) navigating to `route`.
pub fn render_nav_card(
    id_prefix: &'static str,
    key: usize,
    title: String,
    subtitle: String,
    cover: Option<&Path>,
    route: Route,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let ytm = ytm_palette(cx.theme());
    v_flex()
        .id((id_prefix, key))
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
        .child(render_card_cover_art(cover, 180.0, false, cx))
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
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
        .into_any_element()
}

/// Renders a circular 200px YouTube Music artist card with centered name and subscriber count.
pub fn render_artist_card(
    id_prefix: &'static str,
    key: usize,
    name: String,
    subtitle: String,
    cover: Option<&Path>,
    route: Route,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let ytm = ytm_palette(cx.theme());
    v_flex()
        .id((id_prefix, key))
        .w(px(200.0))
        .flex_shrink_0()
        .p_2()
        .gap_2()
        .items_center()
        .rounded_lg()
        .cursor_pointer()
        .hover(move |s| s.bg(ytm.hover))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.navigate(route.clone(), cx);
        }))
        .child(render_circle_cover_art(cover, 176.0, cx))
        .child(
            div()
                .w_full()
                .text_center()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(ytm.text_primary)
                .truncate()
                .child(name),
        )
        .child(
            div()
                .w_full()
                .text_center()
                .text_xs()
                .text_color(ytm.text_secondary)
                .truncate()
                .child(subtitle),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pear_core::TrackId;

    #[test]
    fn pick_thumbnail_url_prefers_smallest_matching_width() {
        let thumbs = vec![
            Thumbnail {
                url: "small.jpg".to_owned(),
                width: Some(120),
                height: Some(120),
            },
            Thumbnail {
                url: "med.jpg".to_owned(),
                width: Some(300),
                height: Some(300),
            },
            Thumbnail {
                url: "large.jpg".to_owned(),
                width: Some(600),
                height: Some(600),
            },
        ];
        assert_eq!(pick_thumbnail_url(&thumbs, 256), Some("med.jpg"));
        assert_eq!(pick_thumbnail_url(&thumbs, 800), Some("large.jpg"));
        assert_eq!(pick_thumbnail_url(&[], 256), None);
    }

    #[test]
    fn optional_duration_display_omits_unknown_duration() {
        let mut track = Track::new(TrackId::from("abc123"), "Song");
        assert_eq!(optional_duration_display(&track), None);
        track.duration_ms = Some(185_000);
        assert_eq!(optional_duration_display(&track), Some("3:05".to_owned()));
    }
}
