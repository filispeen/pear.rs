use gpui_kit::component::input::Input;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    Role, StatefulInteractiveElement as _, Styled as _, div, hsla, px,
};
use pear_core::{AppCommand, QueueEntry};

use crate::app::{AppShell, CloseCommandPalette, PaletteMoveDown, PaletteMoveUp};
use crate::router::Route;

/// Executable action represented by a Command Palette row.
#[derive(Debug, Clone)]
pub enum PaletteAction {
    Navigate(Route),
    GoBack,
    GoForward,
    Command(AppCommand),
    ToggleCompactSidebar,
    ToggleMiniPlayer,
    OpenPipWindow,
    ToggleTheme,
    SearchCatalog(String),
}

/// Display entry in the Command Palette list.
#[derive(Debug, Clone)]
pub struct PaletteEntry {
    pub title: String,
    pub subtitle: String,
    pub shortcut: Option<&'static str>,
    pub action: PaletteAction,
}

/// Builds the filtered list of Command Palette entries for the given query and queue.
#[must_use]
pub fn build_palette_entries(query: &str, queue: &[QueueEntry]) -> Vec<PaletteEntry> {
    let trimmed = query.trim();
    let needle = trimmed.to_lowercase();
    let mut entries = Vec::new();

    if !trimmed.is_empty() {
        entries.push(PaletteEntry {
            title: format!("Search YouTube Music for \"{trimmed}\""),
            subtitle: "Search catalog".to_owned(),
            shortcut: Some("Enter"),
            action: PaletteAction::SearchCatalog(trimmed.to_owned()),
        });
    }

    let builtins = [
        PaletteEntry {
            title: "Go to Home".to_owned(),
            subtitle: "Navigation".to_owned(),
            shortcut: Some("Ctrl+1"),
            action: PaletteAction::Navigate(Route::Home),
        },
        PaletteEntry {
            title: "Go to Explore".to_owned(),
            subtitle: "Navigation".to_owned(),
            shortcut: Some("Ctrl+2"),
            action: PaletteAction::Navigate(Route::Explore),
        },
        PaletteEntry {
            title: "Go to Library".to_owned(),
            subtitle: "Navigation".to_owned(),
            shortcut: Some("Ctrl+3"),
            action: PaletteAction::Navigate(Route::Library),
        },
        PaletteEntry {
            title: "Go to Search".to_owned(),
            subtitle: "Navigation".to_owned(),
            shortcut: Some("Ctrl+4"),
            action: PaletteAction::Navigate(Route::Search),
        },
        PaletteEntry {
            title: "Go to Settings".to_owned(),
            subtitle: "Navigation".to_owned(),
            shortcut: Some("Ctrl+5"),
            action: PaletteAction::Navigate(Route::Settings),
        },
        PaletteEntry {
            title: "Go to Plugins".to_owned(),
            subtitle: "Navigation".to_owned(),
            shortcut: Some("Ctrl+6"),
            action: PaletteAction::Navigate(Route::Plugins),
        },
        PaletteEntry {
            title: "Navigate Back".to_owned(),
            subtitle: "Navigation".to_owned(),
            shortcut: Some("Alt+Left"),
            action: PaletteAction::GoBack,
        },
        PaletteEntry {
            title: "Navigate Forward".to_owned(),
            subtitle: "Navigation".to_owned(),
            shortcut: Some("Alt+Right"),
            action: PaletteAction::GoForward,
        },
        PaletteEntry {
            title: "Play / Pause".to_owned(),
            subtitle: "Playback".to_owned(),
            shortcut: Some("Space"),
            action: PaletteAction::Command(AppCommand::TogglePlayPause),
        },
        PaletteEntry {
            title: "Next Track".to_owned(),
            subtitle: "Playback".to_owned(),
            shortcut: Some("Ctrl+Right"),
            action: PaletteAction::Command(AppCommand::NextTrack),
        },
        PaletteEntry {
            title: "Previous Track".to_owned(),
            subtitle: "Playback".to_owned(),
            shortcut: Some("Ctrl+Left"),
            action: PaletteAction::Command(AppCommand::PreviousTrack),
        },
        PaletteEntry {
            title: "Toggle Shuffle".to_owned(),
            subtitle: "Playback".to_owned(),
            shortcut: None,
            action: PaletteAction::Command(AppCommand::ToggleShuffle),
        },
        PaletteEntry {
            title: "Cycle Repeat Mode".to_owned(),
            subtitle: "Playback".to_owned(),
            shortcut: None,
            action: PaletteAction::Command(AppCommand::CycleRepeatMode),
        },
        PaletteEntry {
            title: "Toggle Mute".to_owned(),
            subtitle: "Playback".to_owned(),
            shortcut: Some("Ctrl+Shift+M"),
            action: PaletteAction::Command(AppCommand::ToggleMute),
        },
        PaletteEntry {
            title: "Toggle Compact Sidebar".to_owned(),
            subtitle: "View".to_owned(),
            shortcut: Some("Ctrl+B"),
            action: PaletteAction::ToggleCompactSidebar,
        },
        PaletteEntry {
            title: "Toggle Mini-Player Mode".to_owned(),
            subtitle: "View".to_owned(),
            shortcut: Some("Ctrl+Shift+P"),
            action: PaletteAction::ToggleMiniPlayer,
        },
        PaletteEntry {
            title: "Open Picture-in-Picture Window".to_owned(),
            subtitle: "View".to_owned(),
            shortcut: None,
            action: PaletteAction::OpenPipWindow,
        },
        PaletteEntry {
            title: "Switch Light / Dark Theme".to_owned(),
            subtitle: "Appearance".to_owned(),
            shortcut: None,
            action: PaletteAction::ToggleTheme,
        },
    ];

    for item in builtins {
        if matches_query(&needle, &item.title, &item.subtitle) {
            entries.push(item);
        }
    }

    let mut matched_queue = 0usize;
    for (idx, q_entry) in queue.iter().enumerate() {
        let artists = q_entry.track.artists_display();
        if matches_query(&needle, &q_entry.track.title, &artists) {
            entries.push(PaletteEntry {
                title: q_entry.track.title.clone(),
                subtitle: format!("Queue #{} | {artists}", idx + 1),
                shortcut: None,
                action: PaletteAction::Command(AppCommand::JumpToQueueIndex(idx)),
            });
            matched_queue += 1;
            if matched_queue >= 12 {
                break;
            }
        }
    }

    entries
}

fn matches_query(needle: &str, primary: &str, secondary: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let primary_lc = primary.to_lowercase();
    let secondary_lc = secondary.to_lowercase();
    needle
        .split_whitespace()
        .all(|token| primary_lc.contains(token) || secondary_lc.contains(token))
}

/// Renders the modal Command Palette overlay (`Ctrl+K` / `Cmd+K`).
pub fn render_command_palette(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    let entries = build_palette_entries(&shell.palette_query, &shell.player_store.read(cx).queue_entries);
    let selected_idx = if entries.is_empty() {
        0
    } else {
        shell.palette_selected_index.min(entries.len() - 1)
    };

    div()
        .absolute()
        .inset_0()
        .flex()
        .items_start()
        .justify_center()
        .pt(px(72.0))
        .child(
            div()
                .id("command-palette-backdrop")
                .absolute()
                .inset_0()
                .bg(hsla(0.0, 0.0, 0.0, 0.55))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_command_palette(window, cx);
                })),
        )
        .child(
            v_flex()
                .id("command-palette-dialog")
                .role(Role::Dialog)
                .aria_label("Command Palette")
                .relative()
                .w(px(620.0))
                .max_h(px(520.0))
                .rounded_xl()
                .overflow_hidden()
                .bg(cx.theme().background)
                .border_1()
                .border_color(cx.theme().border)
                .shadow_lg()
                .key_context("CommandPalette")
                .on_action(cx.listener(|this, _: &CloseCommandPalette, window, cx| {
                    this.close_command_palette(window, cx);
                }))
                .on_action(cx.listener(|this, _: &PaletteMoveUp, _, cx| {
                    this.palette_move_selection(-1, cx);
                }))
                .on_action(cx.listener(|this, _: &PaletteMoveDown, _, cx| {
                    this.palette_move_selection(1, cx);
                }))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .px_4()
                        .py_3()
                        .border_b_1()
                        .border_color(cx.theme().border)
                        .child(Icon::new(IconName::Search).size_4())
                        .child(div().flex_1().min_w_0().child(Input::new(&shell.palette_input)))
                        .child(
                            div()
                                .px_2()
                                .py_1()
                                .rounded_sm()
                                .bg(cx.theme().secondary)
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child("Esc"),
                        ),
                )
                .child(
                    v_flex()
                        .id("command-palette-list")
                        .w_full()
                        .max_h(px(380.0))
                        .overflow_y_scroll()
                        .p_2()
                        .gap_1()
                        .when(entries.is_empty(), |col| {
                            col.child(
                                div()
                                    .p_4()
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .child("No matching commands or tracks."),
                            )
                        })
                        .children(entries.into_iter().enumerate().map(|(idx, entry)| {
                            let is_selected = idx == selected_idx;
                            let action = entry.action;
                            h_flex()
                                .id(("palette-entry", idx))
                                .role(Role::ListItem)
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .px_3()
                                .py_2()
                                .rounded_md()
                                .cursor_pointer()
                                .when(is_selected, |row| row.bg(cx.theme().secondary))
                                .hover(|s| s.bg(cx.theme().muted))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.execute_palette_action(action.clone(), window, cx);
                                }))
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(if is_selected {
                                                    FontWeight::SEMIBOLD
                                                } else {
                                                    FontWeight::NORMAL
                                                })
                                                .text_color(if is_selected {
                                                    cx.theme().primary
                                                } else {
                                                    cx.theme().foreground
                                                })
                                                .truncate()
                                                .child(entry.title),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .truncate()
                                                .child(entry.subtitle),
                                        ),
                                )
                                .when_some(entry.shortcut, |row, shortcut| {
                                    row.child(
                                        div()
                                            .flex_shrink_0()
                                            .px_2()
                                            .py(px(2.0))
                                            .rounded_sm()
                                            .bg(cx.theme().muted)
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(shortcut),
                                    )
                                })
                        })),
                )
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .px_4()
                        .py_2()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .bg(cx.theme().sidebar)
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("Up/Down to navigate | Enter to run | Esc to close")
                        .child("Ctrl+K"),
                ),
        )
}

#[cfg(test)]
mod tests {
    use pear_core::{ArtistRef, Track, TrackId};

    use super::*;

    fn sample_queue() -> Vec<QueueEntry> {
        let mut t1 = Track::new(TrackId::new("v1"), "Instant Crush");
        t1.artists = vec![ArtistRef::new(None, "Daft Punk")];
        let mut t2 = Track::new(TrackId::new("v2"), "Midnight City");
        t2.artists = vec![ArtistRef::new(None, "M83")];
        vec![QueueEntry::new(t1), QueueEntry::new(t2)]
    }

    #[test]
    fn palette_entries_default_lists_core_commands_and_queue_items() {
        let entries = build_palette_entries("", &sample_queue());
        assert!(entries
            .iter()
            .any(|e| matches!(e.action, PaletteAction::Navigate(Route::Home))));
        assert!(entries.iter().any(|e| matches!(
            e.action,
            PaletteAction::Command(AppCommand::TogglePlayPause)
        )));
        assert!(entries.iter().any(|e| matches!(
            e.action,
            PaletteAction::Command(AppCommand::JumpToQueueIndex(1))
        )));
    }

    #[test]
    fn palette_entries_filters_case_insensitively_and_adds_catalog_search() {
        let entries = build_palette_entries("daft crush", &sample_queue());
        assert!(matches!(
            entries.first().map(|e| &e.action),
            Some(PaletteAction::SearchCatalog(q)) if q == "daft crush"
        ));
        assert!(entries.iter().any(|e| matches!(
            e.action,
            PaletteAction::Command(AppCommand::JumpToQueueIndex(0))
        )));
        assert!(!entries.iter().any(|e| matches!(
            e.action,
            PaletteAction::Command(AppCommand::JumpToQueueIndex(1))
        )));
    }
}
