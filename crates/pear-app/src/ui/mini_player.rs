use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, TitleBar, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Bounds, Context, FontWeight, InteractiveElement as _,
    IntoElement, ObjectFit, ParentElement as _, Render, Role, StatefulInteractiveElement as _,
    Styled as _, StyledImage as _, Window, WindowBounds, WindowControlArea, WindowOptions, div,
    hsla, img, px, relative, size,
};

const PIP_TITLEBAR_HEIGHT_PX: f32 = 28.0;
const PIP_CAPTION_BUTTON_WIDTH_PX: f32 = 30.0;
use pear_core::{AppCommand, AppEvent, EventBus, PlaybackStatus, PlayerSnapshot, format_duration};
use tracing::error;

use crate::app::AppShell;
use crate::data::{CoverArtCache, UiDataClient};
use crate::ui::{seek_bar, track_list};

/// Standalone Picture-in-Picture mini-player window synchronized via `EventBus`.
pub struct MiniPlayerWindow {
    bus: EventBus,
    data_client: UiDataClient,
    covers: CoverArtCache,
    snapshot: PlayerSnapshot,
}

impl MiniPlayerWindow {
    pub fn new(
        bus: EventBus,
        data_client: UiDataClient,
        initial_snapshot: PlayerSnapshot,
        cx: &mut Context<Self>,
    ) -> Self {
        let event_rx = bus.subscribe_events();
        cx.spawn(async move |this, cx| {
            while let Ok(event) = event_rx.recv_async().await {
                let alive = this
                    .update(cx, |mini, cx| {
                        if mini.handle_event(event, cx) {
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();

        let mut mini = Self {
            bus,
            data_client,
            covers: CoverArtCache::new(),
            snapshot: initial_snapshot,
        };
        if let Some(url) = mini
            .snapshot
            .current_track
            .as_ref()
            .and_then(|t| t.best_thumbnail(256))
            .map(|thumb| thumb.url.clone())
        {
            mini.ensure_cover(&url, cx);
        }
        mini
    }

    fn dispatch(&self, command: AppCommand) {
        if let Err(err) = self.bus.send_command(command) {
            error!(%err, "failed to send command from mini-player");
        }
    }

    fn ensure_cover(&mut self, url: &str, cx: &mut Context<Self>) {
        if self.covers.begin_load(url) {
            let url_owned = url.to_owned();
            let rx = self.data_client.fetch_cover_path(url_owned.clone());
            cx.spawn(async move |this, cx| {
                let path = rx.recv_async().await.ok().flatten();
                let _ = this.update(cx, |mini, cx| {
                    mini.covers.finish_load(url_owned, path);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    fn handle_event(&mut self, event: AppEvent, cx: &mut Context<Self>) -> bool {
        match event {
            AppEvent::PlayerStateChanged(snapshot) => {
                if let Some(url) = snapshot
                    .current_track
                    .as_ref()
                    .and_then(|t| t.best_thumbnail(256))
                    .map(|thumb| thumb.url.clone())
                {
                    self.ensure_cover(&url, cx);
                }
                self.snapshot = snapshot;
                true
            }
            AppEvent::PlaybackPositionTick {
                position_ms,
                duration_ms,
            } => {
                let prev_sec = self.snapshot.position_ms / 1_000;
                let prev_dur = self.snapshot.duration_ms;
                self.snapshot.position_ms = position_ms;
                self.snapshot.duration_ms = duration_ms;
                (position_ms / 1_000) != prev_sec || duration_ms != prev_dur
            }
            AppEvent::TrackChanged(track) => {
                if let Some(url) = track
                    .as_ref()
                    .and_then(|t| t.best_thumbnail(256))
                    .map(|thumb| thumb.url.clone())
                {
                    self.ensure_cover(&url, cx);
                }
                self.snapshot.current_track = track;
                true
            }
            _ => false,
        }
    }
}

fn render_pip_titlebar(cx: &Context<MiniPlayerWindow>) -> AnyElement {
    let hover_bg = cx.theme().secondary;
    let icon_color = cx.theme().foreground;
    let close_hover_bg = hsla(355.0 / 360.0, 0.86, 0.49, 1.0);
    let close_hover_fg = hsla(0.0, 0.0, 1.0, 1.0);

    let min_btn = div()
        .id("pip-win-minimize")
        .flex()
        .items_center()
        .justify_center()
        .w(px(PIP_CAPTION_BUTTON_WIDTH_PX))
        .h_full()
        .text_color(icon_color)
        .hover(move |s| s.bg(hover_bg))
        .occlude()
        .window_control_area(WindowControlArea::Min)
        .child(Icon::new(IconName::WindowMinimize).size_3());

    let close_btn = div()
        .id("pip-win-close")
        .flex()
        .items_center()
        .justify_center()
        .w(px(PIP_CAPTION_BUTTON_WIDTH_PX))
        .h_full()
        .text_color(icon_color)
        .hover(move |s| s.bg(close_hover_bg).text_color(close_hover_fg))
        .occlude()
        .window_control_area(WindowControlArea::Close)
        .child(Icon::new(IconName::WindowClose).size_3());

    #[cfg(target_os = "linux")]
    let (min_btn, close_btn) = (
        min_btn.on_click(|_, window, _| window.minimize_window()),
        close_btn.on_click(|_, window, _| window.remove_window()),
    );

    h_flex()
        .id("pip-titlebar")
        .w_full()
        .h(px(PIP_TITLEBAR_HEIGHT_PX))
        .flex_shrink_0()
        .items_center()
        .bg(cx.theme().background)
        .border_b_1()
        .border_color(cx.theme().border)
        .when(cfg!(target_os = "macos"), |bar| bar.pl(px(72.0)))
        .when(!cfg!(target_os = "macos"), |bar| bar.pl_3())
        .child(
            h_flex()
                .id("pip-drag-region")
                .flex_1()
                .min_w_0()
                .h_full()
                .items_center()
                .gap_2()
                .window_control_area(WindowControlArea::Drag)
                .child(
                    div()
                        .size(px(6.0))
                        .rounded_full()
                        .flex_shrink_0()
                        .bg(cx.theme().primary),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(cx.theme().muted_foreground)
                        .truncate()
                        .child("PEAR Mini-Player"),
                ),
        )
        .when(!cfg!(target_os = "macos"), |bar| {
            bar.child(
                h_flex()
                    .h_full()
                    .flex_shrink_0()
                    .items_center()
                    .child(min_btn)
                    .child(close_btn),
            )
        })
        .into_any_element()
}

fn render_pip_cover(path: Option<&Path>, cx: &Context<MiniPlayerWindow>) -> impl IntoElement {
    let container = div()
        .size(px(56.0))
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
        container.child(
            img(local_path.to_path_buf())
                .size_full()
                .object_fit(ObjectFit::Cover),
        )
    } else {
        container.child(Icon::new(IconName::Play).size_4())
    }
}

impl Render for MiniPlayerWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let snap = &self.snapshot;
        let has_track = snap.current_track.is_some();
        let title = snap
            .current_track
            .as_ref()
            .map_or_else(|| "Nothing Playing".to_owned(), |t| t.title.clone());
        let artists = match snap.status {
            PlaybackStatus::Buffering => "Buffering...".to_owned(),
            _ => snap.current_track.as_ref().map_or_else(
                || "PEAR Mini-Player".to_owned(),
                |t| t.artists_display(),
            ),
        };
        let cover_path = snap
            .current_track
            .as_ref()
            .and_then(|t| t.best_thumbnail(256))
            .and_then(|thumb| self.covers.get_ready(&thumb.url))
            .map(PathBuf::as_path);
        let play_icon = if snap.is_playing() {
            IconName::Pause
        } else {
            IconName::Play
        };
        let progress = if snap.duration_ms == 0 {
            0.0
        } else {
            ((snap.position_ms as f64) / (snap.duration_ms as f64)).clamp(0.0, 1.0) as f32
        };

        v_flex()
            .id("pip-mini-player")
            .role(Role::Toolbar)
            .aria_label("PEAR Mini-Player")
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(render_pip_titlebar(cx))
            .child(
                v_flex()
                    .flex_1()
                    .justify_between()
                    .p_3()
                    .gap_2()
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(render_pip_cover(cover_path, cx))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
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
                            )
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        Button::new("pip-prev")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::ArrowLeft)
                                            .disabled(
                                                !snap.can_go_previous()
                                                    && snap.position_ms <= 3_000,
                                            )
                                            .tooltip("Previous Track")
                                            .on_click(cx.listener(|this, _, _, _| {
                                                this.dispatch(AppCommand::PreviousTrack);
                                            })),
                                    )
                                    .child(
                                        Button::new("pip-play-pause")
                                            .primary()
                                            .small()
                                            .icon(play_icon)
                                            .disabled(!has_track)
                                            .tooltip(if snap.is_playing() {
                                                "Pause"
                                            } else {
                                                "Play"
                                            })
                                            .on_click(cx.listener(|this, _, _, _| {
                                                this.dispatch(AppCommand::TogglePlayPause);
                                            })),
                                    )
                                    .child(
                                        Button::new("pip-next")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::ArrowRight)
                                            .disabled(!snap.can_go_next())
                                            .tooltip("Next Track")
                                            .on_click(cx.listener(|this, _, _, _| {
                                                this.dispatch(AppCommand::NextTrack);
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(4.0))
                            .rounded_full()
                            .overflow_hidden()
                            .bg(cx.theme().muted)
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(progress))
                                    .bg(cx.theme().primary),
                            ),
                    ),
            )
    }
}

/// Opens a secondary Picture-in-Picture mini-player window.
pub fn open_pip_window(
    bus: EventBus,
    data_client: UiDataClient,
    snapshot: PlayerSnapshot,
    cx: &mut App,
) {
    let bounds = Bounds::centered(None, size(px(420.0), px(152.0)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        ..TitleBar::window_options()
    };
    if let Err(err) = gpui_kit::open_window(options, cx, move |_window, cx| {
        cx.new(|cx| MiniPlayerWindow::new(bus, data_client, snapshot, cx))
    }) {
        error!(%err, "failed to open mini-player window");
    }
}

/// Renders the in-window compact Mini-Player layout inside `AppShell`.
pub fn render_compact_mini_player(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    let snap = &shell.snapshot;
    let has_track = snap.current_track.is_some();
    let title = snap
        .current_track
        .as_ref()
        .map_or_else(|| "Nothing Playing".to_owned(), |t| t.title.clone());
    let artists = snap
        .current_track
        .as_ref()
        .map_or_else(|| "Select a track to listen".to_owned(), |t| t.artists_display());
    let cover_path = snap
        .current_track
        .as_ref()
        .and_then(|t| t.best_thumbnail(256))
        .and_then(|thumb| shell.covers.get_ready(&thumb.url))
        .map(PathBuf::as_path);
    let play_icon = if snap.is_playing() {
        IconName::Pause
    } else {
        IconName::Play
    };
    let display_pos_ms = shell.seek_scrub_ms.unwrap_or(snap.position_ms);
    let elapsed_str = format_duration(Duration::from_millis(display_pos_ms));
    let total_str = format_duration(Duration::from_millis(snap.duration_ms));

    v_flex()
        .id("compact-mini-player")
        .role(Role::Region)
        .aria_label("Mini-Player")
        .flex_1()
        .min_h_0()
        .items_center()
        .justify_center()
        .p_6()
        .child(
            v_flex()
                .w_full()
                .max_w(px(460.0))
                .p_6()
                .gap_4()
                .rounded_xl()
                .bg(cx.theme().sidebar)
                .border_1()
                .border_color(cx.theme().border)
                .items_center()
                .child(track_list::render_cover_art(cover_path, 220.0, cx))
                .child(
                    v_flex()
                        .w_full()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .text_lg()
                                .font_weight(FontWeight::BOLD)
                                .truncate()
                                .child(title),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .truncate()
                                .child(artists),
                        ),
                )
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .w(px(38.0))
                                .text_right()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(elapsed_str),
                        )
                        .child(seek_bar::render_seek_bar(shell, cx))
                        .child(
                            div()
                                .w(px(38.0))
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(total_str),
                        ),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_3()
                        .child(
                            Button::new("mini-prev")
                                .ghost()
                                .small()
                                .icon(IconName::ArrowLeft)
                                .disabled(!snap.can_go_previous() && snap.position_ms <= 3_000)
                                .tooltip("Previous Track")
                                .on_click(cx.listener(|this, _, _, _| {
                                    this.dispatch(AppCommand::PreviousTrack);
                                })),
                        )
                        .child(
                            Button::new("mini-play-pause")
                                .primary()
                                .icon(play_icon)
                                .disabled(!has_track)
                                .tooltip(if snap.is_playing() { "Pause" } else { "Play" })
                                .on_click(cx.listener(|this, _, _, _| {
                                    this.dispatch(AppCommand::TogglePlayPause);
                                })),
                        )
                        .child(
                            Button::new("mini-next")
                                .ghost()
                                .small()
                                .icon(IconName::ArrowRight)
                                .disabled(!snap.can_go_next())
                                .tooltip("Next Track")
                                .on_click(cx.listener(|this, _, _, _| {
                                    this.dispatch(AppCommand::NextTrack);
                                })),
                        ),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .pt_2()
                        .child(
                            Button::new("mini-expand")
                                .outline()
                                .small()
                                .label("Expand Full Player")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_mini_player_mode(cx);
                                })),
                        )
                        .child(
                            Button::new("mini-pop-out")
                                .outline()
                                .small()
                                .label("Pop Out PiP Window")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_pip_window(cx);
                                })),
                        ),
                ),
        )
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use gpui_kit::{AppContext as _, TestAppContext};
    use pear_core::{
        Album, AlbumId, AppEvent, Artist, ArtistId, BrowseSection, EventBus,
        PlayerSnapshot, Playlist, PlaylistId, SearchFilter, SearchResults, ToastLevel, Track,
        TrackId,
    };
    use pear_storage::{CoverCache, StorageDb};
    use pear_ytm::{
        AudioQuality, LyricsResult, MoodCategory, ResolvedAudioStream, YtmError, YtmFuture,
        YtmProvider,
    };
    use reqwest::Client;

    use super::MiniPlayerWindow;
    use crate::data::UiDataClient;

    static PIP_TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_pip_dir() -> PathBuf {
        let seq = PIP_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("pear-pip-test-{}-{seq}", std::process::id()))
    }

    struct PipStubProvider;

    impl YtmProvider for PipStubProvider {
        fn home(&self) -> YtmFuture<'_, Vec<BrowseSection>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn explore(&self) -> YtmFuture<'_, Vec<BrowseSection>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn charts<'a>(
            &'a self,
            _country_code: Option<&'a str>,
        ) -> YtmFuture<'a, Vec<BrowseSection>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn moods(&self) -> YtmFuture<'_, Vec<MoodCategory>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn mood_playlists<'a>(&'a self, _mood_id: &'a str) -> YtmFuture<'a, Vec<BrowseSection>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn search<'a>(
            &'a self,
            query: &'a str,
            filter: SearchFilter,
        ) -> YtmFuture<'a, SearchResults> {
            let query = query.to_owned();
            Box::pin(async move {
                Ok(SearchResults {
                    query,
                    filter,
                    ..SearchResults::default()
                })
            })
        }
        fn search_suggestions<'a>(&'a self, _query: &'a str) -> YtmFuture<'a, Vec<String>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn album<'a>(&'a self, id: &'a AlbumId) -> YtmFuture<'a, Album> {
            let msg = id.as_str().to_owned();
            Box::pin(async move { Err(YtmError::NotFound(msg)) })
        }
        fn playlist<'a>(&'a self, id: &'a PlaylistId) -> YtmFuture<'a, Playlist> {
            let msg = id.as_str().to_owned();
            Box::pin(async move { Err(YtmError::NotFound(msg)) })
        }
        fn artist<'a>(&'a self, id: &'a ArtistId) -> YtmFuture<'a, Artist> {
            let msg = id.as_str().to_owned();
            Box::pin(async move { Err(YtmError::NotFound(msg)) })
        }
        fn radio<'a>(&'a self, _track_id: &'a TrackId) -> YtmFuture<'a, Vec<Track>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn related<'a>(&'a self, _track_id: &'a TrackId) -> YtmFuture<'a, Vec<BrowseSection>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn lyrics<'a>(&'a self, _track_id: &'a TrackId) -> YtmFuture<'a, Option<LyricsResult>> {
            Box::pin(async { Ok(None) })
        }
        fn resolve_audio_stream<'a>(
            &'a self,
            _track_id: &'a TrackId,
            _quality: AudioQuality,
        ) -> YtmFuture<'a, ResolvedAudioStream> {
            Box::pin(async { Err(YtmError::NoAudioStream) })
        }
    }

    #[gpui_kit::test]
    async fn handle_event_returns_true_only_when_visual_state_changes(cx: &mut TestAppContext) {
        let Ok(runtime) = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
        else {
            panic!("failed to build test Tokio runtime");
        };
        let (bus, _cmd_rx) = EventBus::new();
        let Ok(db) = StorageDb::open_in_memory() else {
            panic!("failed to open in-memory StorageDb");
        };
        let cover_dir = temp_pip_dir();
        let Ok(cover_cache) = CoverCache::new(cover_dir.clone(), 4 * 1024 * 1024, 256) else {
            panic!("failed to initialize CoverCache");
        };
        let Ok(http_client) = Client::builder().user_agent("pear-rs-pip-test/0.1").build() else {
            panic!("failed to build HTTP client");
        };
        let data_client = UiDataClient::new(
            runtime.handle().clone(),
            Arc::new(PipStubProvider),
            db,
            cover_cache,
            http_client,
        );

        let mini = cx.new(|cx| MiniPlayerWindow::new(bus, data_client, PlayerSnapshot::default(), cx));

        mini.update(cx, |win, cx| {
            // Unrelated events should not trigger a repaint.
            assert!(!win.handle_event(
                AppEvent::Toast {
                    level: ToastLevel::Info,
                    message: "Ignored".to_owned(),
                },
                cx,
            ));
            assert!(!win.handle_event(AppEvent::ConfigChanged(Box::default()), cx));

            // First tick with duration change triggers repaint; same-second tick does not.
            assert!(win.handle_event(
                AppEvent::PlaybackPositionTick {
                    position_ms: 1_100,
                    duration_ms: 180_000,
                },
                cx,
            ));
            assert!(!win.handle_event(
                AppEvent::PlaybackPositionTick {
                    position_ms: 1_500,
                    duration_ms: 180_000,
                },
                cx,
            ));
            assert!(win.handle_event(
                AppEvent::PlaybackPositionTick {
                    position_ms: 2_050,
                    duration_ms: 180_000,
                },
                cx,
            ));

            // Track and state updates always trigger repaint.
            let track = Track::new(TrackId::new("pip-1"), "PiP Track");
            assert!(win.handle_event(AppEvent::TrackChanged(Some(track)), cx));
            assert!(win.handle_event(
                AppEvent::PlayerStateChanged(PlayerSnapshot::default()),
                cx,
            ));
        });

        let _ = std::fs::remove_dir_all(&cover_dir);
    }
}
