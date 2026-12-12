use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _, h_flex,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Bounds, Context, Entity, FontWeight, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Render, Role,
    StatefulInteractiveElement as _, Styled as _, Subscription, TestSupportExt as _, WeakEntity,
    Window, canvas, div, px, relative,
};
use pear_core::{
    AppCommand, EventBus, LikeStatus, PlaybackStatus, RepeatMode, TrackId, format_duration,
};
use pear_plugins::{format_playback_speed, next_playback_speed};
use serde_json::json;
use tracing::error;

use crate::app::{AppShell, RightPanelTab};
use crate::stores::PlayerStore;
use crate::theme::ytm_palette;
use crate::ui::seek_bar::{self, SeekBarHost};
use crate::ui::track_list;

/// Standalone bottom player bar entity observing [`PlayerStore`] directly so high-frequency
/// playback position and visualizer ticks repaint only the bar instead of the full [`AppShell`].
pub struct PlayerBarView {
    bus: EventBus,
    player_store: Entity<PlayerStore>,
    shell: WeakEntity<AppShell>,
    seek_bar_bounds: Rc<Cell<Bounds<Pixels>>>,
    seek_scrub_ms: Option<u64>,
    volume_bar_bounds: Rc<Cell<Bounds<Pixels>>>,
    volume_scrub: Option<f32>,
    last_track_id: Option<TrackId>,
    #[cfg(test)]
    pub notify_count: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    _subscriptions: Vec<Subscription>,
}

impl PlayerBarView {
    pub fn new(
        bus: EventBus,
        player_store: Entity<PlayerStore>,
        shell: WeakEntity<AppShell>,
        cx: &mut Context<Self>,
    ) -> Self {
        let player_obs = cx.observe(&player_store, |this, player_entity, cx| {
            let current_id = player_entity
                .read(cx)
                .snapshot
                .current_track
                .as_ref()
                .map(|t| t.id.clone());
            if current_id != this.last_track_id {
                this.last_track_id = current_id;
                this.seek_scrub_ms = None;
            }
            #[cfg(test)]
            this.notify_count
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            cx.notify();
        });
        Self {
            bus,
            player_store,
            shell,
            seek_bar_bounds: Rc::new(Cell::new(Bounds::default())),
            seek_scrub_ms: None,
            volume_bar_bounds: Rc::new(Cell::new(Bounds::default())),
            volume_scrub: None,
            last_track_id: None,
            #[cfg(test)]
            notify_count: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            _subscriptions: vec![player_obs],
        }
    }

    #[must_use]
    pub fn is_scrubbing(&self) -> bool {
        self.seek_scrub_ms.is_some()
    }

    pub fn dispatch(&self, command: AppCommand) {
        if let Err(err) = self.bus.send_command(command) {
            error!(%err, "failed to send command from PlayerBarView");
        }
    }
}

impl SeekBarHost for PlayerBarView {
    fn player_store(&self) -> &Entity<PlayerStore> {
        &self.player_store
    }

    fn seek_bar_bounds(&self) -> &Rc<Cell<Bounds<Pixels>>> {
        &self.seek_bar_bounds
    }

    fn seek_scrub_ms(&self) -> Option<u64> {
        self.seek_scrub_ms
    }

    fn set_seek_scrub_ms(&mut self, value: Option<u64>) {
        self.seek_scrub_ms = value;
    }

    fn dispatch_seek_command(&self, command: AppCommand) {
        self.dispatch(command);
    }
}

impl Render for PlayerBarView {
    #[inline(never)]
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ytm = ytm_palette(cx.theme());
        let (snap, cover_path, visualizer_bars) = {
            let player = self.player_store.read(cx);
            let snap = player.snapshot.clone();
            let cover_path = snap
                .current_track
                .as_ref()
                .and_then(|t| t.best_thumbnail(256))
                .and_then(|thumb| player.cover_path(&thumb.url))
                .map(std::path::Path::to_path_buf);
            (snap, cover_path, player.visualizer_bars.clone())
        };
        let (
            downloader_enabled,
            visualizer_enabled,
            speed_enabled,
            configured_speed,
            right_panel_open,
            right_panel_tab,
            mini_player_mode,
            watch_page_open,
        ) = self
            .shell
            .upgrade()
            .map(|shell_entity| {
                let shell = shell_entity.read(cx);
                let configured_speed = shell
                    .plugin_settings("playback-speed")
                    .map(|s| s.get_f64("speed", 1.0) as f32);
                (
                    shell.is_plugin_enabled("downloader"),
                    shell.is_plugin_enabled("audio-visualizer"),
                    shell.is_plugin_enabled("playback-speed"),
                    configured_speed,
                    shell.right_panel_open,
                    shell.right_panel_tab,
                    shell.mini_player_mode,
                    shell.watch_page_open,
                )
            })
            .unwrap_or((
                false,
                false,
                false,
                None,
                false,
                RightPanelTab::Queue,
                false,
                false,
            ));

        let has_track = snap.current_track.is_some();
        let title = snap
            .current_track
            .as_ref()
            .map_or_else(|| "Nothing Playing".to_owned(), |t| t.title.clone());
        let subtitle = match snap.status {
            PlaybackStatus::Buffering => "Buffering...".to_owned(),
            PlaybackStatus::Error => snap
                .error_message
                .clone()
                .unwrap_or_else(|| "Playback error".to_owned()),
            _ => snap.current_track.as_ref().map_or_else(
                || "Select a song to start listening".to_owned(),
                |t| {
                    let artists = t.artists_display();
                    match t.album.as_ref().filter(|a| !a.title.is_empty()) {
                        Some(album) => format!("{artists} - {}", album.title),
                        None => artists,
                    }
                },
            ),
        };
        let current_track = snap.current_track.clone();
        let track_id = current_track.as_ref().map(|t| t.id.clone());
        let like_status = snap
            .current_track
            .as_ref()
            .map_or(LikeStatus::Indifferent, |t| t.like_status);

        let play_icon = if snap.is_playing() {
            IconName::Pause
        } else {
            IconName::Play
        };
        let display_pos_ms = self.seek_scrub_ms.unwrap_or(snap.position_ms);
        let time_label = format_player_time(display_pos_ms, snap.duration_ms, has_track);
        let repeat_active = !matches!(snap.repeat_mode, RepeatMode::Off);
        let repeat_tooltip = match snap.repeat_mode {
            RepeatMode::Off => "Repeat: Off",
            RepeatMode::All => "Repeat: All",
            RepeatMode::One => "Repeat: One",
        };

        let effective_vol = self.volume_scrub.unwrap_or_else(|| snap.effective_volume()).clamp(0.0, 1.0);
        let vol_percent = (effective_vol * 100.0).round() as u8;
        let volume_bounds_cell = self.volume_bar_bounds.clone();
        let position_ms = snap.position_ms;
        let show_viz = visualizer_enabled && !visualizer_bars.is_empty();
        let current_speed = configured_speed.unwrap_or(snap.playback_speed);

        // Exact 72px YouTube Music bottom player bar (12px centered seek bar + 60px controls).
        v_flex()
            .id("player-bar")
            .test_support()
            .role(Role::Toolbar)
            .aria_label("Playback controls")
            .w_full()
            .h(px(72.0))
            .flex_shrink_0()
            .bg(ytm.player_bar)
            .child(seek_bar::render_ytm_top_seek_bar(self, cx))
            .child(
                h_flex()
                    .id("pb-controls-row")
                    .h(px(60.0))
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .px_4()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let _ = this.shell.update(cx, |shell, cx| {
                            shell.toggle_watch_page_from_bar(cx);
                        });
                        cx.notify();
                    }))
                    // Start zone (YTM): Prev, prominent 40x40 Play/Pause, Next, elapsed / total.
                    .child({
                        let mut left = h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_1()
                            .child(
                                Button::new("pb-prev")
                                    .ghost()
                                    .small()
                                    .icon(IconName::ArrowLeft)
                                    .disabled(!snap.can_go_previous() && position_ms <= 3_000)
                                    .tooltip("Previous Track")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.dispatch(AppCommand::PreviousTrack);
                                    })),
                            )
                            .child(
                                div()
                                    .id("pb-play-pause")
                                    .role(Role::Button)
                                    .aria_label(if snap.is_playing() { "Pause" } else { "Play" })
                                    .size(px(40.0))
                                    .rounded_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(if has_track {
                                        ytm.text_primary
                                    } else {
                                        ytm.text_muted
                                    })
                                    .when(has_track, |el| {
                                        el.cursor_pointer()
                                            .hover(move |s| s.bg(ytm.hover))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.dispatch(AppCommand::TogglePlayPause);
                                            }))
                                    })
                                    .child(Icon::new(play_icon).size_6()),
                            )
                            .child(
                                Button::new("pb-next")
                                    .ghost()
                                    .small()
                                    .icon(IconName::ArrowRight)
                                    .disabled(!snap.can_go_next())
                                    .tooltip("Next Track")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.dispatch(AppCommand::NextTrack);
                                    })),
                            )
                            .child(
                                div()
                                    .pl_2()
                                    .pr_2()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(ytm.text_secondary)
                                    .child(time_label),
                            );

                        if show_viz {
                            left = left.child(
                                h_flex()
                                    .w(px(48.0))
                                    .h(px(18.0))
                                    .ml_1()
                                    .items_end()
                                    .gap(px(2.0))
                                    .children(visualizer_bars.iter().take(12).copied().map(
                                        |level| {
                                            let h = 2.0 + level.clamp(0.0, 1.0) * 16.0;
                                            div()
                                                .flex_1()
                                                .h(px(h))
                                                .rounded_sm()
                                                .bg(cx.theme().primary)
                                        },
                                    )),
                            );
                        }
                        left
                    })
                    // Middle zone (YTM): 40x40 cover art, title/artist, Dislike/Like, Save.
                    .child({
                        let mut center = h_flex()
                            .flex_1()
                            .min_w_0()
                            .max_w(px(560.0))
                            .items_center()
                            .justify_center()
                            .gap_3()
                            .cursor_pointer()
                            .child(track_list::render_cover_art(cover_path.as_deref(), 40.0, cx))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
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
                                    ),
                            )
                            .child({
                                let id_opt = track_id.clone();
                                let disliked = matches!(like_status, LikeStatus::Dislike);
                                Button::new("pb-dislike")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ThumbsDown)
                                    .disabled(!has_track)
                                    .selected(disliked)
                                    .toggled(disliked)
                                    .tooltip("Dislike")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        if let Some(id) = id_opt.clone() {
                                            let next = if disliked {
                                                LikeStatus::Indifferent
                                            } else {
                                                LikeStatus::Dislike
                                            };
                                            this.dispatch(AppCommand::SetLikeStatus {
                                                track_id: id,
                                                status: next,
                                            });
                                        }
                                    }))
                            })
                            .child({
                                let id_opt = track_id;
                                let liked = matches!(like_status, LikeStatus::Like);
                                Button::new("pb-like")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ThumbsUp)
                                    .disabled(!has_track)
                                    .selected(liked)
                                    .toggled(liked)
                                    .tooltip("Like")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        if let Some(id) = id_opt.clone() {
                                            let next = if liked {
                                                LikeStatus::Indifferent
                                            } else {
                                                LikeStatus::Like
                                            };
                                            this.dispatch(AppCommand::SetLikeStatus {
                                                track_id: id,
                                                status: next,
                                            });
                                        }
                                    }))
                            });

                        if downloader_enabled {
                            let track_opt = current_track;
                            center = center.child(
                                Button::new("pb-download")
                                    .ghost()
                                    .xsmall()
                                    .label("Save")
                                    .disabled(!has_track)
                                    .tooltip("Download Track")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        if let Some(track) = track_opt.clone() {
                                            this.dispatch(AppCommand::RequestDownload(track));
                                        }
                                    })),
                            );
                        }
                        center
                    })
                    // End zone (YTM): speed, compact volume pill, Repeat, Shuffle, panel tabs, mini-player.
                    .child({
                        let mut right = h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .justify_end()
                            .gap_1();

                        if speed_enabled {
                            let speed_label = format_playback_speed(current_speed);
                            let next_speed = next_playback_speed(current_speed);
                            right = right.child(
                                Button::new("pb-speed-cycle")
                                    .ghost()
                                    .xsmall()
                                    .label(speed_label)
                                    .selected((current_speed - 1.0).abs() > 0.01)
                                    .toggled((current_speed - 1.0).abs() > 0.01)
                                    .tooltip("Cycle Playback Speed")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.dispatch(AppCommand::UpdatePluginSetting {
                                            plugin_id: "playback-speed".to_owned(),
                                            key: "speed".to_owned(),
                                            value: json!(f64::from(next_speed)),
                                        });
                                    })),
                            );
                        }

                        right
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .pr_1()
                                    .child(
                                        div()
                                            .id("pb-vol-slider")
                                            .role(Role::Slider)
                                            .aria_label("Volume")
                                            .relative()
                                            .w(px(96.0))
                                            .h(px(28.0))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .cursor_pointer()
                                            .on_click(cx.listener(|_, _, _, cx| {
                                                cx.stop_propagation();
                                            }))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                                                    cx.stop_propagation();
                                                    let bounds = this.volume_bar_bounds.get();
                                                    if let Some(ratio) =
                                                        volume_pointer_ratio(event.position.x, bounds)
                                                    {
                                                        this.volume_scrub = Some(ratio);
                                                        this.dispatch(AppCommand::SetVolume(ratio));
                                                        cx.notify();
                                                    }
                                                }),
                                            )
                                            .on_mouse_move(cx.listener(
                                                |this, event: &MouseMoveEvent, _, cx| {
                                                    if this.volume_scrub.is_none() {
                                                        return;
                                                    }
                                                    if event.pressed_button != Some(MouseButton::Left)
                                                    {
                                                        this.volume_scrub = None;
                                                        cx.notify();
                                                        return;
                                                    }
                                                    let bounds = this.volume_bar_bounds.get();
                                                    if let Some(ratio) =
                                                        volume_pointer_ratio(event.position.x, bounds)
                                                    {
                                                        this.volume_scrub = Some(ratio);
                                                        this.dispatch(AppCommand::SetVolume(ratio));
                                                        cx.notify();
                                                    }
                                                },
                                            ))
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(|this, event: &MouseUpEvent, _, cx| {
                                                    if this.volume_scrub.is_none() {
                                                        return;
                                                    }
                                                    this.volume_scrub = None;
                                                    let bounds = this.volume_bar_bounds.get();
                                                    if let Some(ratio) =
                                                        volume_pointer_ratio(event.position.x, bounds)
                                                    {
                                                        this.dispatch(AppCommand::SetVolume(ratio));
                                                    }
                                                    cx.notify();
                                                }),
                                            )
                                            .on_mouse_up_out(
                                                MouseButton::Left,
                                                cx.listener(|this, event: &MouseUpEvent, _, cx| {
                                                    if this.volume_scrub.is_none() {
                                                        return;
                                                    }
                                                    this.volume_scrub = None;
                                                    let bounds = this.volume_bar_bounds.get();
                                                    if let Some(ratio) =
                                                        volume_pointer_ratio(event.position.x, bounds)
                                                    {
                                                        this.dispatch(AppCommand::SetVolume(ratio));
                                                    }
                                                    cx.notify();
                                                }),
                                            )
                                            .child(
                                                div().absolute().inset_0().child(
                                                    canvas(
                                                        move |bounds: Bounds<Pixels>,
                                                              _window: &mut Window,
                                                              _cx: &mut App| {
                                                            volume_bounds_cell.set(bounds);
                                                        },
                                                        |_, _, _, _| {},
                                                    )
                                                    .size_full(),
                                                ),
                                            )
                                            .child(
                                                div()
                                                    .relative()
                                                    .w_full()
                                                    .h(px(2.0))
                                                    .rounded_full()
                                                    .bg(ytm.hover_strong)
                                                    .child(
                                                        div()
                                                            .absolute()
                                                            .top_0()
                                                            .bottom_0()
                                                            .left_0()
                                                            .w(relative(effective_vol))
                                                            .rounded_full()
                                                            .bg(ytm.text_primary),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .absolute()
                                                    .left(relative(effective_vol))
                                                    .ml(px(-6.0))
                                                    .size(px(12.0))
                                                    .rounded_full()
                                                    .bg(ytm.text_primary),
                                            ),
                                    )
                                    .child(
                                        Button::new("pb-mute")
                                            .ghost()
                                            .xsmall()
                                            .label(if snap.muted {
                                                "Muted".to_owned()
                                            } else {
                                                format!("{vol_percent}%")
                                            })
                                            .selected(snap.muted)
                                            .toggled(snap.muted)
                                            .tooltip("Toggle Mute")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.dispatch(AppCommand::ToggleMute);
                                            })),
                                    ),
                            )
                            .child({
                                let mut btn = Button::new("pb-repeat")
                                    .ghost()
                                    .small()
                                    .icon(IconName::RotateCw)
                                    .selected(repeat_active)
                                    .toggled(repeat_active)
                                    .tooltip(repeat_tooltip)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.dispatch(AppCommand::CycleRepeatMode);
                                    }));
                                if matches!(snap.repeat_mode, RepeatMode::One) {
                                    btn = btn.label("1");
                                }
                                btn
                            })
                            .child(
                                Button::new("pb-shuffle")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Replace)
                                    .selected(snap.shuffled)
                                    .toggled(snap.shuffled)
                                    .tooltip("Shuffle")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.dispatch(AppCommand::ToggleShuffle);
                                    })),
                            )
                            .child(div().w(px(1.0)).h(px(20.0)).mx_1().bg(ytm.divider))
                            .child({
                                let active =
                                    right_panel_open && right_panel_tab == RightPanelTab::Queue;
                                Button::new("pb-toggle-queue")
                                    .ghost()
                                    .small()
                                    .icon(IconName::GalleryVerticalEnd)
                                    .selected(active)
                                    .toggled(active)
                                    .tooltip("Up Next")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        let _ = this.shell.update(cx, |shell, cx| {
                                            shell.toggle_right_panel_tab_from_bar(
                                                RightPanelTab::Queue,
                                                cx,
                                            );
                                        });
                                        cx.notify();
                                    }))
                            })
                            .child({
                                let active =
                                    right_panel_open && right_panel_tab == RightPanelTab::Lyrics;
                                Button::new("pb-toggle-lyrics")
                                    .ghost()
                                    .small()
                                    .icon(IconName::FileText)
                                    .selected(active)
                                    .toggled(active)
                                    .tooltip("Lyrics")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        let _ = this.shell.update(cx, |shell, cx| {
                                            shell.toggle_right_panel_tab_from_bar(
                                                RightPanelTab::Lyrics,
                                                cx,
                                            );
                                        });
                                        cx.notify();
                                    }))
                            })
                            .child({
                                let active =
                                    right_panel_open && right_panel_tab == RightPanelTab::Related;
                                Button::new("pb-toggle-related")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Star)
                                    .selected(active)
                                    .toggled(active)
                                    .tooltip("Related")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        let _ = this.shell.update(cx, |shell, cx| {
                                            shell.toggle_right_panel_tab_from_bar(
                                                RightPanelTab::Related,
                                                cx,
                                            );
                                        });
                                        cx.notify();
                                    }))
                            })
                            .child(
                                Button::new("pb-toggle-mini")
                                    .ghost()
                                    .small()
                                    .icon(IconName::PanelBottom)
                                    .selected(mini_player_mode)
                                    .toggled(mini_player_mode)
                                    .tooltip("Mini-Player (Ctrl+Shift+P)")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        let _ = this.shell.update(cx, |shell, cx| {
                                            shell.toggle_mini_player_mode_from_bar(cx);
                                        });
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("pb-toggle-watch")
                                    .ghost()
                                    .small()
                                    .label(if watch_page_open { "v" } else { "^" })
                                    .selected(watch_page_open)
                                    .toggled(watch_page_open)
                                    .tooltip(if watch_page_open {
                                        "Close Player Page"
                                    } else {
                                        "Open Player Page"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        let _ = this.shell.update(cx, |shell, cx| {
                                            shell.toggle_watch_page_from_bar(cx);
                                        });
                                        cx.notify();
                                    })),
                            )
                    }),
            )
    }
}

/// Maps a pointer X coordinate within the volume slider bounds into a clamped `0.0..=1.0` volume.
#[must_use]
fn volume_pointer_ratio(pointer_x: Pixels, bounds: Bounds<Pixels>) -> Option<f32> {
    let width = bounds.size.width;
    if width <= px(0.0) {
        return None;
    }
    let ratio = (pointer_x - bounds.origin.x) / width;
    if !ratio.is_finite() {
        return None;
    }
    Some(ratio.clamp(0.0, 1.0))
}

/// Formats the player bar timestamp, omitting `/ 0:00` when a live track has unknown duration.
#[must_use]
fn format_player_time(position_ms: u64, duration_ms: u64, has_track: bool) -> String {
    let elapsed = format_duration(Duration::from_millis(position_ms));
    if duration_ms > 0 {
        let total = format_duration(Duration::from_millis(duration_ms));
        format!("{elapsed} / {total}")
    } else if has_track {
        elapsed
    } else {
        "0:00 / 0:00".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_player_time_omits_zero_total_when_track_active() {
        assert_eq!(format_player_time(29_000, 0, true), "0:29");
        assert_eq!(format_player_time(29_000, 185_000, true), "0:29 / 3:05");
        assert_eq!(format_player_time(0, 0, false), "0:00 / 0:00");
    }

    #[test]
    fn volume_pointer_ratio_clamps_to_unit_interval() {
        let bounds = Bounds {
            origin: gpui_kit::point(px(100.0), px(0.0)),
            size: gpui_kit::size(px(100.0), px(20.0)),
        };
        assert_eq!(volume_pointer_ratio(px(50.0), bounds), Some(0.0));
        assert_eq!(volume_pointer_ratio(px(150.0), bounds), Some(0.5));
        assert_eq!(volume_pointer_ratio(px(260.0), bounds), Some(1.0));
    }
}
