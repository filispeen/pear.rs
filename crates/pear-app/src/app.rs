use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{Context, IntoElement, ParentElement as _, Render, Styled as _, Window};
use pear_core::{
    AppCommand, AppConfig, AppEvent, EventBus, PlayerSnapshot, QueueEntry, SearchFilter,
};
use tracing::error;

use crate::router::{NavigationHistory, Route};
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
}

impl AppShell {
    pub fn new(bus: EventBus, config: AppConfig, cx: &mut Context<Self>) -> Self {
        let compact_sidebar = config.theme.compact_sidebar;
        let event_rx = bus.subscribe_events();

        // Non-blocking event subscriber from the background Tokio runtime on the GPUI foreground thread.
        cx.spawn(async move |this, cx| {
            while let Ok(event) = event_rx.recv_async().await {
                let alive = this
                    .update(cx, |shell, cx| {
                        shell.handle_event(event);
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
        }
    }

    pub fn dispatch(&self, command: AppCommand) {
        if let Err(err) = self.bus.send_command(command) {
            error!(%err, "failed to send command to EventBus");
        }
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

    fn handle_event(&mut self, event: AppEvent) {
        match event {
            AppEvent::PlayerStateChanged(snapshot) => {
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
                self.snapshot.current_track = track;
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
                self.compact_sidebar = config.theme.compact_sidebar;
                self.config = *config;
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
