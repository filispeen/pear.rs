use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div,
};
use pear_core::{AppCommand, LikeStatus};

use crate::app::{AppShell, LibraryTab};

/// Екран Library із вкладками Playlists / Liked Songs / Albums / Artists / History.
pub fn render_library(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    let active_tab = shell.library_tab;
    let liked_entries: Vec<(usize, String, String, String)> = shell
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
            (
                idx,
                entry.track.title.clone(),
                entry.track.artists_display(),
                entry.track.duration_display(),
            )
        })
        .collect();

    v_flex()
        .id("page-library-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .p_6()
        .gap_5()
        .child(
            div()
                .text_2xl()
                .font_weight(FontWeight::BOLD)
                .child("Library"),
        )
        .child(
            h_flex().gap_2().children(LibraryTab::all().iter().copied().enumerate().map(|(idx, tab)| {
                let selected = active_tab == tab;
                Button::new(("lib-tab", idx))
                    .outline()
                    .small()
                    .label(tab.label())
                    .selected(selected)
                    .toggled(selected)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.library_tab = tab;
                        cx.notify();
                    }))
            })),
        )
        .child(match active_tab {
            LibraryTab::Liked => v_flex()
                .gap_2()
                .when(liked_entries.is_empty(), |col| {
                    col.child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child("No liked songs yet. Click thumbs-up in the player bar to like a track."),
                    )
                })
                .children(liked_entries.into_iter().map(|(idx, title, artists, duration)| {
                    h_flex()
                        .id(("lib-liked-row", idx))
                        .w_full()
                        .items_center()
                        .justify_between()
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .bg(cx.theme().sidebar)
                        .border_1()
                        .border_color(cx.theme().border)
                        .cursor_pointer()
                        .hover(|s| s.border_color(cx.theme().primary))
                        .on_click(cx.listener(move |this, _, _, _| {
                            this.dispatch(AppCommand::JumpToQueueIndex(idx));
                        }))
                        .child(
                            v_flex()
                                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(title))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(artists),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(duration),
                        )
                }))
                .into_any_element(),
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
                        .child("Local SQLite playlists & synced YouTube Music library will appear here in Stage 3."),
                )
                .into_any_element(),
        })
}
