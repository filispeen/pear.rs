pub mod explore;
pub mod home;
pub mod library;
pub mod plugins;
pub mod search;
pub mod settings;

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement as _, Styled as _, div, px,
};
use pear_core::AppCommand;

use crate::app::AppShell;
use crate::router::Route;

/// Відображає активну сторінку відповідно до поточного маршруту `NavigationHistory`.
pub fn render_active_page(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    match shell.history.current() {
        Route::Home => home::render_home(shell, cx).into_any_element(),
        Route::Explore => explore::render_explore(cx).into_any_element(),
        Route::Library => library::render_library(shell, cx).into_any_element(),
        Route::Search => search::render_search(shell, cx).into_any_element(),
        Route::Settings => settings::render_settings(shell, cx).into_any_element(),
        Route::Plugins => plugins::render_plugins(shell, cx).into_any_element(),
        Route::Album(id) => {
            render_entity_detail("Album", id.as_str(), "Tracks and album info will load from InnerTube in Stage 3.", cx)
        }
        Route::Playlist(id) => {
            render_entity_detail("Playlist", id.as_str(), "Playlist tracks and controls will load in Stage 3–4.", cx)
        }
        Route::Artist(id) => {
            render_entity_detail("Artist", id.as_str(), "Top songs, albums, and related artists will load in Stage 3.", cx)
        }
    }
}

fn render_entity_detail(
    kind: &'static str,
    id: &str,
    description: &'static str,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let id_label = format!("ID: {id}");
    v_flex()
        .flex_1()
        .p_6()
        .gap_5()
        .child(
            h_flex()
                .items_center()
                .gap_5()
                .child(
                    div()
                        .size(px(120.0))
                        .rounded_lg()
                        .bg(cx.theme().secondary)
                        .border_1()
                        .border_color(cx.theme().border)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(Icon::new(IconName::Play).size_6()),
                )
                .child(
                    v_flex()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(kind),
                        )
                        .child(
                            div()
                                .text_2xl()
                                .font_weight(FontWeight::BOLD)
                                .child(format!("{kind} Preview")),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(id_label),
                        )
                        .child(
                            h_flex().gap_2().pt_1().child(
                                Button::new("detail-play-demo")
                                    .outline()
                                    .small()
                                    .icon(IconName::Play)
                                    .label("Play")
                                    .on_click(cx.listener(|this, _, _, _| {
                                        this.dispatch(AppCommand::Play);
                                    })),
                            ),
                        ),
                ),
        )
        .child(
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(description),
        )
        .into_any_element()
}
