use gpui_kit::component::{ActiveTheme as _, Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    Role, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div, px,
};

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
            .hover(move |s| s.bg(ytm.hover))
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
            .h(px(44.0))
            .px_3()
            .gap_4()
            .items_center()
            .rounded_lg()
            .cursor_pointer()
            .when(active, |el| el.bg(ytm.active))
            .hover(move |s| s.bg(ytm.hover))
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
                    .text_color(icon_color)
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
        .py_3()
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
                    let liked_active =
                        current == Route::Library && shell.library_tab == LibraryTab::Liked;
                    col.child(div().h(px(1.0)).w_full().my_3().bg(ytm.divider))
                        .child(
                            h_flex()
                                .id("sidebar-new-playlist")
                                .role(Role::Button)
                                .aria_label("New playlist")
                                .w_full()
                                .h(px(36.0))
                                .px_3()
                                .mb_2()
                                .gap_2()
                                .items_center()
                                .justify_center()
                                .rounded_full()
                                .bg(ytm.chip_bg)
                                .text_color(ytm.text_primary)
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .cursor_pointer()
                                .hover(move |s| s.bg(ytm.chip_hover))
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
                                // Auto playlist: Liked Music.
                                .child(
                                    v_flex()
                                        .id("sidebar-liked-music")
                                        .w_full()
                                        .px_3()
                                        .py_2()
                                        .rounded_lg()
                                        .cursor_pointer()
                                        .when(liked_active, |el| el.bg(ytm.active))
                                        .hover(move |s| s.bg(ytm.hover))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.library_tab = LibraryTab::Liked;
                                            this.navigate(Route::Library, cx);
                                        }))
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(ytm.text_primary)
                                                .truncate()
                                                .child("Liked Music"),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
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
                                    let subtitle = match (&pl.author, pl.track_count) {
                                        (Some(author), _) => author.name.clone(),
                                        (None, Some(n)) => format!("{n} songs"),
                                        (None, None) if pl.is_local => "Local playlist".to_owned(),
                                        (None, None) => "Playlist".to_owned(),
                                    };
                                    v_flex()
                                        .id(("sidebar-pl", idx))
                                        .w_full()
                                        .px_3()
                                        .py_2()
                                        .rounded_lg()
                                        .cursor_pointer()
                                        .when(active, |el| el.bg(ytm.active))
                                        .hover(move |s| s.bg(ytm.hover))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.navigate(route.clone(), cx);
                                        }))
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(if active {
                                                    FontWeight::SEMIBOLD
                                                } else {
                                                    FontWeight::NORMAL
                                                })
                                                .text_color(ytm.text_primary)
                                                .truncate()
                                                .child(pl.title),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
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
                .child(div().h(px(1.0)).w_full().mb_2().bg(ytm.divider))
                .children(desktop_footer_items().into_iter().map(|item| {
                    let active = current == item.route;
                    render_nav_entry(item, active, compact, ytm, cx)
                })),
        )
        .into_any_element()
}
