use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Bounds, Context, IntoElement, ParentElement as _, Pixels, Render, Styled as _, Window,
};
use pear_core::{
    AppCommand, AppConfig, AppEvent, EventBus, PlayerSnapshot, QueueEntry, SearchFilter,
};
use tracing::error;

use crate::data::{CoverArtCache, UiDataClient};
use crate::router::{NavigationHistory, Route};
use crate::theme;
use crate::ui;

/// Active tab of the right drawer panel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RightPanelTab {
    #[default]
    Queue,
    Lyrics,
    Related,
}

impl RightPanelTab {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Queue => "Queue",
            Self::Lyrics => "Lyrics",
            Self::Related => "Related",
        }
    }
}

/// Active tab of the Library screen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LibraryTab {
    #[default]
    Playlists,
    Liked,
    Albums,
    Artists,
    History,
}

impl LibraryTab {
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &[
            Self::Playlists,
            Self::Liked,
            Self::Albums,
            Self::Artists,
            Self::History,
        ]
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Playlists => "Playlists",
            Self::Liked => "Liked Songs",
            Self::Albums => "Albums",
            Self::Artists => "Artists",
            Self::History => "History",
        }
    }
}

/// Main window shell for `pear-rs` (wrapped in `Root` via `gpui_kit::open_window`).
pub struct AppShell {
    pub bus: EventBus,
    pub data_client: UiDataClient,
    pub covers: CoverArtCache,
    pub history: NavigationHistory,
    pub snapshot: PlayerSnapshot,
    pub queue_entries: Vec<QueueEntry>,
    pub queue_current_index: Option<usize>,
    pub config: AppConfig,
    pub compact_sidebar: bool,
    pub right_panel_open: bool,
    pub right_panel_tab: RightPanelTab,
    pub library_tab: LibraryTab,
    pub search_filter: SearchFilter,
    pub selected_mood: Option<&'static str>,
    pub current_cover_accent: Option<[u8; 3]>,
    pub seek_bar_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub seek_scrub_ms: Option<u64>,
}

impl AppShell {
    pub fn new(
        bus: EventBus,
        config: AppConfig,
        data_client: UiDataClient,
        cx: &mut Context<Self>,
    ) -> Self {
        let compact_sidebar = config.theme.compact_sidebar;
        let event_rx = bus.subscribe_events();

        // Non-blocking event subscriber from the background Tokio runtime on the GPUI foreground thread.
        cx.spawn(async move |this, cx| {
            while let Ok(event) = event_rx.recv_async().await {
                let alive = this
                    .update(cx, |shell, cx| {
                        shell.handle_event(event, cx);
                        cx.notify();
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();

        Self {
            bus,
            data_client,
            covers: CoverArtCache::new(),
            history: NavigationHistory::new(Route::Home),
            snapshot: PlayerSnapshot::default(),
            queue_entries: Vec::new(),
            queue_current_index: None,
            config,
            compact_sidebar,
            right_panel_open: true,
            right_panel_tab: RightPanelTab::Queue,
            library_tab: LibraryTab::Playlists,
            search_filter: SearchFilter::All,
            selected_mood: None,
            current_cover_accent: None,
            seek_bar_bounds: Rc::new(Cell::new(Bounds::default())),
            seek_scrub_ms: None,
        }
    }

    pub fn dispatch(&self, command: AppCommand) {
        if let Err(err) = self.bus.send_command(command) {
            error!(%err, "failed to send command to EventBus");
        }
    }

    /// Returns a cached local cover path if ready, or starts a deduplicated background fetch.
    pub fn ensure_cover(&mut self, url: &str, cx: &mut Context<Self>) -> Option<&Path> {
        if self.covers.begin_load(url) {
            let url_owned = url.to_owned();
            let rx = self.data_client.fetch_cover_path(url_owned.clone());
            cx.spawn(async move |this, cx| {
                let path = rx.recv_async().await.ok().flatten();
                let _ = this.update(cx, |shell, cx| {
                    shell.covers.finish_load(url_owned, path);
                    cx.notify();
                });
            })
            .detach();
        }
        self.covers.get_ready(url).map(Path::new)
    }

    pub fn navigate(&mut self, route: Route, cx: &mut Context<Self>) {
        if self.history.navigate(route) {
            cx.notify();
        }
    }

    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        if self.history.go_back() {
            cx.notify();
        }
    }

    pub fn go_forward(&mut self, cx: &mut Context<Self>) {
        if self.history.go_forward() {
            cx.notify();
        }
    }

    pub fn toggle_compact_sidebar(&mut self, cx: &mut Context<Self>) {
        self.compact_sidebar = !self.compact_sidebar;
        self.config.theme.compact_sidebar = self.compact_sidebar;
        cx.notify();
    }

    pub fn toggle_dynamic_accent(&mut self, cx: &mut Context<Self>) {
        self.config.theme.dynamic_accent = !self.config.theme.dynamic_accent;
        if self.config.theme.dynamic_accent {
            if let Some(rgb) = self.current_cover_accent {
                theme::apply_accent_color(theme::rgb_to_accent_hsla(rgb), cx);
            }
        } else {
            theme::apply_accent_color(theme::pear_brand_accent(), cx);
        }
        self.dispatch(AppCommand::UpdateConfig(Box::new(self.config.clone())));
        cx.notify();
    }

    pub fn toggle_right_panel_tab(&mut self, tab: RightPanelTab, cx: &mut Context<Self>) {
        if self.right_panel_open && self.right_panel_tab == tab {
            self.right_panel_open = false;
        } else {
            self.right_panel_tab = tab;
            self.right_panel_open = true;
        }
        cx.notify();
    }

    pub fn close_right_panel(&mut self, cx: &mut Context<Self>) {
        if self.right_panel_open {
            self.right_panel_open = false;
            cx.notify();
        }
    }

    fn handle_event(&mut self, event: AppEvent, cx: &mut Context<Self>) {
        match event {
            AppEvent::PlayerStateChanged(snapshot) => {
                if let Some(url) = snapshot
                    .current_track
                    .as_ref()
                    .and_then(|t| t.best_thumbnail(256))
                    .map(|thumb| thumb.url.clone())
                {
                    let _ = self.ensure_cover(&url, cx);
                }
                self.snapshot = snapshot;
            }
            AppEvent::PlaybackPositionTick {
                position_ms,
                duration_ms,
            } => {
                self.snapshot.position_ms = position_ms;
                self.snapshot.duration_ms = duration_ms;
            }
            AppEvent::TrackChanged(track) => {
                self.seek_scrub_ms = None;
                if let Some(url) = track
                    .as_ref()
                    .and_then(|t| t.best_thumbnail(256))
                    .map(|thumb| thumb.url.clone())
                {
                    let _ = self.ensure_cover(&url, cx);
                } else if track.is_none() {
                    self.current_cover_accent = None;
                    if self.config.theme.dynamic_accent {
                        theme::apply_accent_color(theme::pear_brand_accent(), cx);
                    }
                }
                self.snapshot.current_track = track;
            }
            AppEvent::TrackAccentChanged { track_id, rgb } => {
                let matches_current = self
                    .snapshot
                    .current_track
                    .as_ref()
                    .is_some_and(|t| t.id == track_id);
                if matches_current {
                    self.current_cover_accent = Some(rgb);
                    if self.config.theme.dynamic_accent {
                        theme::apply_accent_color(theme::rgb_to_accent_hsla(rgb), cx);
                    }
                }
            }
            AppEvent::QueueChanged {
                entries,
                current_index,
            } => {
                self.queue_entries = entries;
                self.queue_current_index = current_index;
            }
            AppEvent::SponsorSegmentsLoaded { track_id, segments } => {
                if self
                    .snapshot
                    .current_track
                    .as_ref()
                    .is_some_and(|t| t.id == track_id)
                {
                    self.snapshot.sponsor_segments = segments;
                }
            }
            AppEvent::PluginToggled { plugin_id, enabled } => {
                self.config.set_plugin_enabled(plugin_id, enabled);
            }
            AppEvent::ConfigChanged(config) => {
                let prev_dynamic = self.config.theme.dynamic_accent;
                self.compact_sidebar = config.theme.compact_sidebar;
                self.config = *config;
                if self.config.theme.dynamic_accent != prev_dynamic {
                    if self.config.theme.dynamic_accent {
                        if let Some(rgb) = self.current_cover_accent {
                            theme::apply_accent_color(theme::rgb_to_accent_hsla(rgb), cx);
                        }
                    } else {
                        theme::apply_accent_color(theme::pear_brand_accent(), cx);
                    }
                }
            }
            AppEvent::Toast { .. } => {}
        }
    }
}

impl Render for AppShell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(ui::titlebar::render_titlebar(self, cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(ui::sidebar::render_sidebar(self, cx))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .overflow_hidden()
                            .child(ui::pages::render_active_page(self, cx)),
                    )
                    .when(self.right_panel_open, |row| {
                        row.child(ui::right_panel::render_right_panel(self, cx))
                    }),
            )
            .child(ui::player_bar::render_player_bar(self, cx))
    }
}
