use std::path::Path;

use gpui_kit::component::{ActiveTheme as _, Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ObjectFit,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, StyledImage as _, div, img,
    px,
};
use pear_core::{AppCommand, Track};

use crate::app::AppShell;

/// Fixed row height in pixels for virtualized `uniform_list` track rows.
pub const QUEUE_ROW_HEIGHT_PX: f32 = 52.0;

/// Renders a rounded cover-art thumbnail from a cached local PNG path, or a styled placeholder.
pub fn render_cover_art(
    path: Option<&Path>,
    size_px: f32,
    cx: &Context<AppShell>,
) -> AnyElement {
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
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let title = track.title.clone();
    let artists = track.artists_display();
    let duration = track.duration_display();

    h_flex()
        .id(("queue-row", index))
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
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(duration),
        )
        .into_any_element()
}
