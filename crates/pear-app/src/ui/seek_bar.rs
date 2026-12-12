use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::{
    App, Bounds, Context, Entity, Hsla, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Role,
    StatefulInteractiveElement as _, Styled as _, Window, canvas, div, hsla, px, relative,
};
use pear_core::{AppCommand, SponsorCategory};

use crate::stores::PlayerStore;
use crate::theme::ytm_palette;

/// Host view capability required to drive interactive scrubbing on the seek bar.
pub trait SeekBarHost: 'static {
    fn player_store(&self) -> &Entity<PlayerStore>;
    fn seek_bar_bounds(&self) -> &Rc<Cell<Bounds<Pixels>>>;
    fn seek_scrub_ms(&self) -> Option<u64>;
    fn set_seek_scrub_ms(&mut self, value: Option<u64>);
    fn dispatch_seek_command(&self, command: AppCommand);
}

/// Converts a pointer X coordinate within `bounds` into a clamped `0.0..=1.0` ratio.
fn pointer_x_to_ratio(pointer_x: Pixels, bounds: Bounds<Pixels>) -> Option<f32> {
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

/// Converts a normalized `0.0..=1.0` ratio into a track position in milliseconds.
#[must_use]
pub fn ratio_to_position_ms(ratio: f32, duration_ms: u64) -> u64 {
    if duration_ms == 0 || !ratio.is_finite() {
        return 0;
    }
    let clamped = f64::from(ratio.clamp(0.0, 1.0));
    ((duration_ms as f64) * clamped).round().clamp(0.0, duration_ms as f64) as u64
}

/// Projects a `[start_ms, end_ms]` interval into `(left_ratio, width_ratio)` within `0.0..=1.0`.
#[must_use]
pub fn interval_to_ratios(start_ms: u64, end_ms: u64, duration_ms: u64) -> Option<(f32, f32)> {
    if duration_ms == 0 || end_ms <= start_ms {
        return None;
    }
    let dur = duration_ms as f64;
    let left = ((start_ms.min(duration_ms) as f64) / dur).clamp(0.0, 1.0);
    let right = ((end_ms.min(duration_ms) as f64) / dur).clamp(0.0, 1.0);
    let width = (right - left).max(0.0);
    if width <= 0.0 {
        return None;
    }
    Some((left as f32, width as f32))
}

/// Distinct timeline marker colors for SponsorBlock segment categories.
#[must_use]
fn sponsor_category_color(category: SponsorCategory) -> Hsla {
    match category {
        SponsorCategory::Sponsor => hsla(134.0 / 360.0, 0.78, 0.44, 0.90),
        SponsorCategory::Intro => hsla(192.0 / 360.0, 0.88, 0.50, 0.90),
        SponsorCategory::Outro => hsla(224.0 / 360.0, 0.82, 0.58, 0.90),
        SponsorCategory::Interaction => hsla(284.0 / 360.0, 0.72, 0.58, 0.90),
        SponsorCategory::SelfPromo => hsla(46.0 / 360.0, 0.92, 0.52, 0.90),
        SponsorCategory::MusicOfftopic => hsla(24.0 / 360.0, 0.92, 0.54, 0.90),
    }
}

/// Updates the active seek scrub preview while dragging across the seek bar or shell window.
pub fn handle_seek_scrub_move<T: SeekBarHost>(
    this: &mut T,
    event: &MouseMoveEvent,
    cx: &mut Context<T>,
) {
    let Some(prev_ms) = this.seek_scrub_ms() else {
        return;
    };
    let (has_track, dur) = {
        let snap = &this.player_store().read(cx).snapshot;
        (snap.current_track.is_some(), snap.duration_ms)
    };
    if !has_track || dur == 0 {
        this.set_seek_scrub_ms(None);
        cx.notify();
        return;
    }
    if event.pressed_button != Some(MouseButton::Left) {
        this.set_seek_scrub_ms(None);
        this.player_store().update(cx, |player, cx| {
            player.snapshot.position_ms = prev_ms;
            cx.notify();
        });
        this.dispatch_seek_command(AppCommand::SeekTo {
            position_ms: prev_ms,
        });
        cx.notify();
        return;
    }
    let bounds = this.seek_bar_bounds().get();
    if let Some(ratio) = pointer_x_to_ratio(event.position.x, bounds) {
        let target_ms = ratio_to_position_ms(ratio, dur);
        if target_ms != prev_ms {
            this.set_seek_scrub_ms(Some(target_ms));
            cx.notify();
        }
    }
}

/// Finalizes an active seek scrub on pointer release inside or outside the seek bar.
pub fn finish_seek_scrub<T: SeekBarHost>(
    this: &mut T,
    event: &MouseUpEvent,
    cx: &mut Context<T>,
) {
    let Some(scrub_ms) = this.seek_scrub_ms() else {
        return;
    };
    this.set_seek_scrub_ms(None);
    let dur = this.player_store().read(cx).snapshot.duration_ms;
    let final_ms = if dur > 0 {
        let bounds = this.seek_bar_bounds().get();
        pointer_x_to_ratio(event.position.x, bounds)
            .map_or(scrub_ms, |ratio| ratio_to_position_ms(ratio, dur))
    } else {
        scrub_ms
    };
    this.player_store().update(cx, |player, cx| {
        player.snapshot.position_ms = final_ms;
        cx.notify();
    });
    this.dispatch_seek_command(AppCommand::SeekTo {
        position_ms: final_ms,
    });
    cx.notify();
}

/// Pixel-accurate interactive seek bar with buffering overlays and SponsorBlock markers
/// (used by the compact Mini-Player window).
pub fn render_seek_bar<T: SeekBarHost>(host: &T, cx: &mut Context<T>) -> impl IntoElement {
    let snap = host.player_store().read(cx).snapshot.clone();
    let has_track = snap.current_track.is_some();
    let duration_ms = snap.duration_ms;
    let display_pos_ms = host.seek_scrub_ms().unwrap_or(snap.position_ms);
    let progress = if duration_ms == 0 {
        0.0
    } else {
        ((display_pos_ms as f64) / (duration_ms as f64)).clamp(0.0, 1.0) as f32
    };
    let is_scrubbing = host.seek_scrub_ms().is_some();
    let bounds_cell = host.seek_bar_bounds().clone();

    let ytm = ytm_palette(cx.theme());
    let buffered_color = ytm.text_muted.opacity(0.45);
    let buffered_segments: Vec<(f32, f32)> = snap
        .buffered
        .iter()
        .filter_map(|range| interval_to_ratios(range.start_ms, range.end_ms, duration_ms))
        .collect();

    let sponsor_markers: Vec<(f32, f32, Hsla)> = snap
        .sponsor_segments
        .iter()
        .filter_map(|seg| {
            let (left, width) = interval_to_ratios(seg.start_ms, seg.end_ms, duration_ms)?;
            Some((left, width, sponsor_category_color(seg.category)))
        })
        .collect();

    let interactive = has_track && duration_ms > 0;

    div()
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|this, event: &MouseUpEvent, _window, cx| {
                finish_seek_scrub(this, event, cx);
            }),
        )
        .id("pb-seek-bar")
        .role(Role::Slider)
        .aria_label("Playback progress")
        .relative()
        .flex_1()
        .h(px(18.0))
        .flex()
        .items_center()
        .when(interactive, |el| el.cursor_pointer())
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                let (has_track, dur) = {
                    let snap = &this.player_store().read(cx).snapshot;
                    (snap.current_track.is_some(), snap.duration_ms)
                };
                if !has_track || dur == 0 {
                    return;
                }
                let bounds = this.seek_bar_bounds().get();
                if let Some(ratio) = pointer_x_to_ratio(event.position.x, bounds) {
                    let target_ms = ratio_to_position_ms(ratio, dur);
                    this.set_seek_scrub_ms(Some(target_ms));
                    cx.notify();
                }
            }),
        )
        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
            handle_seek_scrub_move(this, event, cx);
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, event: &MouseUpEvent, _window, cx| {
                finish_seek_scrub(this, event, cx);
            }),
        )
        // Invisible layout probe capturing the exact screen bounds for pointer-to-time math.
        .child(
            div().absolute().inset_0().child(
                canvas(
                    move |bounds: Bounds<Pixels>, _window: &mut Window, _cx: &mut App| {
                        bounds_cell.set(bounds);
                    },
                    |_, _, _, _| {},
                )
                .size_full(),
            ),
        )
        // Visible 6px track with buffered ranges, progress fill, and SponsorBlock markers.
        .child(
            div()
                .relative()
                .w_full()
                .h(px(6.0))
                .rounded_full()
                .bg(ytm.hover_strong)
                .overflow_hidden()
                .children(buffered_segments.into_iter().map(move |(left, width)| {
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(relative(left))
                        .w(relative(width))
                        .bg(buffered_color)
                }))
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left_0()
                        .w(relative(progress))
                        .rounded_full()
                        .bg(cx.theme().primary),
                )
                .children(sponsor_markers.into_iter().map(|(left, width, color)| {
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(relative(left))
                        .w(relative(width))
                        .bg(color)
                })),
        )
        // Scrub thumb indicator positioned at the active playback/scrub point.
        .when(interactive, |el| {
            let thumb_size = if is_scrubbing { 12.0 } else { 10.0 };
            let half = thumb_size / 2.0;
            el.child(
                div()
                    .absolute()
                    .left(relative(progress))
                    .ml(px(-half))
                    .size(px(thumb_size))
                    .rounded_full()
                    .bg(cx.theme().primary)
                    .border_1()
                    .border_color(ytm.canvas),
            )
        })
}

/// Edge-to-edge YouTube Music progress bar placed flush along the top of the 72px player bar.
///
/// Renders a 2px idle track (expanding to 4px on hover or active scrubbing) with exact YTM
/// container/buffered alphas, active theme accent fill (`#FF0033` by default), SponsorBlock
/// markers, and a circular scrub thumb.
pub fn render_ytm_top_seek_bar<T: SeekBarHost>(host: &T, cx: &mut Context<T>) -> impl IntoElement {
    let snap = host.player_store().read(cx).snapshot.clone();
    let has_track = snap.current_track.is_some();
    let duration_ms = snap.duration_ms;
    let display_pos_ms = host.seek_scrub_ms().unwrap_or(snap.position_ms);
    let progress = if duration_ms == 0 {
        0.0
    } else {
        ((display_pos_ms as f64) / (duration_ms as f64)).clamp(0.0, 1.0) as f32
    };
    let is_scrubbing = host.seek_scrub_ms().is_some();
    let bounds_cell = host.seek_bar_bounds().clone();

    let is_dark = cx.theme().mode.is_dark();
    let track_bg = if is_dark {
        hsla(0.0, 0.0, 1.0, 0.20)
    } else {
        hsla(0.0, 0.0, 0.0, 0.15)
    };
    let buffered_color = if is_dark {
        hsla(0.0, 0.0, 1.0, 0.50)
    } else {
        hsla(0.0, 0.0, 0.0, 0.30)
    };
    let buffered_segments: Vec<(f32, f32)> = snap
        .buffered
        .iter()
        .filter_map(|range| interval_to_ratios(range.start_ms, range.end_ms, duration_ms))
        .collect();

    let sponsor_markers: Vec<(f32, f32, Hsla)> = snap
        .sponsor_segments
        .iter()
        .filter_map(|seg| {
            let (left, width) = interval_to_ratios(seg.start_ms, seg.end_ms, duration_ms)?;
            Some((left, width, sponsor_category_color(seg.category)))
        })
        .collect();

    let interactive = has_track && duration_ms > 0;
    let bar_height = if is_scrubbing { 4.0 } else { 2.0 };
    let accent = cx.theme().primary;

    div()
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|this, event: &MouseUpEvent, _window, cx| {
                finish_seek_scrub(this, event, cx);
            }),
        )
        .id("pb-seek-bar")
        .role(Role::Slider)
        .aria_label("Playback progress")
        .relative()
        .w_full()
        .h(px(8.0))
        .flex_shrink_0()
        .flex()
        .items_start()
        .when(interactive, |el| el.cursor_pointer())
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                let (has_track, dur) = {
                    let snap = &this.player_store().read(cx).snapshot;
                    (snap.current_track.is_some(), snap.duration_ms)
                };
                if !has_track || dur == 0 {
                    return;
                }
                let bounds = this.seek_bar_bounds().get();
                if let Some(ratio) = pointer_x_to_ratio(event.position.x, bounds) {
                    let target_ms = ratio_to_position_ms(ratio, dur);
                    this.set_seek_scrub_ms(Some(target_ms));
                    cx.notify();
                }
            }),
        )
        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
            handle_seek_scrub_move(this, event, cx);
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, event: &MouseUpEvent, _window, cx| {
                finish_seek_scrub(this, event, cx);
            }),
        )
        .child(
            div().absolute().inset_0().child(
                canvas(
                    move |bounds: Bounds<Pixels>, _window: &mut Window, _cx: &mut App| {
                        bounds_cell.set(bounds);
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
                .h(px(bar_height))
                .hover(|s| s.h(px(4.0)))
                .bg(track_bg)
                .overflow_hidden()
                .children(buffered_segments.into_iter().map(move |(left, width)| {
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(relative(left))
                        .w(relative(width))
                        .bg(buffered_color)
                }))
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left_0()
                        .w(relative(progress))
                        .bg(accent),
                )
                .children(sponsor_markers.into_iter().map(|(left, width, color)| {
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(relative(left))
                        .w(relative(width))
                        .bg(color)
                })),
        )
        .when(interactive, |el| {
            let thumb_size = if is_scrubbing { 12.0 } else { 8.0 };
            let half = thumb_size / 2.0;
            el.child(
                div()
                    .absolute()
                    .top_0()
                    .left(relative(progress))
                    .ml(px(-half))
                    .size(px(thumb_size))
                    .rounded_full()
                    .bg(accent)
                    .hover(|s| s.size(px(12.0)).ml(px(-6.0))),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ratio_to_position_ms_clamps_and_handles_zero_duration() {
        assert_eq!(ratio_to_position_ms(0.5, 0), 0);
        assert_eq!(ratio_to_position_ms(0.0, 200_000), 0);
        assert_eq!(ratio_to_position_ms(0.25, 200_000), 50_000);
        assert_eq!(ratio_to_position_ms(1.5, 200_000), 200_000);
        assert_eq!(ratio_to_position_ms(-0.2, 200_000), 0);
        assert_eq!(ratio_to_position_ms(f32::NAN, 200_000), 0);
    }

    #[test]
    fn interval_to_ratios_projects_valid_ranges() {
        assert_eq!(interval_to_ratios(0, 10_000, 0), None);
        assert_eq!(interval_to_ratios(20_000, 10_000, 100_000), None);

        let result = interval_to_ratios(25_000, 75_000, 100_000);
        assert!(result.is_some());
        if let Some((left, width)) = result {
            assert!((left - 0.25).abs() < 1e-6);
            assert!((width - 0.50).abs() < 1e-6);
        }
    }
}
