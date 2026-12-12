use gpui_kit::component::{ActiveTheme as _, Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    Role, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div, px,
};
use pear_core::{PlaylistId, PlaylistSummary};

use crate::app::{AppShell, LibraryTab};
use crate::router::Route;
use crate::theme::{YtmPalette, ytm_palette};

struct NavItem {
    id: &'static str,
    label: &'static str,
    icon: IconName,
    route: Route,
}

fn primary_items() -> [NavItem; 3] {
    [
        NavItem {
            id: "nav-home",
            label: "Home",
            icon: IconName::LayoutDashboard,
            route: Route::Home,
        },
        NavItem {
            id: "nav-explore",
            label: "Explore",
            icon: IconName::Globe,
            route: Route::Explore,
        },
        NavItem {
            id: "nav-library",
            label: "Library",
            icon: IconName::BookOpen,
            route: Route::Library,
        },
    ]
}

fn desktop_footer_items() -> [NavItem; 2] {
    [
        NavItem {
            id: "nav-plugins",
            label: "Plugins",
            icon: IconName::Cpu,
            route: Route::Plugins,
        },
        NavItem {
            id: "nav-settings",
            label: "Settings",
            icon: IconName::Settings,
            route: Route::Settings,
        },
    ]
}

/// Returns `true` when a playlist represents YouTube Music's auto-generated
/// "Liked Music" collection (`LM` / `VLLM`) so it is not duplicated below the
/// pinned sidebar entry.
/// Formats a concise YouTube Music guide playlist subtitle without duplicating track counts.
fn format_sidebar_playlist_subtitle(playlist: &PlaylistSummary) -> String {
    match (&playlist.author, playlist.track_count) {
        (Some(author), Some(n)) => {
            let lower = author.name.to_ascii_lowercase();
            if lower.contains("song") || lower.contains("track") {
                author.name.clone()
            } else {
                format!("{} - {n} songs", author.name)
            }
        }
        (Some(author), None) => author.name.clone(),
        (None, Some(n)) => format!("{n} songs"),
        (None, None) if playlist.is_local => "Local playlist".to_owned(),
        (None, None) => "Playlist".to_owned(),
    }
}

fn is_liked_music_playlist(playlist: &PlaylistSummary) -> bool {
    let id = playlist.id.as_str();
    id == "LM"
        || id == "VLLM"
        || playlist.title.trim().eq_ignore_ascii_case("Liked Music")
}

fn render_nav_entry(
    item: NavItem,
    active: bool,
    compact: bool,
    ytm: YtmPalette,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let target = item.route;
    let icon_color = if active {
        ytm.text_primary
    } else {
        ytm.text_secondary
    };

    if compact {
        v_flex()
            .id(item.id)
            .role(Role::Button)
            .aria_label(item.label)
            .w_full()
            .py_2()
            .px_1()
            .gap_1()
            .items_center()
            .justify_center()
            .rounded_lg()
            .cursor_pointer()
            .when(active, |el| el.bg(ytm.active))
            .hover(move |s| s.bg(ytm.hover_strong))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.navigate(target.clone(), cx);
            }))
            .child(div().text_color(icon_color).child(Icon::new(item.icon).size_4()))
            .child(
                div()
                    .text_size(px(10.0))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(icon_color)
                    .truncate()
                    .child(item.label),
            )
            .into_any_element()
    } else {
        h_flex()
            .id(item.id)
            .role(Role::Button)
            .aria_label(item.label)
            .w_full()
            .h(px(48.0))
            .px_4()
            .gap(px(20.0))
            .items_center()
            .rounded_lg()
            .cursor_pointer()
            .when(active, |el| el.bg(ytm.active))
            .hover(move |s| s.bg(ytm.hover_strong))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.navigate(target.clone(), cx);
            }))
            .child(div().text_color(icon_color).child(Icon::new(item.icon).size_4()))
            .child(
                div()
                    .text_sm()
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(ytm.text_primary)
                    .truncate()
                    .child(item.label),
            )
            .into_any_element()
    }
}

/// YouTube Music guide sidebar supporting expanded (240px) and collapsed rail (72px) modes,
/// with playlists quick access plus desktop Plugins and Settings shortcuts.
#[inline(never)]
pub fn render_sidebar(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let ytm = ytm_palette(cx.theme());
    let compact = shell.compact_sidebar;
    let current = shell.history.current().clone();
    let width = if compact { px(72.0) } else { px(240.0) };

    let (liked_count, playlists) = {
        let lib = shell.library_store.read(cx);
        let all: Vec<_> = lib
            .synced_playlists
            .iter()
            .filter(|pl| !is_liked_music_playlist(pl))
            .chain(lib.local_playlists.iter())
            .take(18)
            .cloned()
            .collect();
        (lib.liked_tracks.len(), all)
    };

    v_flex()
        .id("main-sidebar")
        .test_support()
        .role(Role::Navigation)
        .aria_label("Primary navigation")
        .w(width)
        .h_full()
        .flex_shrink_0()
        .justify_between()
        .px_2()
        .py_2()
        .bg(ytm.sidebar)
        .border_r_1()
        .border_color(ytm.divider)
        .child(
            v_flex()
                .flex_1()
                .min_h_0()
                .gap_1()
                // Primary YTM navigation: Home, Explore, Library.
                .children(primary_items().into_iter().map(|item| {
                    let active = current == item.route;
                    render_nav_entry(item, active, compact, ytm, cx)
                }))
                // Expanded guide: divider, + New playlist pill, Liked Music & playlists list.
                .when(!compact, |col| {
                    let liked_active = matches!(
                        &current,
                        Route::Playlist(id) if id.as_str() == "LM" || id.as_str() == "VLLM"
                    ) || (current == Route::Library && shell.library_tab == LibraryTab::Liked);
                    col.child(
                        div()
                            .h(px(1.0))
                            .mx_2()
                            .my_3()
                            .bg(ytm.border_strong),
                    )
                    .child(
                        h_flex()
                            .id("sidebar-new-playlist")
                            .role(Role::Button)
                            .aria_label("New playlist")
                            .h(px(36.0))
                            .mx_2()
                            .mb_2()
                            .px_3()
                            .gap_2()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(ytm.hover)
                            .text_color(ytm.text_primary)
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .cursor_pointer()
                            .hover(move |s| s.bg(ytm.hover_strong))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.library_tab = LibraryTab::Playlists;
                                this.navigate(Route::Library, cx);
                            }))
                            .child(Icon::new(IconName::Plus).size_4())
                            .child("New playlist"),
                    )
                    .child(
                        v_flex()
                            .id("sidebar-playlists-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .gap_1()
                            // Pinned auto playlist: Liked Music.
                            .child(
                                v_flex()
                                    .id("sidebar-liked-music")
                                    .role(Role::Button)
                                    .aria_label("Liked Music")
                                    .w_full()
                                    .px_4()
                                    .py(px(6.0))
                                    .rounded_lg()
                                    .cursor_pointer()
                                    .when(liked_active, |el| el.bg(ytm.active))
                                    .hover(move |s| s.bg(ytm.hover_strong))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.navigate(Route::Playlist(PlaylistId::from("LM")), cx);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(ytm.text_primary)
                                            .truncate()
                                            .child("Liked Music"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(ytm.text_muted)
                                            .truncate()
                                            .child(if liked_count > 0 {
                                                format!("Auto playlist - {liked_count} songs")
                                            } else {
                                                "Auto playlist".to_owned()
                                            }),
                                    ),
                            )
                            .children(playlists.into_iter().enumerate().map(|(idx, pl)| {
                                let route = Route::Playlist(pl.id.clone());
                                let active = current == route;
                                let subtitle = format_sidebar_playlist_subtitle(&pl);
                                v_flex()
                                    .id(("sidebar-pl", idx))
                                    .w_full()
                                    .px_4()
                                    .py(px(6.0))
                                    .rounded_lg()
                                    .cursor_pointer()
                                    .when(active, |el| el.bg(ytm.active))
                                    .hover(move |s| s.bg(ytm.hover_strong))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.navigate(route.clone(), cx);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(ytm.text_primary)
                                            .truncate()
                                            .child(pl.title),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(ytm.text_muted)
                                            .truncate()
                                            .child(subtitle),
                                    )
                            })),
                    )
                }),
        )
        // Desktop-only bottom additions: Plugins and Settings.
        .child(
            v_flex()
                .flex_shrink_0()
                .gap_1()
                .pt_2()
                .child(
                    div()
                        .h(px(1.0))
                        .mx_2()
                        .mb_2()
                        .bg(ytm.border_strong),
                )
                .children(desktop_footer_items().into_iter().map(|item| {
                    let active = current == item.route;
                    render_nav_entry(item, active, compact, ytm, cx)
                })),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pear_core::PlaylistId;

    fn sample_playlist(id: &str, title: &str) -> PlaylistSummary {
        PlaylistSummary {
            id: PlaylistId::from(id),
            title: title.to_owned(),
            author: None,
            track_count: None,
            thumbnails: Vec::new(),
            is_local: false,
        }
    }

    #[test]
    fn liked_music_playlist_deduplication_filters_lm_vllm_and_title() {
        assert!(is_liked_music_playlist(&sample_playlist("LM", "Liked Music")));
        assert!(is_liked_music_playlist(&sample_playlist("VLLM", "Liked Songs")));
        assert!(is_liked_music_playlist(&sample_playlist("PL123", "liked music")));
        assert!(!is_liked_music_playlist(&sample_playlist("PL456", "Chill Mix")));
    }

    #[test]
    fn sidebar_playlist_subtitle_avoids_duplicate_track_counts() {
        let mut pl = sample_playlist("PL1", "Mix");
        pl.author = Some(pear_core::ArtistRef {
            id: None,
            name: "FILISPEEN - 42 tracks".to_owned(),
        });
        pl.track_count = Some(42);
        assert_eq!(format_sidebar_playlist_subtitle(&pl), "FILISPEEN - 42 tracks");

        pl.author = Some(pear_core::ArtistRef {
            id: None,
            name: "FILISPEEN".to_owned(),
        });
        assert_eq!(format_sidebar_playlist_subtitle(&pl), "FILISPEEN - 42 songs");
    }
}
