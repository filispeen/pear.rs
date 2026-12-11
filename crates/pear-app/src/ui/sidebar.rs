use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, IconName, Selectable as _, Sizable as _, v_flex};
use gpui_kit::{AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _, Role, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div, px};

use crate::app::AppShell;
use crate::router::Route;

struct NavItem {
    id: &'static str,
    label: &'static str,
    icon: IconName,
    route: Route,
}

fn primary_items() -> [NavItem; 4] {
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
        NavItem {
            id: "nav-search",
            label: "Search",
            icon: IconName::Search,
            route: Route::Search,
        },
    ]
}

fn footer_items() -> [NavItem; 2] {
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

fn render_nav_button(
    item: NavItem,
    active: bool,
    compact: bool,
    cx: &mut Context<AppShell>,
) -> Button {
    let target = item.route;
    let mut btn = Button::new(item.id)
        .ghost()
        .icon(item.icon)
        .selected(active)
        .toggled(active)
        .w_full()
        .on_click(cx.listener(move |this, _, _, cx| {
            this.navigate(target.clone(), cx);
        }));

    if compact {
        btn = btn.tooltip(item.label).small();
    } else {
        btn = btn.label(item.label).justify_start();
    }

    btn
}

/// Navigation sidebar supporting Compact Sidebar mode.
#[inline(never)]
pub fn render_sidebar(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let compact = shell.compact_sidebar;
    let current = shell.history.current();
    let width = if compact { px(64.0) } else { px(220.0) };

    v_flex()
        .id("main-sidebar")
        .test_support()
        .role(Role::Navigation)
        .aria_label("Primary navigation")
        .w(width)
        .h_full()
        .flex_shrink_0()
        .justify_between()
        .p_2()
        .bg(cx.theme().sidebar)
        .border_r_1()
        .border_color(cx.theme().border)
        .child(
            v_flex()
                .gap_1()
                .children(primary_items().into_iter().map(|item| {
                    let active = current == &item.route;
                    render_nav_button(item, active, compact, cx)
                })),
        )
        .child(
            v_flex()
                .gap_1()
                .child(div().h(px(1.0)).w_full().my_1().bg(cx.theme().border))
                .children(footer_items().into_iter().map(|item| {
                    let active = current == &item.route;
                    render_nav_button(item, active, compact, cx)
                })),
        )
        .into_any_element()
}
