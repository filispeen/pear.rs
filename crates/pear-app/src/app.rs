use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Bounds, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Render, Styled as _, Subscription, Window, actions,
};
use pear_core::{
    Album, AlbumId, AppCommand, AppConfig, AppEvent, Artist, ArtistId, BrowseItem, BrowseSection,
    EventBus, PlayerSnapshot, Playlist, PlaylistId, PlaylistSummary, QueueEntry, SearchFilter,
    SearchResults,
};
use pear_plugins::{PluginContext, PluginManager, SharedLyricsStore, new_shared_lyrics_store};
use pear_storage::HistoryEntry;
use pear_ytm::MoodCategory;
use tracing::error;

use crate::data::{CoverArtCache, LoadState, UiDataClient};
use crate::os_integration::{OsIntegration, OsShellSignal};
use crate::router::{NavigationHistory, Route};
use crate::theme;
use crate::ui;
use crate::ui::track_list::pick_thumbnail_url;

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
    pub mini_player_mode: bool,
    pub right_panel_open: bool,
    pub right_panel_tab: RightPanelTab,
    pub library_tab: LibraryTab,
    pub search_input: Entity<InputState>,
    pub search_query: String,
    pub search_filter: SearchFilter,
    pub search_suggestions: Vec<String>,
    pub search_results: LoadState<SearchResults>,
    pub home_sections: LoadState<Vec<BrowseSection>>,
    pub explore_sections: LoadState<Vec<BrowseSection>>,
    pub explore_moods: Vec<MoodCategory>,
    pub active_mood_id: Option<String>,
    pub local_playlists: Vec<PlaylistSummary>,
    pub play_history: Vec<HistoryEntry>,
    pub active_album: LoadState<Album>,
    pub active_playlist: LoadState<Playlist>,
    pub active_artist: LoadState<Artist>,
    pub current_cover_accent: Option<[u8; 3]>,
    pub focus_handle: FocusHandle,
    pub palette_open: bool,
    pub palette_input: Entity<InputState>,
    pub palette_query: String,
    pub palette_selected_index: usize,
    pub seek_bar_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub seek_scrub_ms: Option<u64>,
    pub plugin_manager: PluginManager,
    plugin_ctx: PluginContext,
    pub lyrics_store: SharedLyricsStore,
    pub visualizer_bars: Vec<f32>,
    spectrum_analyzer: Option<pear_audio::SpectrumAnalyzer>,
    pub expanded_plugin_id: Option<String>,
    os_integration: OsIntegration,
    search_gen: u64,
    suggest_gen: u64,
    _subscriptions: Vec<Subscription>,
}

impl AppShell {
    pub fn new(
        bus: EventBus,
        config: AppConfig,
        data_client: UiDataClient,
        dsp_tx: Option<flume::Sender<pear_audio::DspCommand>>,
        spectrum_analyzer: Option<pear_audio::SpectrumAnalyzer>,
        window: &mut Window,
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

        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);

        let lyrics_store = new_shared_lyrics_store();
        let plugin_ctx = PluginContext::new(bus.clone(), dsp_tx)
            .with_runtime(data_client.runtime_handle().clone())
            .with_http_client(data_client.http_client().clone())
            .with_ytm_provider(std::sync::Arc::clone(data_client.provider()))
            .with_db(data_client.db().clone())
            .with_secrets(pear_storage::SecretVault::system())
            .with_cover_cache(data_client.cover_cache().clone());
        let mut plugin_manager = PluginManager::new();
        pear_plugins::register_builtin_plugins(&mut plugin_manager, lyrics_store.clone());
        plugin_manager.apply_config(&config, &plugin_ctx);

        let (os_integration, os_signal_rx) = OsIntegration::initialize(window, bus.clone());
        cx.spawn(async move |_this, cx| {
            if let Ok(OsShellSignal::Quit) = os_signal_rx.recv_async().await {
                cx.update(|cx| cx.quit());
            }
        })
        .detach();

        let mut shell = Self {
            bus,
            data_client,
            covers: CoverArtCache::new(),
            history: NavigationHistory::new(Route::Home),
            snapshot: PlayerSnapshot::default(),
            queue_entries: Vec::new(),
            queue_current_index: None,
            config,
            compact_sidebar,
            mini_player_mode: false,
            right_panel_open: true,
            right_panel_tab: RightPanelTab::Queue,
            library_tab: LibraryTab::Playlists,
            search_input,
            search_query: String::new(),
            search_filter: SearchFilter::All,
            search_suggestions: Vec::new(),
            search_results: LoadState::Idle,
            home_sections: LoadState::Idle,
            explore_sections: LoadState::Idle,
            explore_moods: Vec::new(),
            active_mood_id: None,
            local_playlists: Vec::new(),
            play_history: Vec::new(),
            active_album: LoadState::Idle,
            active_playlist: LoadState::Idle,
            active_artist: LoadState::Idle,
            current_cover_accent: None,
            focus_handle,
            palette_open: false,
            palette_input,
            palette_query: String::new(),
            palette_selected_index: 0,
            seek_bar_bounds: Rc::new(Cell::new(Bounds::default())),
            seek_scrub_ms: None,
            plugin_manager,
            plugin_ctx,
            lyrics_store,
            visualizer_bars: Vec::new(),
            spectrum_analyzer,
            expanded_plugin_id: None,
            os_integration,
            search_gen: 0,
            suggest_gen: 0,
            _subscriptions: vec![search_sub, palette_sub],
        };
        shell.load_home(cx);
        shell
    }

    pub fn dispatch(&self, command: AppCommand) {
        if let Err(err) = self.bus.send_command(command) {
            error!(%err, "failed to send command to EventBus");
        }
    }

    pub fn request_download(&self, track: pear_core::Track) {
        self.bus
            .publish_event(AppEvent::DownloadTrackRequested(track));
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
        self.covers.get_ready(url).map(PathBuf::as_path)
    }

    pub fn navigate(&mut self, route: Route, cx: &mut Context<Self>) {
        if self.history.navigate(route) {
            self.on_route_activated(cx);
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
        match self.history.current().clone() {
            Route::Home => {
                if matches!(self.home_sections, LoadState::Idle | LoadState::Error(_)) {
                    self.load_home(cx);
                }
            }
            Route::Explore => {
                if matches!(self.explore_sections, LoadState::Idle | LoadState::Error(_)) {
                    self.load_explore(cx);
                }
            }
            Route::Library => {
                self.load_library(cx);
            }
            Route::Album(id) => {
                let already_loaded = matches!(
                    &self.active_album,
                    LoadState::Loaded(album) if album.id == id
                );
                if !already_loaded {
                    self.load_album(id, cx);
                }
            }
            Route::Playlist(id) => {
                let already_loaded = matches!(
                    &self.active_playlist,
                    LoadState::Loaded(pl) if pl.id == id
                );
                if !already_loaded {
                    self.load_playlist(id, cx);
                }
            }
            Route::Artist(id) => {
                let already_loaded = matches!(
                    &self.active_artist,
                    LoadState::Loaded(artist) if artist.id == id
                );
                if !already_loaded {
                    self.load_artist(id, cx);
                }
            }
            Route::Search | Route::Settings | Route::Plugins => {}
        }
    }

    pub fn load_home(&mut self, cx: &mut Context<Self>) {
        self.home_sections = LoadState::Loading;
        let rx = self.data_client.fetch_home();
        cx.spawn(async move |this, cx| {
            let res = rx
                .recv_async()
                .await
                .unwrap_or_else(|_| Err("Home fetch cancelled".to_owned()));
            let _ = this.update(cx, |shell, cx| {
                match res {
                    Ok(sections) => {
                        shell.prefetch_sections_covers(&sections, cx);
                        shell.home_sections = LoadState::Loaded(sections);
                    }
                    Err(err) => {
                        shell.home_sections = LoadState::Error(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn load_explore(&mut self, cx: &mut Context<Self>) {
        self.active_mood_id = None;
        self.explore_sections = LoadState::Loading;
        let rx = self.data_client.fetch_explore();
        cx.spawn(async move |this, cx| {
            let res = rx
                .recv_async()
                .await
                .unwrap_or_else(|_| Err("Explore fetch cancelled".to_owned()));
            let _ = this.update(cx, |shell, cx| {
                match res {
                    Ok((sections, moods)) => {
                        shell.prefetch_sections_covers(&sections, cx);
                        shell.explore_moods = moods;
                        shell.explore_sections = LoadState::Loaded(sections);
                    }
                    Err(err) => {
                        shell.explore_sections = LoadState::Error(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn select_mood(&mut self, mood_id: Option<String>, cx: &mut Context<Self>) {
        let Some(id) = mood_id else {
            self.load_explore(cx);
            return;
        };
        self.active_mood_id = Some(id.clone());
        self.explore_sections = LoadState::Loading;
        let rx = self.data_client.fetch_mood_playlists(id);
        cx.spawn(async move |this, cx| {
            let res = rx
                .recv_async()
                .await
                .unwrap_or_else(|_| Err("Mood fetch cancelled".to_owned()));
            let _ = this.update(cx, |shell, cx| {
                match res {
                    Ok(sections) => {
                        shell.prefetch_sections_covers(&sections, cx);
                        shell.explore_sections = LoadState::Loaded(sections);
                    }
                    Err(err) => {
                        shell.explore_sections = LoadState::Error(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn load_library(&mut self, cx: &mut Context<Self>) {
        let rx = self.data_client.fetch_library_local();
        cx.spawn(async move |this, cx| {
            if let Ok((playlists, history)) = rx.recv_async().await {
                let _ = this.update(cx, |shell, cx| {
                    shell.local_playlists = playlists;
                    shell.play_history = history;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn on_search_query_changed(&mut self, query: String, cx: &mut Context<Self>) {
        self.search_query = query.clone();
        self.suggest_gen = self.suggest_gen.wrapping_add(1);
        let generation = self.suggest_gen;
        let trimmed = query.trim().to_owned();
        if trimmed.len() < 2 {
            self.search_suggestions.clear();
            cx.notify();
            return;
        }
        let rx = self.data_client.fetch_search_suggestions(trimmed);
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(suggestions)) = rx.recv_async().await {
                let _ = this.update(cx, |shell, cx| {
                    if shell.suggest_gen == generation {
                        shell.search_suggestions = suggestions;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
        cx.notify();
    }

    pub fn submit_search(&mut self, query: String, cx: &mut Context<Self>) {
        let trimmed = query.trim().to_owned();
        self.search_query = trimmed.clone();
        self.search_suggestions.clear();
        if trimmed.is_empty() {
            self.search_results = LoadState::Idle;
            cx.notify();
            return;
        }
        self.search_gen = self.search_gen.wrapping_add(1);
        let generation = self.search_gen;
        self.search_results = LoadState::Loading;
        let filter = self.search_filter;
        let rx = self.data_client.fetch_search(trimmed, filter);
        cx.spawn(async move |this, cx| {
            let res = rx
                .recv_async()
                .await
                .unwrap_or_else(|_| Err("Search cancelled".to_owned()));
            let _ = this.update(cx, |shell, cx| {
                if shell.search_gen != generation {
                    return;
                }
                match res {
                    Ok(results) => {
                        let cover_urls: Vec<String> = results
                            .albums
                            .iter()
                            .filter_map(|a| pick_thumbnail_url(&a.thumbnails, 256).map(str::to_owned))
                            .chain(
                                results
                                    .playlists
                                    .iter()
                                    .filter_map(|p| pick_thumbnail_url(&p.thumbnails, 256).map(str::to_owned)),
                            )
                            .chain(
                                results
                                    .artists
                                    .iter()
                                    .filter_map(|a| pick_thumbnail_url(&a.thumbnails, 256).map(str::to_owned)),
                            )
                            .take(24)
                            .collect();
                        for url in cover_urls {
                            let _ = shell.ensure_cover(&url, cx);
                        }
                        shell.search_results = LoadState::Loaded(results);
                    }
                    Err(err) => {
                        shell.search_results = LoadState::Error(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn set_search_filter(&mut self, filter: SearchFilter, cx: &mut Context<Self>) {
        if self.search_filter == filter {
            return;
        }
        self.search_filter = filter;
        if !self.search_query.trim().is_empty() {
            let q = self.search_query.clone();
            self.submit_search(q, cx);
        } else {
            cx.notify();
        }
    }

    pub fn load_album(&mut self, id: AlbumId, cx: &mut Context<Self>) {
        self.active_album = LoadState::Loading;
        let rx = self.data_client.fetch_album(id);
        cx.spawn(async move |this, cx| {
            let res = rx
                .recv_async()
                .await
                .unwrap_or_else(|_| Err("Album fetch cancelled".to_owned()));
            let _ = this.update(cx, |shell, cx| {
                match res {
                    Ok(album) => {
                        if let Some(url) = pick_thumbnail_url(&album.thumbnails, 256) {
                            let url_owned = url.to_owned();
                            let _ = shell.ensure_cover(&url_owned, cx);
                        }
                        shell.active_album = LoadState::Loaded(album);
                    }
                    Err(err) => {
                        shell.active_album = LoadState::Error(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn load_playlist(&mut self, id: PlaylistId, cx: &mut Context<Self>) {
        self.active_playlist = LoadState::Loading;
        let rx = self.data_client.fetch_playlist(id);
        cx.spawn(async move |this, cx| {
            let res = rx
                .recv_async()
                .await
                .unwrap_or_else(|_| Err("Playlist fetch cancelled".to_owned()));
            let _ = this.update(cx, |shell, cx| {
                match res {
                    Ok(playlist) => {
                        if let Some(url) = pick_thumbnail_url(&playlist.thumbnails, 256) {
                            let url_owned = url.to_owned();
                            let _ = shell.ensure_cover(&url_owned, cx);
                        }
                        shell.active_playlist = LoadState::Loaded(playlist);
                    }
                    Err(err) => {
                        shell.active_playlist = LoadState::Error(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn load_artist(&mut self, id: ArtistId, cx: &mut Context<Self>) {
        self.active_artist = LoadState::Loading;
        let rx = self.data_client.fetch_artist(id);
        cx.spawn(async move |this, cx| {
            let res = rx
                .recv_async()
                .await
                .unwrap_or_else(|_| Err("Artist fetch cancelled".to_owned()));
            let _ = this.update(cx, |shell, cx| {
                match res {
                    Ok(artist) => {
                        if let Some(url) = pick_thumbnail_url(&artist.thumbnails, 256) {
                            let url_owned = url.to_owned();
                            let _ = shell.ensure_cover(&url_owned, cx);
                        }
                        let album_urls: Vec<String> = artist
                            .albums
                            .iter()
                            .chain(artist.singles.iter())
                            .filter_map(|a| pick_thumbnail_url(&a.thumbnails, 256).map(str::to_owned))
                            .take(20)
                            .collect();
                        for url in album_urls {
                            let _ = shell.ensure_cover(&url, cx);
                        }
                        shell.active_artist = LoadState::Loaded(artist);
                    }
                    Err(err) => {
                        shell.active_artist = LoadState::Error(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn prefetch_sections_covers(&mut self, sections: &[BrowseSection], cx: &mut Context<Self>) {
        let mut urls = Vec::new();
        for section in sections {
            for item in &section.items {
                let maybe_url = match item {
                    BrowseItem::Track(t) => t.best_thumbnail(256).map(|th| th.url.as_str()),
                    BrowseItem::Album(a) => pick_thumbnail_url(&a.thumbnails, 256),
                    BrowseItem::Playlist(p) => pick_thumbnail_url(&p.thumbnails, 256),
                    BrowseItem::Artist(a) => pick_thumbnail_url(&a.thumbnails, 256),
                };
                if let Some(url) = maybe_url {
                    urls.push(url.to_owned());
                }
                if urls.len() >= 40 {
                    break;
                }
            }
            if urls.len() >= 40 {
                break;
            }
        }
        for url in urls {
            let _ = self.ensure_cover(&url, cx);
        }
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
        let count = ui::command_palette::build_palette_entries(
            &self.palette_query,
            &self.queue_entries,
        )
        .len();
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
        let entries = ui::command_palette::build_palette_entries(
            &self.palette_query,
            &self.queue_entries,
        );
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
                theme::toggle_theme_mode(cx);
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

    pub fn toggle_compact_sidebar(&mut self, cx: &mut Context<Self>) {
        self.compact_sidebar = !self.compact_sidebar;
        self.config.theme.compact_sidebar = self.compact_sidebar;
        cx.notify();
    }

    pub fn toggle_mini_player_mode(&mut self, cx: &mut Context<Self>) {
        self.mini_player_mode = !self.mini_player_mode;
        cx.notify();
    }

    pub fn open_pip_window(&self, cx: &mut Context<Self>) {
        ui::mini_player::open_pip_window(
            self.bus.clone(),
            self.data_client.clone(),
            self.snapshot.clone(),
            cx,
        );
    }

    pub fn update_plugin_setting(
        &mut self,
        plugin_id: &str,
        key: &str,
        value: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        if self
            .plugin_manager
            .update_setting(plugin_id, key, value, &self.plugin_ctx)
            .is_ok()
        {
            self.config.plugins = self.plugin_manager.export_config();
            self.dispatch(AppCommand::UpdateConfig(Box::new(self.config.clone())));
            cx.notify();
        }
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
        self.plugin_manager.dispatch_event(&event, &self.plugin_ctx);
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
                self.os_integration.sync_snapshot(&self.snapshot);
            }
            AppEvent::PlaybackPositionTick {
                position_ms,
                duration_ms,
            } => {
                self.snapshot.position_ms = position_ms;
                self.snapshot.duration_ms = duration_ms;
                if self.plugin_manager.is_enabled("audio-visualizer") {
                    let target_bars = self
                        .plugin_manager
                        .settings("audio-visualizer")
                        .map_or(32, |s| usize::try_from(s.get_i64("bars", 32)).unwrap_or(32));
                    if let Some(analyzer) = self.spectrum_analyzer.as_mut() {
                        let bins = analyzer.update_spectrum();
                        self.visualizer_bars = pear_plugins::resample_spectrum_bars(bins, target_bars);
                    }
                } else if !self.visualizer_bars.is_empty() {
                    self.visualizer_bars.clear();
                }
                self.os_integration.sync_snapshot(&self.snapshot);
            }
            AppEvent::TrackChanged(track) => {
                self.seek_scrub_ms = None;
                self.snapshot.sponsor_segments.clear();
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
                self.os_integration.sync_snapshot(&self.snapshot);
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
                let _ = self
                    .plugin_manager
                    .set_enabled(&plugin_id, enabled, &self.plugin_ctx);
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
            AppEvent::DownloadTrackRequested(_) | AppEvent::Toast { .. } => {}
        }
    }
}

impl Focusable for AppShell {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for AppShell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .relative()
            .size_full()
            .key_context("PearShell")
            .track_focus(&self.focus_handle)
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
            .child(ui::titlebar::render_titlebar(self, cx))
            .when(self.mini_player_mode, |root| {
                root.child(ui::mini_player::render_compact_mini_player(self, cx))
            })
            .when(!self.mini_player_mode, |root| {
                root.child(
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
            })
            .when(self.palette_open, |root| {
                root.child(ui::command_palette::render_command_palette(self, cx))
            })
    }
}
