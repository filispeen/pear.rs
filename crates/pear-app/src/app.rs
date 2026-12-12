use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, RwLock};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Bounds, Context, Entity, FocusHandle, Focusable, Hsla,
    InteractiveElement as _, IntoElement, MouseMoveEvent, ParentElement as _, Pixels, Render,
    Styled as _, Subscription, TestSupportExt as _, Window, WindowBounds, actions, div, px,
};
use pear_core::{
    AlbumId, AppCommand, AppConfig, AppEvent, ArtistId, BotguardStatus, EventBus, PlaylistId,
    SearchFilter, ThemeMode, ToastLevel, WindowConfig,
};
use pear_plugins::{
    PluginDescriptor, PluginSettings, SettingKind, SharedLyricsStore, builtin_plugin_descriptors,
};
use tracing::error;

use crate::data::{LoadState, UiDataClient};
use crate::os_integration::{OsIntegration, OsShellSignal};
use crate::router::{NavigationHistory, Route};
use crate::stores::{CatalogStore, LibraryStore, PlayerStore};
use crate::theme;
use crate::ui;

actions!(
    pear_app,
    [
        OpenCommandPalette,
        CloseCommandPalette,
        TogglePlayPause,
        NextTrack,
        PreviousTrack,
        ToggleMute,
        NavigateBack,
        NavigateForward,
        GoHome,
        GoExplore,
        GoLibrary,
        GoSearch,
        GoSettings,
        GoPlugins,
        ToggleCompactSidebar,
        ToggleMiniPlayer,
        PaletteMoveUp,
        PaletteMoveDown,
    ]
);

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
            Self::Queue => "UP NEXT",
            Self::Lyrics => "LYRICS",
            Self::Related => "RELATED",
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

/// Captures and normalizes the current window geometry and maximized state for persistence.
fn extract_window_config(window: &Window) -> WindowConfig {
    let (bounds, maximized) = match window.window_bounds() {
        WindowBounds::Windowed(bounds) => (bounds, false),
        WindowBounds::Maximized(bounds) | WindowBounds::Fullscreen(bounds) => (bounds, true),
    };
    let width = bounds.size.width / px(1.0);
    let height = bounds.size.height / px(1.0);
    let x = bounds.origin.x / px(1.0);
    let y = bounds.origin.y / px(1.0);
    let mut cfg = WindowConfig {
        width,
        height,
        x: if x.is_finite() { Some(x) } else { None },
        y: if y.is_finite() { Some(y) } else { None },
        maximized: maximized || window.is_maximized(),
    };
    cfg.normalize();
    cfg
}

/// Main window shell for `pear-rs` (wrapped in `Root` via `gpui_kit::open_window`).
///
/// Owns navigation, chrome UI state, and layout composition while delegating domain state
/// to focused [`PlayerStore`], [`CatalogStore`], and [`LibraryStore`] GPUI entities.
pub struct AppShell {
    pub bus: EventBus,
    pub data_client: UiDataClient,
    pub player_store: Entity<PlayerStore>,
    pub catalog_store: Entity<CatalogStore>,
    pub library_store: Entity<LibraryStore>,
    pub player_bar_view: Entity<ui::player_bar::PlayerBarView>,
    pub right_panel_view: Entity<ui::right_panel::RightPanelView>,
    pub history: NavigationHistory,
    pub config: AppConfig,
    pub compact_sidebar: bool,
    pub mini_player_mode: bool,
    pub watch_page_open: bool,
    pub right_panel_open: bool,
    pub right_panel_tab: RightPanelTab,
    pub library_tab: LibraryTab,
    pub shelf_offsets: HashMap<String, usize>,
    pub search_input: Entity<InputState>,
    pub auth_cookie_input: Entity<InputState>,
    pub auth_advanced_expanded: bool,
    pub focus_handle: FocusHandle,
    pub palette_open: bool,
    pub palette_input: Entity<InputState>,
    pub palette_query: String,
    pub palette_selected_index: usize,
    pub seek_bar_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub seek_scrub_ms: Option<u64>,
    pub plugin_descriptors: Vec<PluginDescriptor>,
    pub expanded_plugin_id: Option<String>,
    pub plugin_text_inputs: HashMap<(String, String), Entity<InputState>>,
    pub plugin_secret_configured: HashMap<(String, String), bool>,
    pub audio_devices: Vec<pear_audio::AudioOutputDevice>,
    pub botguard_status: BotguardStatus,
    pub active_toast: Option<(u64, ToastLevel, String)>,
    toast_seq: u64,
    last_observed_track_id: Option<pear_core::TrackId>,
    last_observed_accent: Option<[u8; 3]>,
    last_observed_cover_revision: u64,
    last_observed_queue_revision: u64,
    last_observed_playback_speed: f32,
    window_bounds_save_gen: u64,
    #[cfg(test)]
    pub player_notify_count: Arc<std::sync::atomic::AtomicUsize>,
    pub(crate) os_integration: OsIntegration,
    _subscriptions: Vec<Subscription>,
}

impl AppShell {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        bus: EventBus,
        config: AppConfig,
        data_client: UiDataClient,
        lyrics_store: SharedLyricsStore,
        spectrum_analyzer: Option<pear_audio::SpectrumAnalyzer>,
        botguard_status: Arc<RwLock<BotguardStatus>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(
            bus,
            config,
            data_client,
            lyrics_store,
            spectrum_analyzer,
            botguard_status,
            true,
            true,
            window,
            cx,
        )
    }

    #[cfg(test)]
    pub fn new_headless(
        bus: EventBus,
        config: AppConfig,
        data_client: UiDataClient,
        lyrics_store: SharedLyricsStore,
        spectrum_analyzer: Option<pear_audio::SpectrumAnalyzer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(
            bus,
            config,
            data_client,
            lyrics_store,
            spectrum_analyzer,
            Arc::new(RwLock::new(BotguardStatus::NotFound)),
            false,
            false,
            window,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        bus: EventBus,
        config: AppConfig,
        data_client: UiDataClient,
        lyrics_store: SharedLyricsStore,
        spectrum_analyzer: Option<pear_audio::SpectrumAnalyzer>,
        botguard_status: Arc<RwLock<BotguardStatus>>,
        enable_os: bool,
        autoload_home: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let compact_sidebar = config.theme.compact_sidebar;
        let plugin_descriptors = builtin_plugin_descriptors(&config.plugins);
        let initial_botguard_status = botguard_status
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        let player_store = cx.new(|cx| {
            PlayerStore::new(
                bus.clone(),
                data_client.clone(),
                &config.plugins,
                lyrics_store,
                spectrum_analyzer,
                cx,
            )
        });
        let catalog_store = cx.new(|_| CatalogStore::new(data_client.clone(), player_store.clone()));
        let library_store = cx.new(|cx| {
            LibraryStore::new(
                bus.clone(),
                data_client.clone(),
                player_store.clone(),
                cx,
            )
        });

        let shell_weak = cx.entity().downgrade();
        let player_bar_view = cx.new(|cx| {
            ui::player_bar::PlayerBarView::new(
                bus.clone(),
                player_store.clone(),
                shell_weak.clone(),
                cx,
            )
        });
        let right_panel_view = cx.new(|cx| {
            ui::right_panel::RightPanelView::new(
                bus.clone(),
                player_store.clone(),
                catalog_store.clone(),
                shell_weak,
                RightPanelTab::Queue,
                cx,
            )
        });

        let player_obs = cx.observe(&player_store, |shell, player_entity, cx| {
            let (snap, cover_accent, cover_rev, queue_rev) = {
                let player = player_entity.read(cx);
                (
                    player.snapshot.clone(),
                    player.current_cover_accent,
                    player.cover_revision,
                    player.queue_revision,
                )
            };
            shell.config.audio.volume = snap.volume;
            shell.config.audio.muted = snap.muted;
            let speed_changed = (snap.playback_speed - shell.last_observed_playback_speed).abs() > 0.001;
            shell.config.audio.playback_speed = snap.playback_speed;
            if speed_changed {
                shell.last_observed_playback_speed = snap.playback_speed;
            }
            shell.os_integration.sync_snapshot(&snap);

            let mut needs_shell_notify = shell.mini_player_mode;

            let current_id = snap.current_track.as_ref().map(|t| t.id.clone());
            if current_id != shell.last_observed_track_id {
                shell.last_observed_track_id = current_id.clone();
                shell.seek_scrub_ms = None;
                if current_id.is_none() && shell.config.theme.dynamic_accent {
                    theme::apply_accent_color(theme::pear_brand_accent(), cx);
                }
                needs_shell_notify = true;
            }

            if cover_accent != shell.last_observed_accent {
                shell.last_observed_accent = cover_accent;
                if shell.config.theme.dynamic_accent {
                    let accent = cover_accent.map_or_else(
                        || shell.effective_static_accent(),
                        theme::rgb_to_accent_hsla,
                    );
                    theme::apply_accent_color(accent, cx);
                }
                needs_shell_notify = true;
            }

            if cover_rev != shell.last_observed_cover_revision {
                shell.last_observed_cover_revision = cover_rev;
                needs_shell_notify = true;
            }

            if queue_rev != shell.last_observed_queue_revision {
                shell.last_observed_queue_revision = queue_rev;
                if shell.palette_open || matches!(shell.history.current(), Route::Home) {
                    needs_shell_notify = true;
                }
            }

            if speed_changed && matches!(shell.history.current(), Route::Settings) {
                needs_shell_notify = true;
            }

            if needs_shell_notify {
                #[cfg(test)]
                shell
                    .player_notify_count
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                cx.notify();
            }
        });
        let catalog_obs = cx.observe(&catalog_store, |_, _, cx| cx.notify());
        let library_obs = cx.observe(&library_store, |_, _, cx| cx.notify());

        let event_rx = bus.subscribe_events();
        cx.spawn(async move |this, cx| {
            while let Ok(event) = event_rx.recv_async().await {
                if matches!(
                    event,
                    AppEvent::PlaybackPositionTick { .. }
                        | AppEvent::PlayerStateChanged(_)
                        | AppEvent::QueueChanged { .. }
                        | AppEvent::TrackAccentChanged { .. }
                        | AppEvent::SponsorSegmentsLoaded { .. }
                        | AppEvent::AuthStateChanged(_)
                        | AppEvent::LibrarySynced { .. }
                        | AppEvent::ArtistSubscriptionChanged { .. }
                        | AppEvent::LibraryItemSavedChanged { .. }
                        | AppEvent::LibraryChanged
                ) {
                    continue;
                }
                let alive = this
                    .update(cx, |shell, cx| {
                        if shell.handle_event(event, cx) {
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

        let search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search songs, albums, artists, or playlists...")
        });
        let search_sub = cx.subscribe_in(&search_input, window, |this, state, event, _, cx| {
            match event {
                InputEvent::Change => {
                    let query = state.read(cx).value().to_string();
                    this.on_search_query_changed(query, cx);
                }
                InputEvent::PressEnter { .. } => {
                    let query = state.read(cx).value().to_string();
                    this.submit_search(query, cx);
                }
                _ => {}
            }
        });

        let palette_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Type a command, route, or song name...")
        });
        let palette_sub =
            cx.subscribe_in(&palette_input, window, |this, state, event, window, cx| {
                match event {
                    InputEvent::Change => {
                        this.palette_query = state.read(cx).value().to_string();
                        this.palette_selected_index = 0;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => {
                        this.confirm_palette_selection(window, cx);
                    }
                    _ => {}
                }
            });

        let auth_cookie_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Paste Cookie header or Netscape cookies.txt (or file path)...")
                .masked(true)
        });

        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);

        #[cfg(test)]
        let os_integration = if enable_os {
            let (integration, os_signal_rx) = OsIntegration::initialize(window, bus.clone());
            cx.spawn(async move |_this, cx| {
                if let Ok(OsShellSignal::Quit) = os_signal_rx.recv_async().await {
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
            integration
        } else {
            OsIntegration::disabled()
        };

        #[cfg(not(test))]
        let os_integration = {
            let _ = enable_os;
            let (integration, os_signal_rx) = OsIntegration::initialize(window, bus.clone());
            cx.spawn(async move |_this, cx| {
                if let Ok(OsShellSignal::Quit) = os_signal_rx.recv_async().await {
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
            integration
        };

        let window_bounds_sub = cx.observe_window_bounds(window, |shell, window, cx| {
            shell.schedule_window_bounds_save(window, cx);
        });

        let weak = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = weak.update(cx, |s, _| {
                s.save_window_bounds_now(window);
                s.os_integration.shutdown();
            });
            cx.quit();
            true
        });
        let quit_sub = cx.on_app_quit(|this, _| {
            this.os_integration.shutdown();
            async {}
        });

        let mut shell = Self {
            bus,
            data_client,
            player_store,
            catalog_store,
            library_store,
            player_bar_view,
            right_panel_view,
            history: NavigationHistory::new(Route::Home),
            config,
            compact_sidebar,
            mini_player_mode: false,
            watch_page_open: false,
            right_panel_open: false,
            right_panel_tab: RightPanelTab::Queue,
            library_tab: LibraryTab::Playlists,
            shelf_offsets: HashMap::new(),
            search_input,
            auth_cookie_input,
            auth_advanced_expanded: false,
            focus_handle,
            palette_open: false,
            palette_input,
            palette_query: String::new(),
            palette_selected_index: 0,
            seek_bar_bounds: Rc::new(Cell::new(Bounds::default())),
            seek_scrub_ms: None,
            plugin_descriptors,
            expanded_plugin_id: None,
            plugin_text_inputs: HashMap::new(),
            plugin_secret_configured: HashMap::new(),
            audio_devices: Vec::new(),
            botguard_status: initial_botguard_status,
            active_toast: None,
            toast_seq: 0,
            last_observed_track_id: None,
            last_observed_accent: None,
            last_observed_cover_revision: 0,
            last_observed_queue_revision: 0,
            last_observed_playback_speed: 1.0,
            window_bounds_save_gen: 0,
            #[cfg(test)]
            player_notify_count: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            os_integration,
            _subscriptions: vec![
                player_obs,
                catalog_obs,
                library_obs,
                search_sub,
                palette_sub,
                window_bounds_sub,
                quit_sub,
            ],
        };
        if enable_os {
            shell.refresh_audio_devices(cx);
        }
        if autoload_home {
            shell.load_home(cx);
        }
        shell
    }

    pub fn dispatch(&self, command: AppCommand) {
        if let Err(err) = self.bus.send_command(command) {
            error!(%err, "failed to send command to EventBus");
        }
    }

    fn schedule_window_bounds_save(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.window_bounds_save_gen = self.window_bounds_save_gen.saturating_add(1);
        let next = extract_window_config(window);
        if next == self.config.window {
            return;
        }
        let save_gen = self.window_bounds_save_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(500))
                .await;
            let _ = this.update(cx, |shell, _cx| {
                if shell.window_bounds_save_gen == save_gen && shell.config.window != next {
                    shell.config.window = next.clone();
                    shell.dispatch(AppCommand::SaveWindowBounds(next));
                }
            });
        })
        .detach();
    }

    pub fn save_window_bounds_now(&mut self, window: &Window) {
        self.window_bounds_save_gen = self.window_bounds_save_gen.saturating_add(1);
        let next = extract_window_config(window);
        self.config.window = next.clone();
        self.dispatch(AppCommand::SaveWindowBounds(next));
    }

    #[must_use]
    pub fn is_plugin_enabled(&self, plugin_id: &str) -> bool {
        self.plugin_descriptors
            .iter()
            .find(|d| d.meta.id == plugin_id)
            .is_some_and(|d| d.enabled)
    }

    #[must_use]
    pub fn plugin_settings(&self, plugin_id: &str) -> Option<&PluginSettings> {
        self.plugin_descriptors
            .iter()
            .find(|d| d.meta.id == plugin_id)
            .map(|d| &d.settings)
    }

    pub fn navigate(&mut self, route: Route, cx: &mut Context<Self>) {
        let was_watch = self.watch_page_open;
        self.watch_page_open = false;
        if was_watch {
            self.player_bar_view.update(cx, |_, cx| cx.notify());
        }
        if self.history.navigate(route) {
            self.on_route_activated(cx);
            cx.notify();
        } else if was_watch {
            cx.notify();
        }
    }

    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        if self.history.go_back() {
            self.on_route_activated(cx);
            cx.notify();
        }
    }

    pub fn go_forward(&mut self, cx: &mut Context<Self>) {
        if self.history.go_forward() {
            self.on_route_activated(cx);
            cx.notify();
        }
    }

    fn on_route_activated(&mut self, cx: &mut Context<Self>) {
        let route = self.history.current().clone();
        match route.clone() {
            Route::Home => {
                let needs_load = matches!(
                    self.catalog_store.read(cx).home_sections,
                    LoadState::Idle | LoadState::Error(_)
                );
                if needs_load {
                    self.load_home(cx);
                } else {
                    self.catalog_store
                        .update(cx, |store, cx| store.prefetch_route_covers(&route, cx));
                }
            }
            Route::Explore => {
                let (charts_active, charts_country, needs_load) = {
                    let catalog = self.catalog_store.read(cx);
                    let sections = if catalog.charts_active {
                        &catalog.charts_sections
                    } else {
                        &catalog.explore_sections
                    };
                    (
                        catalog.charts_active,
                        catalog.charts_country.clone(),
                        matches!(sections, LoadState::Idle | LoadState::Error(_)),
                    )
                };
                if needs_load {
                    if charts_active {
                        self.load_charts(charts_country, cx);
                    } else {
                        self.load_explore(cx);
                    }
                } else {
                    self.catalog_store
                        .update(cx, |store, cx| store.prefetch_route_covers(&route, cx));
                }
            }
            Route::Library => {
                self.load_library(cx);
            }
            Route::Album(id) => {
                let already_loaded = matches!(
                    &self.catalog_store.read(cx).active_album,
                    LoadState::Loaded(album) if album.id == id
                );
                if !already_loaded {
                    self.load_album(id, cx);
                } else {
                    self.catalog_store
                        .update(cx, |store, cx| store.prefetch_route_covers(&route, cx));
                }
            }
            Route::Playlist(id) => {
                let already_loaded = matches!(
                    &self.catalog_store.read(cx).active_playlist,
                    LoadState::Loaded(pl) if pl.id == id
                );
                if !already_loaded {
                    self.load_playlist(id, cx);
                } else {
                    self.catalog_store
                        .update(cx, |store, cx| store.prefetch_route_covers(&route, cx));
                }
            }
            Route::Artist(id) => {
                let already_loaded = matches!(
                    &self.catalog_store.read(cx).active_artist,
                    LoadState::Loaded(artist) if artist.id == id
                );
                if !already_loaded {
                    self.load_artist(id, cx);
                } else {
                    self.catalog_store
                        .update(cx, |store, cx| store.prefetch_route_covers(&route, cx));
                }
            }
            Route::Search => {
                self.catalog_store
                    .update(cx, |store, cx| store.prefetch_route_covers(&route, cx));
            }
            Route::Settings | Route::Plugins => {}
        }
    }

    pub fn load_home(&mut self, cx: &mut Context<Self>) {
        self.catalog_store.update(cx, |store, cx| store.load_home(cx));
    }

    pub fn load_charts(&mut self, country: Option<String>, cx: &mut Context<Self>) {
        self.catalog_store.update(cx, |catalog, cx| {
            catalog.load_charts(country, cx);
        });
    }

    pub fn load_explore(&mut self, cx: &mut Context<Self>) {
        self.catalog_store
            .update(cx, |store, cx| store.load_explore(cx));
    }

    pub fn select_mood(&mut self, mood_id: Option<String>, cx: &mut Context<Self>) {
        self.catalog_store
            .update(cx, |store, cx| store.select_mood(mood_id, cx));
    }

    pub fn load_library(&mut self, cx: &mut Context<Self>) {
        self.library_store
            .update(cx, |store, cx| store.load_library(cx));
    }

    pub fn on_search_query_changed(&mut self, query: String, cx: &mut Context<Self>) {
        self.catalog_store
            .update(cx, |store, cx| store.on_search_query_changed(query, cx));
    }

    pub fn submit_search(&mut self, query: String, cx: &mut Context<Self>) {
        self.catalog_store
            .update(cx, |store, cx| store.submit_search(query, cx));
    }

    pub fn set_search_filter(&mut self, filter: SearchFilter, cx: &mut Context<Self>) {
        self.catalog_store
            .update(cx, |store, cx| store.set_search_filter(filter, cx));
    }

    pub fn load_album(&mut self, id: AlbumId, cx: &mut Context<Self>) {
        self.catalog_store
            .update(cx, |store, cx| store.load_album(id, cx));
    }

    pub fn load_playlist(&mut self, id: PlaylistId, cx: &mut Context<Self>) {
        self.catalog_store
            .update(cx, |store, cx| store.load_playlist(id, cx));
    }

    pub fn load_artist(&mut self, id: ArtistId, cx: &mut Context<Self>) {
        self.catalog_store
            .update(cx, |store, cx| store.load_artist(id, cx));
    }

    pub fn open_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette_open = true;
        self.palette_query.clear();
        self.palette_selected_index = 0;
        self.palette_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        let handle = self.palette_input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    pub fn close_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette_open {
            self.palette_open = false;
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    pub fn palette_move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let count = {
            let player = self.player_store.read(cx);
            ui::command_palette::build_palette_entries(&self.palette_query, &player.queue_entries)
                .len()
        };
        if count == 0 {
            self.palette_selected_index = 0;
        } else {
            let current = self.palette_selected_index.min(count - 1) as isize;
            let next = (current + delta).rem_euclid(count as isize) as usize;
            self.palette_selected_index = next;
        }
        cx.notify();
    }

    pub fn confirm_palette_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entries = {
            let player = self.player_store.read(cx);
            ui::command_palette::build_palette_entries(&self.palette_query, &player.queue_entries)
        };
        if let Some(entry) = entries.get(self.palette_selected_index).or_else(|| entries.first()) {
            let action = entry.action.clone();
            self.execute_palette_action(action, window, cx);
        } else {
            self.close_command_palette(window, cx);
        }
    }

    pub fn execute_palette_action(
        &mut self,
        action: ui::command_palette::PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_command_palette(window, cx);
        match action {
            ui::command_palette::PaletteAction::Navigate(route) => {
                self.navigate(route, cx);
            }
            ui::command_palette::PaletteAction::GoBack => {
                self.go_back(cx);
            }
            ui::command_palette::PaletteAction::GoForward => {
                self.go_forward(cx);
            }
            ui::command_palette::PaletteAction::Command(cmd) => {
                self.dispatch(cmd);
            }
            ui::command_palette::PaletteAction::ToggleCompactSidebar => {
                self.toggle_compact_sidebar(cx);
            }
            ui::command_palette::PaletteAction::ToggleMiniPlayer => {
                self.toggle_mini_player_mode(cx);
            }
            ui::command_palette::PaletteAction::OpenPipWindow => {
                self.open_pip_window(cx);
            }
            ui::command_palette::PaletteAction::ToggleTheme => {
                self.toggle_theme_mode(cx);
            }
            ui::command_palette::PaletteAction::SearchCatalog(query) => {
                self.navigate(Route::Search, cx);
                self.search_input.update(cx, |input, cx| {
                    input.set_value(query.clone(), window, cx);
                });
                self.submit_search(query, cx);
            }
        }
    }

    #[must_use]
    pub fn effective_static_accent(&self) -> Hsla {
        self.config
            .theme
            .custom_accent_rgb
            .map_or_else(theme::pear_brand_accent, theme::rgb_to_accent_hsla)
    }

    pub fn submit_cookie_header(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.auth_cookie_input.read(cx).value().to_string();
        if raw.trim().is_empty() {
            return;
        }
        self.dispatch(AppCommand::SaveCookieHeader(raw));
        self.auth_cookie_input.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
    }

    pub fn submit_cookies_txt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.auth_cookie_input.read(cx).value().to_string();
        if raw.trim().is_empty() {
            return;
        }
        self.dispatch(AppCommand::ImportCookiesTxt(raw));
        self.auth_cookie_input.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
    }

    pub fn start_browser_sign_in(&mut self) {
        self.dispatch(AppCommand::StartBrowserSignIn);
    }

    pub fn cancel_browser_sign_in(&mut self) {
        self.dispatch(AppCommand::CancelBrowserSignIn);
    }

    pub fn import_firefox_cookies(&mut self) {
        self.dispatch(AppCommand::ImportFirefoxCookies { profile_path: None });
    }

    pub fn toggle_auth_advanced(&mut self, cx: &mut Context<Self>) {
        self.auth_advanced_expanded = !self.auth_advanced_expanded;
        cx.notify();
    }

    pub fn refresh_auth(&mut self) {
        self.dispatch(AppCommand::RefreshAuth);
    }

    pub fn sign_out(&mut self) {
        self.dispatch(AppCommand::SignOut);
    }

    pub fn set_theme_mode(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        self.config.theme.mode = mode;
        let cover_accent = self.player_store.read(cx).current_cover_accent;
        let accent = if self.config.theme.dynamic_accent {
            cover_accent.map_or_else(|| self.effective_static_accent(), theme::rgb_to_accent_hsla)
        } else {
            self.effective_static_accent()
        };
        theme::apply_theme_mode(mode, cx);
        theme::apply_accent_color(accent, cx);
        self.dispatch(AppCommand::UpdateConfig(Box::new(self.config.clone())));
        cx.notify();
    }

    pub fn toggle_theme_mode(&mut self, cx: &mut Context<Self>) {
        let next_mode = if cx.theme().mode.is_dark() {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        };
        self.set_theme_mode(next_mode, cx);
    }

    pub fn set_custom_accent(&mut self, rgb: Option<[u8; 3]>, cx: &mut Context<Self>) {
        self.config.theme.dynamic_accent = false;
        self.config.theme.custom_accent_rgb = rgb;
        theme::apply_accent_color(self.effective_static_accent(), cx);
        self.dispatch(AppCommand::UpdateConfig(Box::new(self.config.clone())));
        cx.notify();
    }

    /// Updates the horizontal carousel start offset for a browse shelf.
    pub fn set_shelf_offset(&mut self, key: String, offset: usize, cx: &mut Context<Self>) {
        let current = self.shelf_offsets.get(&key).copied().unwrap_or(0);
        if offset != current {
            self.shelf_offsets.insert(key, offset);
            cx.notify();
        }
    }

    pub fn toggle_compact_sidebar(&mut self, cx: &mut Context<Self>) {
        self.compact_sidebar = !self.compact_sidebar;
        self.config.theme.compact_sidebar = self.compact_sidebar;
        self.dispatch(AppCommand::UpdateConfig(Box::new(self.config.clone())));
        cx.notify();
    }

    pub fn toggle_mini_player_mode(&mut self, cx: &mut Context<Self>) {
        self.toggle_mini_player_mode_inner(true, cx);
    }

    pub fn toggle_mini_player_mode_from_bar(&mut self, cx: &mut Context<Self>) {
        self.toggle_mini_player_mode_inner(false, cx);
    }

    /// Toggles the full-window YouTube Music Watch / Now Playing view from the bottom player bar.
    pub fn toggle_watch_page_from_bar(&mut self, cx: &mut Context<Self>) {
        self.watch_page_open = !self.watch_page_open;
        cx.notify();
    }

    fn toggle_mini_player_mode_inner(&mut self, notify_bar: bool, cx: &mut Context<Self>) {
        self.mini_player_mode = !self.mini_player_mode;
        if notify_bar {
            self.player_bar_view.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
    }

    pub fn open_pip_window(&self, cx: &mut Context<Self>) {
        ui::mini_player::open_pip_window(self.bus.clone(), self.player_store.clone(), cx);
    }

    pub fn update_plugin_setting(
        &mut self,
        plugin_id: &str,
        key: &str,
        value: serde_json::Value,
    ) {
        self.dispatch(AppCommand::UpdatePluginSetting {
            plugin_id: plugin_id.to_owned(),
            key: key.to_owned(),
            value,
        });
    }

    pub fn open_plugin_config(
        &mut self,
        plugin_id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.expanded_plugin_id.as_deref() == Some(plugin_id) {
            self.expanded_plugin_id = None;
            cx.notify();
            return;
        }
        self.expanded_plugin_id = Some(plugin_id.to_owned());

        let descriptor = self
            .plugin_descriptors
            .iter()
            .find(|d| d.meta.id == plugin_id)
            .cloned();
        if let Some(desc) = descriptor {
            for field in desc.schema {
                let SettingKind::Text {
                    default,
                    placeholder,
                    secret,
                } = field.kind
                else {
                    continue;
                };
                let key = field.key;
                let map_key = (plugin_id.to_owned(), key.to_owned());
                let input = if let Some(existing) = self.plugin_text_inputs.get(&map_key) {
                    existing.clone()
                } else {
                    let created =
                        cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
                    let sub = cx.subscribe_in(
                        &created,
                        window,
                        move |this, _state, event, window, cx| {
                            if matches!(event, InputEvent::PressEnter { .. }) {
                                this.save_plugin_text_setting(plugin_id, key, secret, window, cx);
                            }
                        },
                    );
                    self._subscriptions.push(sub);
                    self.plugin_text_inputs.insert(map_key, created.clone());
                    created
                };

                if secret {
                    input.update(cx, |state, cx| {
                        state.set_value("", window, cx);
                    });
                    self.dispatch(AppCommand::QueryPluginSecretStatus {
                        plugin_id: plugin_id.to_owned(),
                        key: key.to_owned(),
                    });
                } else {
                    let current = desc.settings.get_str(key, default).to_owned();
                    input.update(cx, |state, cx| {
                        state.set_value(current, window, cx);
                    });
                }
            }
        }
        cx.notify();
    }

    pub fn save_plugin_text_setting(
        &mut self,
        plugin_id: &'static str,
        key: &'static str,
        secret: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let map_key = (plugin_id.to_owned(), key.to_owned());
        let Some(input) = self.plugin_text_inputs.get(&map_key).cloned() else {
            return;
        };
        let val = input.read(cx).value().to_string();
        if !secret {
            self.update_plugin_setting(plugin_id, key, serde_json::json!(val));
            return;
        }
        if val.is_empty() {
            return;
        }
        input.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
        self.dispatch(AppCommand::SavePluginSecret {
            plugin_id: plugin_id.to_owned(),
            key: key.to_owned(),
            value: val,
        });
    }

    pub fn clear_plugin_secret(&mut self, plugin_id: &'static str, key: &'static str) {
        self.dispatch(AppCommand::ClearPluginSecret {
            plugin_id: plugin_id.to_owned(),
            key: key.to_owned(),
        });
    }

    pub fn refresh_audio_devices(&mut self, cx: &mut Context<Self>) {
        let rx = self.data_client.fetch_output_devices();
        cx.spawn(async move |this, cx| {
            if let Ok(devices) = rx.recv_async().await {
                let _ = this.update(cx, |shell, cx| {
                    shell.audio_devices = devices;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn select_audio_device(&mut self, device_id: Option<String>, cx: &mut Context<Self>) {
        if self.config.audio.preferred_device == device_id {
            return;
        }
        self.config.audio.preferred_device = device_id;
        self.dispatch(AppCommand::UpdateConfig(Box::new(self.config.clone())));
        cx.notify();
    }

    pub fn dismiss_toast(&mut self, cx: &mut Context<Self>) {
        if self.active_toast.take().is_some() {
            cx.notify();
        }
    }

    pub fn toggle_dynamic_accent(&mut self, cx: &mut Context<Self>) {
        self.config.theme.dynamic_accent = !self.config.theme.dynamic_accent;
        if self.config.theme.dynamic_accent {
            if let Some(rgb) = self.player_store.read(cx).current_cover_accent {
                theme::apply_accent_color(theme::rgb_to_accent_hsla(rgb), cx);
            }
        } else {
            theme::apply_accent_color(self.effective_static_accent(), cx);
        }
        self.dispatch(AppCommand::UpdateConfig(Box::new(self.config.clone())));
        cx.notify();
    }

    pub fn ensure_related_loaded(&mut self, cx: &mut Context<Self>) {
        let track_id = self
            .player_store
            .read(cx)
            .snapshot
            .current_track
            .as_ref()
            .map(|t| t.id.clone());
        self.catalog_store.update(cx, |catalog, cx| {
            if let Some(id) = track_id {
                catalog.load_related(id, false, cx);
            } else {
                catalog.clear_related(cx);
            }
        });
    }

    pub fn reload_related(&mut self, cx: &mut Context<Self>) {
        let track_id = self
            .player_store
            .read(cx)
            .snapshot
            .current_track
            .as_ref()
            .map(|t| t.id.clone());
        self.catalog_store.update(cx, |catalog, cx| {
            if let Some(id) = track_id {
                catalog.load_related(id, true, cx);
            } else {
                catalog.clear_related(cx);
            }
        });
    }

    pub fn sync_right_panel_tab_from_panel(&mut self, tab: RightPanelTab, cx: &mut Context<Self>) {
        self.right_panel_tab = tab;
        if tab == RightPanelTab::Related {
            self.ensure_related_loaded(cx);
        }
        self.player_bar_view.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    #[cfg(test)]
    pub fn toggle_right_panel_tab(&mut self, tab: RightPanelTab, cx: &mut Context<Self>) {
        self.toggle_right_panel_tab_inner(tab, true, cx);
    }

    pub fn toggle_right_panel_tab_from_bar(&mut self, tab: RightPanelTab, cx: &mut Context<Self>) {
        self.toggle_right_panel_tab_inner(tab, false, cx);
    }

    fn toggle_right_panel_tab_inner(
        &mut self,
        tab: RightPanelTab,
        notify_bar: bool,
        cx: &mut Context<Self>,
    ) {
        if self.right_panel_open && self.right_panel_tab == tab {
            self.right_panel_open = false;
        } else {
            self.right_panel_tab = tab;
            self.right_panel_open = true;
            self.right_panel_view.update(cx, |panel, cx| panel.set_tab(tab, cx));
            if tab == RightPanelTab::Related {
                self.ensure_related_loaded(cx);
            }
        }
        if notify_bar {
            self.player_bar_view.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
    }

    pub fn close_right_panel(&mut self, cx: &mut Context<Self>) {
        if self.right_panel_open || self.watch_page_open {
            self.right_panel_open = false;
            self.watch_page_open = false;
            self.player_bar_view.update(cx, |_, cx| cx.notify());
            cx.notify();
        }
    }

    /// Handles shell-level [`AppEvent`]s and returns `true` when `AppShell` itself needs a repaint.
    fn handle_event(&mut self, event: AppEvent, cx: &mut Context<Self>) -> bool {
        match event {
            AppEvent::PluginToggled { plugin_id, enabled } => {
                self.config.set_plugin_enabled(plugin_id.clone(), enabled);
                if let Some(desc) = self
                    .plugin_descriptors
                    .iter_mut()
                    .find(|d| d.meta.id == plugin_id)
                {
                    desc.enabled = enabled;
                }
                self.player_bar_view.update(cx, |_, cx| cx.notify());
                true
            }
            AppEvent::PluginsStateChanged(plugins_cfg) => {
                self.config.plugins = plugins_cfg;
                self.plugin_descriptors = builtin_plugin_descriptors(&self.config.plugins);
                self.player_bar_view.update(cx, |_, cx| cx.notify());
                true
            }
            AppEvent::PluginSecretStatusChanged {
                plugin_id,
                key,
                configured,
            } => {
                self.plugin_secret_configured
                    .insert((plugin_id, key), configured);
                true
            }
            AppEvent::ConfigChanged(config) => {
                let prev_mode = self.config.theme.mode;
                let prev_dynamic = self.config.theme.dynamic_accent;
                let prev_custom_accent = self.config.theme.custom_accent_rgb;
                let plugins_changed = self.config.plugins != config.plugins;
                self.compact_sidebar = config.theme.compact_sidebar;
                self.config = *config;
                if plugins_changed {
                    self.plugin_descriptors = builtin_plugin_descriptors(&self.config.plugins);
                    self.player_bar_view.update(cx, |_, cx| cx.notify());
                }
                let mode_changed = self.config.theme.mode != prev_mode;
                let accent_changed = self.config.theme.dynamic_accent != prev_dynamic
                    || self.config.theme.custom_accent_rgb != prev_custom_accent;
                if mode_changed {
                    theme::apply_theme_mode(self.config.theme.mode, cx);
                }
                if mode_changed || accent_changed {
                    let cover_accent = self.player_store.read(cx).current_cover_accent;
                    let accent = if self.config.theme.dynamic_accent {
                        cover_accent.map_or_else(
                            || self.effective_static_accent(),
                            theme::rgb_to_accent_hsla,
                        )
                    } else {
                        self.effective_static_accent()
                    };
                    theme::apply_accent_color(accent, cx);
                }
                true
            }
            AppEvent::Toast { level, message } => {
                self.toast_seq = self.toast_seq.saturating_add(1);
                let seq = self.toast_seq;
                self.active_toast = Some((seq, level, message));
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(4))
                        .await;
                    let _ = this.update(cx, |shell, cx| {
                        if shell
                            .active_toast
                            .as_ref()
                            .is_some_and(|(id, _, _)| *id == seq)
                        {
                            shell.active_toast = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
                true
            }
            AppEvent::BotguardStatusChanged(status) => {
                self.botguard_status = status;
                true
            }
            AppEvent::TrackChanged(track) => {
                match track {
                    Some(t) => {
                        if self.right_panel_open && self.right_panel_tab == RightPanelTab::Related {
                            self.catalog_store.update(cx, |catalog, cx| {
                                catalog.load_related(t.id, false, cx);
                            });
                        }
                    }
                    None => {
                        self.catalog_store.update(cx, |catalog, cx| {
                            catalog.clear_related(cx);
                        });
                    }
                }
                false
            }
            AppEvent::PlayerStateChanged(_)
            | AppEvent::PlaybackPositionTick { .. }
            | AppEvent::TrackAccentChanged { .. }
            | AppEvent::QueueChanged { .. }
            | AppEvent::SponsorSegmentsLoaded { .. }
            | AppEvent::DownloadTrackRequested(_)
            | AppEvent::AuthStateChanged(_)
            | AppEvent::LibrarySynced { .. }
            | AppEvent::ArtistSubscriptionChanged { .. }
            | AppEvent::LibraryItemSavedChanged { .. }
            | AppEvent::LibraryChanged => false,
        }
    }
}

impl ui::seek_bar::SeekBarHost for AppShell {
    fn player_store(&self) -> &Entity<PlayerStore> {
        &self.player_store
    }

    fn seek_bar_bounds(&self) -> &Rc<Cell<Bounds<Pixels>>> {
        &self.seek_bar_bounds
    }

    fn seek_scrub_ms(&self) -> Option<u64> {
        self.seek_scrub_ms
    }

    fn set_seek_scrub_ms(&mut self, value: Option<u64>) {
        self.seek_scrub_ms = value;
    }

    fn dispatch_seek_command(&self, command: AppCommand) {
        self.dispatch(command);
    }
}

impl Focusable for AppShell {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for AppShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .relative()
            .size_full()
            .key_context("PearShell")
            .track_focus(&self.focus_handle)
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                if this.mini_player_mode && this.seek_scrub_ms.is_some() {
                    ui::seek_bar::handle_seek_scrub_move(this, event, cx);
                } else if this.player_bar_view.read(cx).is_scrubbing() {
                    this.player_bar_view.update(cx, |bar, cx| {
                        ui::seek_bar::handle_seek_scrub_move(bar, event, cx);
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &OpenCommandPalette, window, cx| {
                if this.palette_open {
                    this.close_command_palette(window, cx);
                } else {
                    this.open_command_palette(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &TogglePlayPause, _, _| {
                this.dispatch(AppCommand::TogglePlayPause);
            }))
            .on_action(cx.listener(|this, _: &NextTrack, _, _| {
                this.dispatch(AppCommand::NextTrack);
            }))
            .on_action(cx.listener(|this, _: &PreviousTrack, _, _| {
                this.dispatch(AppCommand::PreviousTrack);
            }))
            .on_action(cx.listener(|this, _: &ToggleMute, _, _| {
                this.dispatch(AppCommand::ToggleMute);
            }))
            .on_action(cx.listener(|this, _: &NavigateBack, _, cx| {
                this.go_back(cx);
            }))
            .on_action(cx.listener(|this, _: &NavigateForward, _, cx| {
                this.go_forward(cx);
            }))
            .on_action(cx.listener(|this, _: &GoHome, _, cx| {
                this.navigate(Route::Home, cx);
            }))
            .on_action(cx.listener(|this, _: &GoExplore, _, cx| {
                this.navigate(Route::Explore, cx);
            }))
            .on_action(cx.listener(|this, _: &GoLibrary, _, cx| {
                this.navigate(Route::Library, cx);
            }))
            .on_action(cx.listener(|this, _: &GoSearch, _, cx| {
                this.navigate(Route::Search, cx);
            }))
            .on_action(cx.listener(|this, _: &GoSettings, _, cx| {
                this.navigate(Route::Settings, cx);
            }))
            .on_action(cx.listener(|this, _: &GoPlugins, _, cx| {
                this.navigate(Route::Plugins, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleCompactSidebar, _, cx| {
                this.toggle_compact_sidebar(cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleMiniPlayer, _, cx| {
                this.toggle_mini_player_mode(cx);
            }))
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(ui::titlebar::render_titlebar(self, window, cx))
            .when(self.mini_player_mode, |root| {
                root.child(ui::mini_player::render_compact_mini_player(self, cx))
            })
            .when(!self.mini_player_mode, |root| {
                root.child(
                    h_flex()
                        .items_stretch()
                        .flex_1()
                        .min_h_0()
                        .overflow_hidden()
                        .child(ui::sidebar::render_sidebar(self, cx))
                        .when(self.watch_page_open, |row| {
                            row.child(ui::pages::render_watch_page(self, cx))
                        })
                        .when(!self.watch_page_open, |row| {
                            row.child(
                                v_flex()
                                    .flex_1()
                                    .h_full()
                                    .min_w_0()
                                    .min_h_0()
                                    .overflow_hidden()
                                    .child(ui::pages::render_active_page(self, cx)),
                            )
                            .when(self.right_panel_open, |row| {
                                row.child(self.right_panel_view.clone())
                            })
                        }),
                )
                .child(self.player_bar_view.clone())
            })
            .when_some(self.active_toast.clone(), |root, (_seq, level, message)| {
                let tag = match level {
                    ToastLevel::Info => "INFO",
                    ToastLevel::Success => "OK",
                    ToastLevel::Warning => "WARN",
                    ToastLevel::Error => "ERR",
                };
                root.child(
                    h_flex()
                        .id("active-toast")
                        .test_support()
                        .absolute()
                        .right(px(16.0))
                        .bottom(px(96.0))
                        .max_w(px(420.0))
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .bg(cx.theme().secondary)
                        .border_1()
                        .border_color(cx.theme().primary)
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().primary)
                                .child(tag),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_xs()
                                .text_color(cx.theme().foreground)
                                .child(message),
                        )
                        .child(
                            Button::new("toast-dismiss")
                                .ghost()
                                .xsmall()
                                .label("Dismiss")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dismiss_toast(cx);
                                })),
                        ),
                )
            })
            .when(self.palette_open, |root| {
                root.child(ui::command_palette::render_command_palette(self, cx))
            })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use flume::Receiver;
    use gpui_kit::base::Root;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
    use pear_core::{
        Album, AlbumId, AppCommand, AppConfig, AppEvent, Artist, ArtistId, BrowseSection,
        EventBus, PlaybackStatus, PlayerSnapshot, Playlist, PlaylistId, QueueEntry, SearchFilter,
        SearchResults, Track, TrackId,
    };
    use pear_plugins::new_shared_lyrics_store;
    use pear_storage::{CoverCache, StorageDb};
    use pear_ytm::{
        AudioQuality, LyricsResult, MoodCategory, ResolvedAudioStream, YtmError, YtmFuture,
        YtmProvider,
    };
    use reqwest::Client;

    use super::{AppShell, RightPanelTab};
    use crate::data::UiDataClient;
    use crate::router::Route;

    static UI_TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_cover_dir() -> PathBuf {
        let seq = UI_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("pear-ui-test-{}-{seq}", std::process::id()))
    }

    struct HeadlessStubProvider;

    impl YtmProvider for HeadlessStubProvider {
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

    struct HeadlessHarness {
        visual_cx: VisualTestContext,
        shell: Entity<AppShell>,
        bus: EventBus,
        cmd_rx: Receiver<AppCommand>,
        _runtime: Arc<tokio::runtime::Runtime>,
        cover_dir: PathBuf,
    }

    impl Drop for HeadlessHarness {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.cover_dir);
        }
    }

    fn setup_headless_shell(cx: &mut TestAppContext) -> HeadlessHarness {
        cx.update(|cx| {
            gpui_kit::init(cx);
        });

        let Ok(runtime) = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
        else {
            panic!("failed to build test Tokio runtime");
        };
        let runtime = Arc::new(runtime);

        let (bus, cmd_rx) = EventBus::new();
        let Ok(db) = StorageDb::open_in_memory() else {
            panic!("failed to open in-memory StorageDb");
        };
        let cover_dir = temp_cover_dir();
        let Ok(cover_cache) = CoverCache::new(cover_dir.clone(), 4 * 1024 * 1024, 256) else {
            panic!("failed to initialize test CoverCache");
        };
        let Ok(http_client) = Client::builder().user_agent("pear-rs-ui-test/0.1").build() else {
            panic!("failed to build test HTTP client");
        };
        let provider: Arc<dyn YtmProvider> = Arc::new(HeadlessStubProvider);
        let data_client = UiDataClient::new(
            runtime.handle().clone(),
            provider,
            db,
            cover_cache,
            http_client,
        );

        let mut shell_slot: Option<Entity<AppShell>> = None;
        let bus_clone = bus.clone();
        let window_handle = cx.add_window(|window, cx| {
            let view = cx.new(|cx| {
                AppShell::new_headless(
                    bus_clone,
                    AppConfig::default(),
                    data_client,
                    new_shared_lyrics_store(),
                    None,
                    window,
                    cx,
                )
            });
            shell_slot = Some(view.clone());
            Root::new(view, window, cx)
        });

        let Some(shell) = shell_slot else {
            panic!("headless window did not construct AppShell");
        };
        let visual_cx = VisualTestContext::from_window(window_handle.into(), cx);
        visual_cx.run_until_parked();

        HeadlessHarness {
            visual_cx,
            shell,
            bus,
            cmd_rx,
            _runtime: runtime,
            cover_dir,
        }
    }

    #[gpui_kit::test]
    async fn headless_shell_renders_landmarks_and_navigates_routes(cx: &mut TestAppContext) {
        let mut h = setup_headless_shell(cx);

        h.visual_cx.update(|window, cx| {
            assert!(
                window
                    .try_find("main-sidebar")
                    .is_some_and(|snapshot| snapshot.visible()),
                "main-sidebar landmark should be rendered and visible"
            );
            assert!(
                window
                    .try_find("player-bar")
                    .is_some_and(|snapshot| snapshot.visible()),
                "player-bar landmark should be rendered and visible"
            );

            h.shell.update(cx, |shell, cx| {
                shell.navigate(Route::Explore, cx);
                shell.navigate(Route::Plugins, cx);
                shell.navigate(Route::Settings, cx);
                assert_eq!(shell.history.current(), &Route::Settings);

                shell.go_back(cx);
                assert_eq!(shell.history.current(), &Route::Plugins);

                shell.go_forward(cx);
                assert_eq!(shell.history.current(), &Route::Settings);

                shell.toggle_right_panel_tab(RightPanelTab::Lyrics, cx);
                assert!(shell.right_panel_open);
                assert_eq!(shell.right_panel_tab, RightPanelTab::Lyrics);

                shell.toggle_mini_player_mode(cx);
                assert!(shell.mini_player_mode);
            });
        });

        h.visual_cx.run_until_parked();

        h.visual_cx.update(|window, cx| {
            assert!(
                window.try_find("main-sidebar").is_none(),
                "main-sidebar should be hidden in compact mini-player mode"
            );
            h.shell.update(cx, |shell, cx| {
                shell.toggle_mini_player_mode(cx);
                assert!(!shell.mini_player_mode);
            });
        });

        h.visual_cx.run_until_parked();

        h.visual_cx.update(|window, _cx| {
            assert!(
                window
                    .try_find("main-sidebar")
                    .is_some_and(|snapshot| snapshot.visible()),
                "main-sidebar should reappear after leaving mini-player mode"
            );
        });
    }

    #[gpui_kit::test]
    async fn headless_shell_handles_events_command_palette_and_plugin_toggle(
        cx: &mut TestAppContext,
    ) {
        let mut h = setup_headless_shell(cx);

        let track = Track::new(TrackId::new("ui-track-1"), "Headless Track");
        let snapshot = PlayerSnapshot {
            status: PlaybackStatus::Playing,
            current_track: Some(track.clone()),
            position_ms: 15_000,
            duration_ms: 180_000,
            ..PlayerSnapshot::default()
        };

        h.bus
            .publish_event(AppEvent::TrackChanged(Some(track.clone())));
        h.bus.publish_event(AppEvent::PlayerStateChanged(snapshot));
        h.bus.publish_event(AppEvent::QueueChanged {
            entries: vec![QueueEntry::new(track)],
            current_index: Some(0),
        });
        h.visual_cx.run_until_parked();

        h.visual_cx.update(|window, cx| {
            h.shell.update(cx, |shell, cx| {
                {
                    let player = shell.player_store.read(cx);
                    assert_eq!(
                        player.snapshot.current_track.as_ref().map(|t| t.id.as_str()),
                        Some("ui-track-1")
                    );
                    assert_eq!(player.queue_entries.len(), 1);
                    assert_eq!(player.queue_current_index, Some(0));
                }

                shell.open_command_palette(window, cx);
                assert!(shell.palette_open);
                shell.close_command_palette(window, cx);
                assert!(!shell.palette_open);

                assert!(!shell.is_plugin_enabled("downloader"));
            });
        });

        h.bus.publish_event(AppEvent::PluginToggled {
            plugin_id: "downloader".to_owned(),
            enabled: true,
        });
        h.visual_cx.run_until_parked();

        h.visual_cx.update(|_window, cx| {
            h.shell.update(cx, |shell, _cx| {
                assert!(shell.is_plugin_enabled("downloader"));
                shell.update_plugin_setting(
                    "downloader",
                    "embed_metadata",
                    serde_json::json!(false),
                );
            });
        });

        let mut saw_plugin_setting_cmd = false;
        while let Ok(cmd) = h.cmd_rx.try_recv() {
            if matches!(
                cmd,
                AppCommand::UpdatePluginSetting {
                    ref plugin_id,
                    ref key,
                    ..
                } if plugin_id == "downloader" && key == "embed_metadata"
            ) {
                saw_plugin_setting_cmd = true;
            }
        }
        assert!(
            saw_plugin_setting_cmd,
            "updating a plugin setting should dispatch AppCommand::UpdatePluginSetting"
        );

        h.bus.publish_event(AppEvent::Toast {
            level: pear_core::ToastLevel::Success,
            message: "Download complete".to_owned(),
        });
        h.visual_cx.run_until_parked();

        h.visual_cx.update(|window, cx| {
            assert!(
                window
                    .try_find("active-toast")
                    .is_some_and(|snapshot| snapshot.visible()),
                "active-toast should render when AppEvent::Toast is published"
            );
            h.shell.update(cx, |shell, cx| {
                shell.dismiss_toast(cx);
                assert!(shell.active_toast.is_none());
            });
        });
    }

    #[gpui_kit::test]
    async fn headless_shell_persists_theme_mode_compact_sidebar_and_custom_accent(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::component::ActiveTheme as _;
        use pear_core::ThemeMode;

        use crate::theme;

        let mut h = setup_headless_shell(cx);

        h.visual_cx.update(|_window, cx| {
            h.shell.update(cx, |shell, cx| {
                shell.set_theme_mode(ThemeMode::Light, cx);
                assert_eq!(shell.config.theme.mode, ThemeMode::Light);
                assert!(!cx.theme().mode.is_dark());

                shell.toggle_compact_sidebar(cx);
                assert!(shell.compact_sidebar);
                assert!(shell.config.theme.compact_sidebar);

                let ocean = [28, 134, 248];
                shell.set_custom_accent(Some(ocean), cx);
                assert!(!shell.config.theme.dynamic_accent);
                assert_eq!(shell.config.theme.custom_accent_rgb, Some(ocean));
                assert_eq!(cx.theme().primary, theme::rgb_to_accent_hsla(ocean));

                let cover_rgb = [31, 193, 117];
                shell.player_store.update(cx, |player, _| {
                    player.current_cover_accent = Some(cover_rgb);
                });
                shell.toggle_dynamic_accent(cx);
                assert!(shell.config.theme.dynamic_accent);
                assert_eq!(cx.theme().primary, theme::rgb_to_accent_hsla(cover_rgb));

                shell.toggle_dynamic_accent(cx);
                assert!(!shell.config.theme.dynamic_accent);
                assert_eq!(cx.theme().primary, theme::rgb_to_accent_hsla(ocean));
            });
        });

        let mut update_configs = Vec::new();
        while let Ok(cmd) = h.cmd_rx.try_recv() {
            if let AppCommand::UpdateConfig(cfg) = cmd {
                update_configs.push(*cfg);
            }
        }
        assert!(
            update_configs.len() >= 5,
            "theme, compact_sidebar, custom accent, and dynamic_accent toggles must dispatch UpdateConfig"
        );
        let Some(last_cfg) = update_configs.last() else {
            panic!("expected at least one UpdateConfig command");
        };
        assert_eq!(last_cfg.theme.mode, ThemeMode::Light);
        assert!(last_cfg.theme.compact_sidebar);
        assert!(!last_cfg.theme.dynamic_accent);
        assert_eq!(last_cfg.theme.custom_accent_rgb, Some([28, 134, 248]));

        let mut restored = AppConfig::default();
        restored.theme.mode = ThemeMode::Dark;
        restored.theme.compact_sidebar = false;
        restored.theme.dynamic_accent = false;
        restored.theme.custom_accent_rgb = Some([245, 162, 20]);
        h.bus
            .publish_event(AppEvent::ConfigChanged(Box::new(restored)));
        h.visual_cx.run_until_parked();

        h.visual_cx.update(|_window, cx| {
            h.shell.update(cx, |shell, cx| {
                assert_eq!(shell.config.theme.mode, ThemeMode::Dark);
                assert!(cx.theme().mode.is_dark());
                assert!(!shell.compact_sidebar);
                assert_eq!(
                    cx.theme().primary,
                    theme::rgb_to_accent_hsla([245, 162, 20])
                );
            });
        });
    }

    #[gpui_kit::test]
    async fn headless_shell_dispatches_plugin_text_and_secret_commands(cx: &mut TestAppContext) {
        use gpui_kit::component::input::InputEvent;

        let mut h = setup_headless_shell(cx);

        h.visual_cx.update(|window, cx| {
            h.shell.update(cx, |shell, cx| {
                shell.open_plugin_config("scrobbler", window, cx);
                assert_eq!(shell.expanded_plugin_id.as_deref(), Some("scrobbler"));
                assert!(
                    shell
                        .plugin_text_inputs
                        .contains_key(&("scrobbler".to_owned(), "lastfm_api_key".to_owned()))
                );
                assert!(
                    shell
                        .plugin_text_inputs
                        .contains_key(&("scrobbler".to_owned(), "lastfm_api_secret".to_owned()))
                );

                // Non-secret text setting dispatches UpdatePluginSetting.
                let Some(api_key_input) = shell
                    .plugin_text_inputs
                    .get(&("scrobbler".to_owned(), "lastfm_api_key".to_owned()))
                    .cloned()
                else {
                    panic!("expected lastfm_api_key InputState");
                };
                api_key_input.update(cx, |state, cx| {
                    state.set_value("test-api-key-1", window, cx);
                });
                shell.save_plugin_text_setting("scrobbler", "lastfm_api_key", false, window, cx);

                // PressEnter subscription also dispatches UpdatePluginSetting.
                api_key_input.update(cx, |state, cx| {
                    state.set_value("test-api-key-enter", window, cx);
                    cx.emit(InputEvent::PressEnter {
                        secondary: false,
                        shift: false,
                    });
                });

                // Secret setting: empty Save is a no-op; non-empty clears input and dispatches SavePluginSecret.
                shell.save_plugin_text_setting("scrobbler", "lastfm_api_secret", true, window, cx);
                let Some(secret_input) = shell
                    .plugin_text_inputs
                    .get(&("scrobbler".to_owned(), "lastfm_api_secret".to_owned()))
                    .cloned()
                else {
                    panic!("expected lastfm_api_secret InputState");
                };
                secret_input.update(cx, |state, cx| {
                    state.set_value("super-secret-value", window, cx);
                });
                shell.save_plugin_text_setting("scrobbler", "lastfm_api_secret", true, window, cx);
                assert!(
                    secret_input.read(cx).value().is_empty(),
                    "secret InputState must be cleared immediately on Save"
                );

                shell.clear_plugin_secret("scrobbler", "lastfm_api_secret");
            });
        });
        h.visual_cx.run_until_parked();

        let mut saw_query = false;
        let mut saw_text_save = false;
        let mut saw_enter_save = false;
        let mut saw_secret_save = false;
        let mut saw_secret_clear = false;
        while let Ok(cmd) = h.cmd_rx.try_recv() {
            match cmd {
                AppCommand::QueryPluginSecretStatus {
                    plugin_id,
                    key,
                } if plugin_id == "scrobbler" && key == "lastfm_api_secret" => {
                    saw_query = true;
                }
                AppCommand::UpdatePluginSetting {
                    plugin_id,
                    key,
                    value,
                } if plugin_id == "scrobbler" && key == "lastfm_api_key" => {
                    if value == serde_json::json!("test-api-key-1") {
                        saw_text_save = true;
                    } else if value == serde_json::json!("test-api-key-enter") {
                        saw_enter_save = true;
                    }
                }
                AppCommand::SavePluginSecret {
                    plugin_id,
                    key,
                    value,
                } if plugin_id == "scrobbler"
                    && key == "lastfm_api_secret"
                    && value == "super-secret-value" =>
                {
                    saw_secret_save = true;
                }
                AppCommand::ClearPluginSecret { plugin_id, key }
                    if plugin_id == "scrobbler" && key == "lastfm_api_secret" =>
                {
                    saw_secret_clear = true;
                }
                _ => {}
            }
        }
        assert!(saw_query, "opening config must dispatch QueryPluginSecretStatus");
        assert!(saw_text_save, "saving text setting must dispatch UpdatePluginSetting");
        assert!(saw_enter_save, "PressEnter must dispatch UpdatePluginSetting");
        assert!(saw_secret_save, "saving secret must dispatch SavePluginSecret");
        assert!(saw_secret_clear, "clearing secret must dispatch ClearPluginSecret");

        // Secret status events update UI state cleanly.
        h.bus.publish_event(AppEvent::PluginSecretStatusChanged {
            plugin_id: "scrobbler".to_owned(),
            key: "lastfm_api_secret".to_owned(),
            configured: true,
        });
        h.visual_cx.run_until_parked();
        h.visual_cx.update(|_window, cx| {
            assert_eq!(
                h.shell
                    .read(cx)
                    .plugin_secret_configured
                    .get(&("scrobbler".to_owned(), "lastfm_api_secret".to_owned()))
                    .copied(),
                Some(true)
            );
        });
    }

    #[gpui_kit::test]
    async fn headless_shell_tracks_auth_state_and_dispatches_auth_commands(
        cx: &mut TestAppContext,
    ) {
        let mut h = setup_headless_shell(cx);

        let profile = pear_core::UserProfile {
            name: "Ada Lovelace".to_owned(),
            handle: Some("@ada".to_owned()),
            email: Some("ada@example.com".to_owned()),
            avatar_url: None,
        };
        h.bus.publish_event(AppEvent::AuthStateChanged(pear_core::AuthState::SignedIn(
            Some(profile.clone()),
        )));
        h.visual_cx.run_until_parked();

        h.visual_cx.update(|_window, cx| {
            assert_eq!(
                h.shell.read(cx).library_store.read(cx).auth_state,
                pear_core::AuthState::SignedIn(Some(profile.clone()))
            );
        });

        h.visual_cx.update(|window, cx| {
            h.shell.update(cx, |s, cx| {
                s.navigate(Route::Settings, cx);
                s.auth_cookie_input.update(cx, |state, cx| {
                    state.set_value("SAPISID=abc; SID=def", window, cx);
                });
                s.submit_cookie_header(window, cx);
                assert!(s.auth_cookie_input.read(cx).value().is_empty());

                s.auth_cookie_input.update(cx, |state, cx| {
                    state.set_value(".youtube.com\tTRUE\t/\tTRUE\t0\tSAPISID\txyz", window, cx);
                });
                s.submit_cookies_txt(window, cx);
                assert!(!s.auth_advanced_expanded);
                s.toggle_auth_advanced(cx);
                assert!(s.auth_advanced_expanded);

                s.start_browser_sign_in();
                s.cancel_browser_sign_in();
                s.import_firefox_cookies();
                s.refresh_auth();
                s.sign_out();
            });
        });

        h.bus.publish_event(AppEvent::AuthStateChanged(
            pear_core::AuthState::SigningIn {
                browser_name: "Microsoft Edge".to_owned(),
            },
        ));
        h.visual_cx.run_until_parked();
        h.visual_cx.update(|_window, cx| {
            assert_eq!(
                h.shell.read(cx).library_store.read(cx).auth_state,
                pear_core::AuthState::SigningIn {
                    browser_name: "Microsoft Edge".to_owned()
                }
            );
        });

        h.bus.publish_event(AppEvent::AuthStateChanged(pear_core::AuthState::Expired));
        h.visual_cx.run_until_parked();
        h.visual_cx.update(|_window, cx| {
            assert_eq!(
                h.shell.read(cx).library_store.read(cx).auth_state,
                pear_core::AuthState::Expired
            );
        });

        let mut cmds = Vec::new();
        while let Ok(cmd) = h.cmd_rx.try_recv() {
            cmds.push(cmd);
        }
        assert!(cmds.iter().any(|c| matches!(c, AppCommand::SaveCookieHeader(v) if v == "SAPISID=abc; SID=def")));
        assert!(cmds.iter().any(|c| matches!(c, AppCommand::ImportCookiesTxt(_))));
        assert!(cmds.iter().any(|c| matches!(c, AppCommand::StartBrowserSignIn)));
        assert!(cmds.iter().any(|c| matches!(c, AppCommand::CancelBrowserSignIn)));
        assert!(cmds.iter().any(|c| matches!(c, AppCommand::ImportFirefoxCookies { profile_path: None })));
        assert!(cmds.iter().any(|c| matches!(c, AppCommand::RefreshAuth)));
        assert!(cmds.iter().any(|c| matches!(c, AppCommand::SignOut)));
    }

    #[gpui_kit::test]
    async fn headless_shell_skips_root_render_on_position_ticks_and_persists_window_bounds(
        cx: &mut TestAppContext,
    ) {
        let mut h = setup_headless_shell(cx);

        let track = Track::new(TrackId::new("granular-track-1"), "Granular Track");
        h.bus
            .publish_event(AppEvent::TrackChanged(Some(track.clone())));
        h.bus.publish_event(AppEvent::PlayerStateChanged(PlayerSnapshot {
            status: PlaybackStatus::Playing,
            current_track: Some(track),
            position_ms: 1_000,
            duration_ms: 180_000,
            ..PlayerSnapshot::default()
        }));
        h.visual_cx.run_until_parked();

        let (shell_notifies, bar_notifies) = h.visual_cx.update(|_window, cx| {
            let shell = h.shell.read(cx);
            (
                shell.player_notify_count.clone(),
                shell.player_bar_view.read(cx).notify_count.clone(),
            )
        });
        let shell_before = shell_notifies.load(Ordering::Relaxed);
        let bar_before = bar_notifies.load(Ordering::Relaxed);

        // Pure playback position ticks must notify PlayerBarView without notifying AppShell.
        for sec in 2..=6 {
            h.bus.publish_event(AppEvent::PlaybackPositionTick {
                position_ms: sec * 1_000,
                duration_ms: 180_000,
            });
        }
        h.visual_cx.run_until_parked();

        let shell_after = shell_notifies.load(Ordering::Relaxed);
        let bar_after = bar_notifies.load(Ordering::Relaxed);
        assert_eq!(
            shell_before, shell_after,
            "AppShell must not emit cx.notify() on pure PlaybackPositionTick updates"
        );
        assert!(
            bar_after > bar_before,
            "PlayerBarView must receive notifications on PlaybackPositionTick updates"
        );
        h.visual_cx.update(|window, cx| {
            assert_eq!(
                h.shell.read(cx).player_store.read(cx).snapshot.position_ms,
                6_000
            );
            h.shell.update(cx, |shell, _cx| {
                shell.save_window_bounds_now(window);
            });
        });

        let mut saved_window = None;
        while let Ok(cmd) = h.cmd_rx.try_recv() {
            if let AppCommand::SaveWindowBounds(cfg) = cmd {
                saved_window = Some(cfg);
            }
        }
        let Some(cfg) = saved_window else {
            panic!("expected AppCommand::SaveWindowBounds");
        };
        assert!(cfg.width >= pear_core::MIN_WINDOW_WIDTH);
        assert!(cfg.height >= pear_core::MIN_WINDOW_HEIGHT);
    }
}
