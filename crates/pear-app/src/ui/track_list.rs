use std::path::Path;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, FontWeight, InteractiveElement as _, IntoElement,
    ObjectFit, ParentElement as _, Render, Role, StatefulInteractiveElement as _, Styled as _,
    StyledImage as _, Window, div, img, px,
};
use pear_core::{AppCommand, BrowseItem, BrowseSection, Thumbnail, Track};

use crate::app::AppShell;
use crate::ui::right_panel::RightPanelView;
use crate::router::Route;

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
        div()
            .px_3()
            .py_1()
            .rounded_md()
            .bg(cx.theme().secondary)
            .border_1()
            .border_color(cx.theme().primary)
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(cx.theme().foreground)
            .child(format!("Move: {}", self.title))
    }
}

/// Fixed row height in pixels for virtualized `uniform_list` track rows.
pub const QUEUE_ROW_HEIGHT_PX: f32 = 52.0;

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

/// Renders a rounded cover-art thumbnail from a cached local PNG path, or a styled placeholder.
pub fn render_cover_art(path: Option<&Path>, size_px: f32, cx: &App) -> AnyElement {
    let container = div()
        .size(px(size_px))
        .flex_shrink_0()
        .rounded_md()
        .overflow_hidden()
        .bg(cx.theme().secondary)
        .border_1()
        .border_color(cx.theme().border)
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
    let title = track.title.clone();
    let artists = track.artists_display();
    let duration = track.duration_display();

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
        .gap_2()
        .px_2()
        .rounded_md()
        .cursor_pointer()
        .when(is_current, |row| row.bg(cx.theme().secondary))
        .hover(|s| s.bg(cx.theme().muted))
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
                .gap_2()
                .child(
                    div()
                        .w(px(20.0))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(if is_current {
                            cx.theme().primary
                        } else {
                            cx.theme().muted_foreground
                        })
                        .child(if is_current {
                            ">".to_owned()
                        } else {
                            format!("{}", index + 1)
                        }),
                )
                .child(render_cover_art(cover_path, 36.0, cx))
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
                                    FontWeight::NORMAL
                                })
                                .text_color(if is_current {
                                    cx.theme().primary
                                } else {
                                    cx.theme().foreground
                                })
                                .truncate()
                                .child(title),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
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
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(duration),
                )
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

/// Renders a fixed-height catalog track row suitable for `uniform_list` virtualization.
pub fn render_track_row(
    id_prefix: &'static str,
    index: usize,
    track: &Track,
    cover_path: Option<&Path>,
    is_playing_track: bool,
    on_activate: impl Fn(&mut AppShell, &mut Context<AppShell>) + 'static,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let title = track.title.clone();
    let artists = track.artists_display();
    let album = track
        .album
        .as_ref()
        .map(|a| a.title.clone())
        .unwrap_or_default();
    let duration = track.duration_display();

    h_flex()
        .id((id_prefix, index))
        .w_full()
        .h(px(QUEUE_ROW_HEIGHT_PX))
        .items_center()
        .justify_between()
        .gap_3()
        .px_3()
        .rounded_md()
        .bg(if is_playing_track {
            cx.theme().secondary
        } else {
            cx.theme().sidebar
        })
        .border_1()
        .border_color(if is_playing_track {
            cx.theme().primary
        } else {
            cx.theme().border
        })
        .cursor_pointer()
        .hover(|s| s.border_color(cx.theme().primary))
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
                            cx.theme().muted_foreground
                        })
                        .child(if is_playing_track {
                            ">".to_owned()
                        } else {
                            format!("{}", index + 1)
                        }),
                )
                .child(render_cover_art(cover_path, 36.0, cx))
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
                                    cx.theme().foreground
                                })
                                .truncate()
                                .child(title),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .truncate()
                                .child(artists),
                        ),
                ),
        )
        .when(!album.is_empty(), |row| {
            row.child(
                div()
                    .w(px(180.0))
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .truncate()
                    .child(album),
            )
        })
        .child(
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(duration),
        )
        .into_any_element()
}

/// Renders a [`BrowseSection`] shelf of clickable albums, playlists, artists, and tracks.
pub fn render_browse_section(
    section_idx: usize,
    section: &BrowseSection,
    shell: &AppShell,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let section_tracks: Vec<Track> = section
        .items
        .iter()
        .filter_map(|item| match item {
            BrowseItem::Track(t) => Some(t.clone()),
            _ => None,
        })
        .collect();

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
                let subtitle = track.artists_display();
                cards.push(
                    v_flex()
                        .id(("browse-track", card_key))
                        .w(px(184.0))
                        .p_3()
                        .gap_2()
                        .rounded_lg()
                        .bg(cx.theme().sidebar)
                        .border_1()
                        .border_color(cx.theme().border)
                        .cursor_pointer()
                        .hover(|s| s.border_color(cx.theme().primary))
                        .on_click(cx.listener(move |this, _, _, _| {
                            this.dispatch(AppCommand::PlayTracks {
                                tracks: tracks_ctx.clone(),
                                start_index: start_idx,
                            });
                        }))
                        .child(render_cover_art(cover.as_deref(), 158.0, cx))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .child(title),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .truncate()
                                .child(subtitle),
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
                cards.push(render_nav_card(
                    "browse-album",
                    card_key,
                    title,
                    subtitle,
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
                let subtitle = playlist
                    .author
                    .as_ref()
                    .map(|a| a.name.clone())
                    .unwrap_or_else(|| "Playlist".to_owned());
                cards.push(render_nav_card(
                    "browse-playlist",
                    card_key,
                    title,
                    subtitle,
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
                let subtitle = artist
                    .subscribers
                    .clone()
                    .unwrap_or_else(|| "Artist".to_owned());
                cards.push(render_nav_card(
                    "browse-artist",
                    card_key,
                    title,
                    subtitle,
                    cover.as_deref(),
                    Route::Artist(id),
                    cx,
                ));
            }
        }
    }

    let heading = section.title.clone();
    let subtitle = section.subtitle.clone();
    v_flex()
        .flex_shrink_0()
        .gap_3()
        .child(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(heading),
                )
                .when_some(subtitle, |col, sub| {
                    col.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(sub),
                    )
                }),
        )
        .child(h_flex().flex_wrap().gap_3().children(cards))
        .into_any_element()
}

/// Renders a clickable catalog card (album, playlist, or artist) navigating to `route`.
pub fn render_nav_card(
    id_prefix: &'static str,
    key: usize,
    title: String,
    subtitle: String,
    cover: Option<&Path>,
    route: Route,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    v_flex()
        .id((id_prefix, key))
        .w(px(184.0))
        .p_3()
        .gap_2()
        .rounded_lg()
        .bg(cx.theme().sidebar)
        .border_1()
        .border_color(cx.theme().border)
        .cursor_pointer()
        .hover(|s| s.border_color(cx.theme().primary))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.navigate(route.clone(), cx);
        }))
        .child(render_cover_art(cover, 158.0, cx))
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .truncate()
                .child(title),
        )
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .truncate()
                .child(subtitle),
        )
        .into_any_element()
}
