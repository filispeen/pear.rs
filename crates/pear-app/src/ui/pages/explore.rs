use gpui_kit::component::{ActiveTheme as _, Icon, IconName, h_flex, v_flex};
use gpui_kit::{
    Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, px,
};

use crate::app::AppShell;

const GENRES: &[&str] = &[
    "Electronic",
    "Synthwave",
    "Indie & Alternative",
    "Rock",
    "Lo-Fi & Chill",
    "Hip-Hop",
    "Soundtracks",
    "Jazz",
    "Classical",
    "Focus",
];

/// Explore screen: new releases, charts, and mood/genre categories.
pub fn render_explore(cx: &mut Context<AppShell>) -> impl IntoElement {
    let tiles = [
        ("New Releases", "Fresh albums & singles", IconName::Star),
        ("Top Charts", "Trending songs worldwide", IconName::ChartPie),
        ("Moods & Genres", "Curated stations by vibe", IconName::Globe),
    ];

    v_flex()
        .id("page-explore-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .p_6()
        .gap_6()
        .child(
            div()
                .text_2xl()
                .font_weight(FontWeight::BOLD)
                .child("Explore"),
        )
        .child(
            h_flex().flex_wrap().gap_4().children(
                tiles.into_iter().enumerate().map(|(idx, (title, subtitle, icon))| {
                    h_flex()
                        .id(("explore-tile", idx))
                        .w(px(260.0))
                        .p_4()
                        .gap_3()
                        .items_center()
                        .rounded_lg()
                        .bg(cx.theme().sidebar)
                        .border_1()
                        .border_color(cx.theme().border)
                        .child(
                            div()
                                .size(px(40.0))
                                .rounded_md()
                                .bg(cx.theme().secondary)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(Icon::new(icon).size_4()),
                        )
                        .child(
                            v_flex()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(subtitle),
                                ),
                        )
                }),
            ),
        )
        .child(
            v_flex()
                .gap_3()
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Moods & Genres"),
                )
                .child(
                    h_flex().flex_wrap().gap_2().children(
                        GENRES.iter().copied().enumerate().map(|(idx, genre)| {
                            div()
                                .id(("explore-genre", idx))
                                .px_4()
                                .py_2()
                                .rounded_md()
                                .bg(cx.theme().sidebar)
                                .border_1()
                                .border_color(cx.theme().border)
                                .border_l_2()
                                .text_sm()
                                .child(genre)
                        }),
                    ),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child("Live YouTube Music charts and regional categories will populate via rustypipe in Stage 3."),
        )
}
