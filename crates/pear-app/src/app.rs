use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, RwLock};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Bounds, Context, Entity, FocusHandle, Focusable, Hsla,
    InteractiveElement as _, IntoElement, MouseMoveEvent, ParentElement as _, Pixels, Render,
    Styled as _, Subscription, TestSupportExt as _, Window, actions, div, px,
};
use pear_core::{
    Album, AlbumId, AppCommand, AppConfig, AppEvent, Artist, ArtistId, BotguardStatus, BrowseItem,
    BrowseSection, EventBus, PlayerSnapshot, Playlist, PlaylistId, PlaylistSummary, QueueEntry,
    SearchFilter, SearchResults, ThemeMode, ToastLevel, Track,
};
use pear_plugins::{
    PluginContext, PluginManager, SettingKind, SharedLyricsStore, new_shared_lyrics_store,
    plugin_secret_key,
};
use pear_storage::{HistoryEntry, SecretVault};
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
    pub liked_tracks: Vec<Track>,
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
    pub plugin_text_inputs: HashMap<(String, String), Entity<InputState>>,
    pub plugin_secret_configured: HashMap<(String, String), bool>,
    pub(crate) secrets: SecretVault,
    pub audio_devices: Vec<pear_audio::AudioOutputDevice>,
    pub botguard_status: BotguardStatus,
    pub active_toast: Option<(u64, ToastLevel, String)>,
    toast_seq: u64,
    pub(crate) os_integration: OsIntegration,
    search_gen: u64,
    suggest_gen: u64,
    album_gen: u64,
    playlist_gen: u64,
    artist_gen: u64,
    mood_gen: u64,
    _subscriptions: Vec<Subscription>,
}

impl AppShell {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        bus: EventBus,
        config: AppConfig,
        data_client: UiDataClient,
        secrets: SecretVault,
        dsp_tx: Option<flume::Sender<pear_audio::DspCommand>>,
        spectrum_analyzer: Option<pear_audio::SpectrumAnalyzer>,
        botguard_status: Arc<RwLock<BotguardStatus>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(
            bus,
            config,
            data_client,
            secrets,
            dsp_tx,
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
        dsp_tx: Option<flume::Sender<pear_audio::DspCommand>>,
        spectrum_analyzer: Option<pear_audio::SpectrumAnalyzer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(
            bus,
            config,
            data_client,
            SecretVault::in_memory(),
            dsp_tx,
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
        secrets: SecretVault,
        dsp_tx: Option<flume::Sender<pear_audio::DspCommand>>,
        spectrum_analyzer: Option<pear_audio::SpectrumAnalyzer>,
        botguard_status: Arc<RwLock<BotguardStatus>>,
        enable_os: bool,
        autoload_home: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let compact_sidebar = config.theme.compact_sidebar;
        let event_rx = bus.subscribe_events();
        let initial_botguard_status = botguard_status
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        // Non-blocking event subscriber from the background Tokio runtime on the GPUI foreground thread.
        cx.spawn(async move |this, cx| {
            while let Ok(event) = event_rx.recv_async().await {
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

        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);

        let lyrics_store = new_shared_lyrics_store();
        let plugin_ctx = PluginContext::new(bus.clone(), dsp_tx)
            .with_runtime(data_client.runtime_handle().clone())
            .with_http_client(data_client.http_client().clone())
            .with_ytm_provider(std::sync::Arc::clone(data_client.provider()))
            .with_db(data_client.db().clone())
            .with_secrets(secrets.clone())
            .with_cover_cache(data_client.cover_cache().clone());
        let mut plugin_manager = PluginManager::new();
        pear_plugins::register_builtin_plugins(&mut plugin_manager, lyrics_store.clone());
        plugin_manager.apply_config(&config, &plugin_ctx);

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

        let weak = cx.entity().downgrade();
        window.on_window_should_close(cx, move |_window, cx| {
            let _ = weak.update(cx, |s, _| s.os_integration.shutdown());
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
            liked_tracks: Vec::new(),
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
            plugin_text_inputs: HashMap::new(),
            plugin_secret_configured: HashMap::new(),
            secrets,
            audio_devices: Vec::new(),
            botguard_status: initial_botguard_status,
            active_toast: None,
            toast_seq: 0,
            os_integration,
            search_gen: 0,
            suggest_gen: 0,
            album_gen: 0,
            playlist_gen: 0,
            artist_gen: 0,
            mood_gen: 0,
            _subscriptions: vec![search_sub, palette_sub, quit_sub],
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
        self.mood_gen = self.mood_gen.wrapping_add(1);
        let generation = self.mood_gen;
        self.active_mood_id = None;
        self.explore_sections = LoadState::Loading;
        let rx = self.data_client.fetch_explore();
        cx.spawn(async move |this, cx| {
            let res = rx
                .recv_async()
                .await
                .unwrap_or_else(|_| Err("Explore fetch cancelled".to_owned()));
            let _ = this.update(cx, |shell, cx| {
                if shell.mood_gen != generation {
                    return;
                }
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
        self.mood_gen = self.mood_gen.wrapping_add(1);
        let generation = self.mood_gen;
        self.active_mood_id = Some(id.clone());
        self.explore_sections = LoadState::Loading;
        let rx = self.data_client.fetch_mood_playlists(id);
        cx.spawn(async move |this, cx| {
            let res = rx
                .recv_async()
                .await
                .unwrap_or_else(|_| Err("Mood fetch cancelled".to_owned()));
            let _ = this.update(cx, |shell, cx| {
                if shell.mood_gen != generation {
                    return;
                }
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
            if let Ok((playlists, history, liked)) = rx.recv_async().await {
                let _ = this.update(cx, |shell, cx| {
                    for track in &liked {
                        if let Some(url) = track.best_thumbnail(120).map(|t| t.url.clone()) {
                            let _ = shell.ensure_cover(&url, cx);
                        }
                    }
                    shell.local_playlists = playlists;
                    shell.play_history = history;
                    shell.liked_tracks = liked;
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
        let data_client = self.data_client.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(250))
                .await;
            let still_current = this
                .update(cx, |shell, _| shell.suggest_gen == generation)
                .unwrap_or(false);
            if !still_current {
                return;
            }
            let rx = data_client.fetch_search_suggestions(trimmed);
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
                            .tracks
                            .iter()
                            .filter_map(|t| t.best_thumbnail(120).map(|th| th.url.clone()))
                            .chain(
                                results
                                    .albums
                                    .iter()
                                    .filter_map(|a| pick_thumbnail_url(&a.thumbnails, 256).map(str::to_owned)),
                            )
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
                            .take(80)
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
        self.album_gen = self.album_gen.wrapping_add(1);
        let generation = self.album_gen;
        self.active_album = LoadState::Loading;
        let rx = self.data_client.fetch_album(id);
        cx.spawn(async move |this, cx| {
            let res = rx
                .recv_async()
                .await
                .unwrap_or_else(|_| Err("Album fetch cancelled".to_owned()));
            let _ = this.update(cx, |shell, cx| {
                if shell.album_gen != generation {
                    return;
                }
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
        self.playlist_gen = self.playlist_gen.wrapping_add(1);
        let generation = self.playlist_gen;
        self.active_playlist = LoadState::Loading;
        let rx = self.data_client.fetch_playlist(id);
        cx.spawn(async move |this, cx| {
            let res = rx
                .recv_async()
                .await
                .unwrap_or_else(|_| Err("Playlist fetch cancelled".to_owned()));
            let _ = this.update(cx, |shell, cx| {
                if shell.playlist_gen != generation {
                    return;
                }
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
        self.artist_gen = self.artist_gen.wrapping_add(1);
        let generation = self.artist_gen;
        self.active_artist = LoadState::Loading;
        let rx = self.data_client.fetch_artist(id);
        cx.spawn(async move |this, cx| {
            let res = rx
                .recv_async()
                .await
                .unwrap_or_else(|_| Err("Artist fetch cancelled".to_owned()));
            let _ = this.update(cx, |shell, cx| {
                if shell.artist_gen != generation {
                    return;
                }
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
                if let Some(url) = maybe_url
                    && !urls.iter().any(|existing: &String| existing == url)
                {
                    urls.push(url.to_owned());
                }
                if urls.len() >= 160 {
                    break;
                }
            }
            if urls.len() >= 160 {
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

    pub fn set_theme_mode(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        self.config.theme.mode = mode;
        let accent = if self.config.theme.dynamic_accent {
            self.current_cover_accent
                .map_or_else(|| self.effective_static_accent(), theme::rgb_to_accent_hsla)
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

    pub fn toggle_compact_sidebar(&mut self, cx: &mut Context<Self>) {
        self.compact_sidebar = !self.compact_sidebar;
        self.config.theme.compact_sidebar = self.compact_sidebar;
        self.dispatch(AppCommand::UpdateConfig(Box::new(self.config.clone())));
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
        if plugin_id == "equalizer"
            && key == "preset"
            && let Some(preset) = value.as_str().and_then(pear_plugins::parse_eq_preset)
        {
            for (idx, gain_db) in preset.gains_db().into_iter().enumerate() {
                let band_key = format!("band_{idx}");
                let _ = self.plugin_manager.update_setting(
                    plugin_id,
                    &band_key,
                    serde_json::json!(f64::from(gain_db)),
                    &self.plugin_ctx,
                );
            }
        }
        if self
            .plugin_manager
            .update_setting(plugin_id, key, value, &self.plugin_ctx)
            .is_ok()
        {
            if plugin_id == "equalizer" && key.starts_with("band_") {
                let _ = self.plugin_manager.update_setting(
                    plugin_id,
                    "preset",
                    serde_json::json!("Custom"),
                    &self.plugin_ctx,
                );
            }
            self.config.plugins = self.plugin_manager.export_config();
            self.dispatch(AppCommand::UpdateConfig(Box::new(self.config.clone())));
            cx.notify();
        }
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
            .plugin_manager
            .descriptors()
            .into_iter()
            .find(|d| d.meta.id == plugin_id);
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
                    self.plugin_text_inputs.insert(map_key.clone(), created.clone());
                    created
                };

                if secret {
                    input.update(cx, |state, cx| {
                        state.set_value("", window, cx);
                    });
                    let secrets = self.secrets.clone();
                    let secret_key = plugin_secret_key(plugin_id, key);
                    let handle = self.data_client.runtime_handle().clone();
                    let (tx, rx) = flume::bounded(1);
                    handle.spawn(async move {
                        let configured = tokio::task::spawn_blocking(move || {
                            secrets
                                .get(&secret_key)
                                .ok()
                                .flatten()
                                .is_some_and(|v| !v.is_empty())
                        })
                        .await
                        .unwrap_or(false);
                        let _ = tx.send(configured);
                    });
                    cx.spawn(async move |this, cx| {
                        if let Ok(configured) = rx.recv_async().await {
                            let _ = this.update(cx, |shell, cx| {
                                shell.plugin_secret_configured.insert(map_key, configured);
                                cx.notify();
                            });
                        }
                    })
                    .detach();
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
            self.update_plugin_setting(plugin_id, key, serde_json::json!(val), cx);
            return;
        }
        if val.is_empty() {
            return;
        }
        input.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
        let secrets = self.secrets.clone();
        let secret_key = plugin_secret_key(plugin_id, key);
        let handle = self.data_client.runtime_handle().clone();
        let (tx, rx) = flume::bounded(1);
        handle.spawn(async move {
            let res = tokio::task::spawn_blocking(move || secrets.set(&secret_key, &val))
                .await
                .map_err(|err| err.to_string())
                .and_then(|inner| inner.map_err(|err| err.to_string()));
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            let res = rx
                .recv_async()
                .await
                .unwrap_or_else(|_| Err("Secret save cancelled".to_owned()));
            let _ = this.update(cx, |shell, cx| match res {
                Ok(()) => {
                    shell.plugin_secret_configured.insert(map_key, true);
                    shell
                        .plugin_manager
                        .notify_settings_changed(plugin_id, &shell.plugin_ctx);
                    cx.notify();
                }
                Err(err) => {
                    shell.bus.publish_event(AppEvent::Toast {
                        level: ToastLevel::Error,
                        message: format!("Failed to save secret: {err}"),
                    });
                }
            });
        })
        .detach();
    }

    pub fn clear_plugin_secret(
        &mut self,
        plugin_id: &'static str,
        key: &'static str,
        cx: &mut Context<Self>,
    ) {
        let map_key = (plugin_id.to_owned(), key.to_owned());
        let secrets = self.secrets.clone();
        let secret_key = plugin_secret_key(plugin_id, key);
        let handle = self.data_client.runtime_handle().clone();
        let (tx, rx) = flume::bounded(1);
        handle.spawn(async move {
            let res = tokio::task::spawn_blocking(move || secrets.delete(&secret_key))
                .await
                .map_err(|err| err.to_string())
                .and_then(|inner| inner.map_err(|err| err.to_string()));
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            let res = rx
                .recv_async()
                .await
                .unwrap_or_else(|_| Err("Secret clear cancelled".to_owned()));
            let _ = this.update(cx, |shell, cx| match res {
                Ok(()) => {
                    shell.plugin_secret_configured.insert(map_key, false);
                    shell
                        .plugin_manager
                        .notify_settings_changed(plugin_id, &shell.plugin_ctx);
                    cx.notify();
                }
                Err(err) => {
                    shell.bus.publish_event(AppEvent::Toast {
                        level: ToastLevel::Error,
                        message: format!("Failed to clear secret: {err}"),
                    });
                }
            });
        })
        .detach();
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
            if let Some(rgb) = self.current_cover_accent {
                theme::apply_accent_color(theme::rgb_to_accent_hsla(rgb), cx);
            }
        } else {
            theme::apply_accent_color(self.effective_static_accent(), cx);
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

    /// Handles an incoming [`AppEvent`] and returns `true` when the UI should repaint.
    fn handle_event(&mut self, event: AppEvent, cx: &mut Context<Self>) -> bool {
        self.plugin_manager.dispatch_event(&event, &self.plugin_ctx);
        let mut should_notify = true;
        match event {
            AppEvent::PlayerStateChanged(snapshot) => {
                let like_status_changed =
                    match (&self.snapshot.current_track, &snapshot.current_track) {
                        (Some(prev), Some(next)) => {
                            prev.id == next.id && prev.like_status != next.like_status
                        }
                        _ => false,
                    };
                if let Some(url) = snapshot
                    .current_track
                    .as_ref()
                    .and_then(|t| t.best_thumbnail(256))
                    .map(|thumb| thumb.url.clone())
                {
                    let _ = self.ensure_cover(&url, cx);
                }
                self.config.audio.volume = snapshot.volume;
                self.config.audio.muted = snapshot.muted;
                self.config.audio.playback_speed = snapshot.playback_speed;
                self.snapshot = snapshot;
                self.os_integration.sync_snapshot(&self.snapshot);
                if like_status_changed
                    && let Some(track) = self.snapshot.current_track.as_ref().cloned()
                {
                    self.liked_tracks.retain(|t| t.id != track.id);
                    if track.like_status == pear_core::LikeStatus::Like {
                        if let Some(url) = track.best_thumbnail(120).map(|t| t.url.clone()) {
                            let _ = self.ensure_cover(&url, cx);
                        }
                        self.liked_tracks.insert(0, track);
                    }
                }
            }
            AppEvent::PlaybackPositionTick {
                position_ms,
                duration_ms,
            } => {
                let prev_sec = self.snapshot.position_ms / 1_000;
                let prev_dur = self.snapshot.duration_ms;
                self.snapshot.position_ms = position_ms;
                self.snapshot.duration_ms = duration_ms;
                let viz_enabled = self.plugin_manager.is_enabled("audio-visualizer");
                if viz_enabled {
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
                } else if (position_ms / 1_000) == prev_sec && duration_ms == prev_dur {
                    should_notify = false;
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
                let prev_mode = self.config.theme.mode;
                let prev_dynamic = self.config.theme.dynamic_accent;
                let prev_custom_accent = self.config.theme.custom_accent_rgb;
                self.compact_sidebar = config.theme.compact_sidebar;
                self.config = *config;
                let mode_changed = self.config.theme.mode != prev_mode;
                let accent_changed = self.config.theme.dynamic_accent != prev_dynamic
                    || self.config.theme.custom_accent_rgb != prev_custom_accent;
                if mode_changed {
                    theme::apply_theme_mode(self.config.theme.mode, cx);
                }
                if mode_changed || accent_changed {
                    let accent = if self.config.theme.dynamic_accent {
                        self.current_cover_accent
                            .map_or_else(|| self.effective_static_accent(), theme::rgb_to_accent_hsla)
                    } else {
                        self.effective_static_accent()
                    };
                    theme::apply_accent_color(accent, cx);
                }
            }
            AppEvent::DownloadTrackRequested(_) => {
                should_notify = false;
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
                        if shell.active_toast.as_ref().is_some_and(|(id, _, _)| *id == seq) {
                            shell.active_toast = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            AppEvent::BotguardStatusChanged(status) => {
                self.botguard_status = status;
            }
        }
        should_notify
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
                if this.seek_scrub_ms.is_some() {
                    ui::seek_bar::handle_seek_scrub_move(this, event, cx);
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
                        .child(
                            v_flex()
                                .flex_1()
                                .h_full()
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
                    None,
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

        h.bus.publish_event(AppEvent::TrackChanged(Some(track.clone())));
        h.bus.publish_event(AppEvent::PlayerStateChanged(snapshot));
        h.bus.publish_event(AppEvent::QueueChanged {
            entries: vec![QueueEntry::new(track)],
            current_index: Some(0),
        });
        h.visual_cx.run_until_parked();

        h.visual_cx.update(|window, cx| {
            h.shell.update(cx, |shell, cx| {
                assert_eq!(
                    shell.snapshot.current_track.as_ref().map(|t| t.id.as_str()),
                    Some("ui-track-1")
                );
                assert_eq!(shell.queue_entries.len(), 1);
                assert_eq!(shell.queue_current_index, Some(0));

                shell.open_command_palette(window, cx);
                assert!(shell.palette_open);
                shell.close_command_palette(window, cx);
                assert!(!shell.palette_open);

                assert!(!shell.plugin_manager.is_enabled("downloader"));
            });
        });

        h.bus.publish_event(AppEvent::PluginToggled {
            plugin_id: "downloader".to_owned(),
            enabled: true,
        });
        h.visual_cx.run_until_parked();

        h.visual_cx.update(|_window, cx| {
            h.shell.update(cx, |shell, cx| {
                assert!(shell.plugin_manager.is_enabled("downloader"));
                shell.update_plugin_setting(
                    "downloader",
                    "embed_metadata",
                    serde_json::json!(false),
                    cx,
                );
            });
        });

        let mut saw_config_update = false;
        while let Ok(cmd) = h.cmd_rx.try_recv() {
            if matches!(cmd, AppCommand::UpdateConfig(_)) {
                saw_config_update = true;
            }
        }
        assert!(
            saw_config_update,
            "toggling a plugin should dispatch AppCommand::UpdateConfig"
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
                // Switch theme mode and compact sidebar, verifying UpdateConfig dispatch.
                shell.set_theme_mode(ThemeMode::Light, cx);
                assert_eq!(shell.config.theme.mode, ThemeMode::Light);
                assert!(!cx.theme().mode.is_dark());

                shell.toggle_compact_sidebar(cx);
                assert!(shell.compact_sidebar);
                assert!(shell.config.theme.compact_sidebar);

                // Select a custom static accent (disables dynamic_accent).
                let ocean = [28, 134, 248];
                shell.set_custom_accent(Some(ocean), cx);
                assert!(!shell.config.theme.dynamic_accent);
                assert_eq!(shell.config.theme.custom_accent_rgb, Some(ocean));
                assert_eq!(cx.theme().primary, theme::rgb_to_accent_hsla(ocean));

                // Toggle dynamic_accent on with a cover accent, then off back to custom accent.
                let cover_rgb = [31, 193, 117];
                shell.current_cover_accent = Some(cover_rgb);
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

        // Verify ConfigChanged restores mode, compact_sidebar, and custom_accent_rgb.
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
    async fn headless_shell_edits_plugin_text_and_secret_settings(cx: &mut TestAppContext) {
        use gpui_kit::component::input::InputEvent;

        use super::plugin_secret_key;

        let mut h = setup_headless_shell(cx);

        h.visual_cx.update(|window, cx| {
            h.shell.update(cx, |shell, cx| {
                shell.open_plugin_config("scrobbler", window, cx);
                assert_eq!(shell.expanded_plugin_id.as_deref(), Some("scrobbler"));
                assert!(shell
                    .plugin_text_inputs
                    .contains_key(&("scrobbler".to_owned(), "lastfm_api_key".to_owned())));
                assert!(shell
                    .plugin_text_inputs
                    .contains_key(&("scrobbler".to_owned(), "lastfm_api_secret".to_owned())));

                // Non-secret text setting: Save updates plugin settings and dispatches UpdateConfig.
                let api_key_input = shell
                    .plugin_text_inputs
                    .get(&("scrobbler".to_owned(), "lastfm_api_key".to_owned()))
                    .cloned();
                let Some(api_key_input) = api_key_input else {
                    panic!("expected lastfm_api_key InputState");
                };
                api_key_input.update(cx, |state, cx| {
                    state.set_value("test-api-key-1", window, cx);
                });
                shell.save_plugin_text_setting("scrobbler", "lastfm_api_key", false, window, cx);
                assert_eq!(
                    shell
                        .plugin_manager
                        .settings("scrobbler")
                        .map(|s| s.get_str("lastfm_api_key", "")),
                    Some("test-api-key-1")
                );

                // Non-secret text setting: PressEnter subscription also saves.
                api_key_input.update(cx, |state, cx| {
                    state.set_value("test-api-key-enter", window, cx);
                    cx.emit(InputEvent::PressEnter { secondary: false, shift: false });
                });
            });
        });
        h.visual_cx.run_until_parked();

        h.visual_cx.update(|window, cx| {
            h.shell.update(cx, |shell, cx| {
                assert_eq!(
                    shell
                        .plugin_manager
                        .settings("scrobbler")
                        .map(|s| s.get_str("lastfm_api_key", "")),
                    Some("test-api-key-enter")
                );

                // Secret setting: empty Save is a no-op.
                shell.save_plugin_text_setting("scrobbler", "lastfm_api_secret", true, window, cx);
                assert_eq!(
                    shell
                        .secrets
                        .get(&plugin_secret_key("scrobbler", "lastfm_api_secret"))
                        .ok()
                        .flatten(),
                    None
                );

                // Secret setting: non-empty Save clears input immediately and stores in SecretVault.
                let secret_input = shell
                    .plugin_text_inputs
                    .get(&("scrobbler".to_owned(), "lastfm_api_secret".to_owned()))
                    .cloned();
                let Some(secret_input) = secret_input else {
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
            });
        });

        // Allow Tokio spawn_blocking secret write to complete and propagate back to GPUI.
        std::thread::sleep(std::time::Duration::from_millis(80));
        h.visual_cx.run_until_parked();

        h.visual_cx.update(|_window, cx| {
            h.shell.update(cx, |shell, cx| {
                assert_eq!(
                    shell
                        .secrets
                        .get(&plugin_secret_key("scrobbler", "lastfm_api_secret"))
                        .ok()
                        .flatten()
                        .as_deref(),
                    Some("super-secret-value")
                );
                assert_eq!(
                    shell
                        .plugin_secret_configured
                        .get(&("scrobbler".to_owned(), "lastfm_api_secret".to_owned()))
                        .copied(),
                    Some(true)
                );

                // Clear removes the secret from SecretVault and resets configured flag.
                shell.clear_plugin_secret("scrobbler", "lastfm_api_secret", cx);
            });
        });

        std::thread::sleep(std::time::Duration::from_millis(80));
        h.visual_cx.run_until_parked();

        h.visual_cx.update(|_window, cx| {
            h.shell.update(cx, |shell, _cx| {
                assert_eq!(
                    shell
                        .secrets
                        .get(&plugin_secret_key("scrobbler", "lastfm_api_secret"))
                        .ok()
                        .flatten(),
                    None
                );
                assert_eq!(
                    shell
                        .plugin_secret_configured
                        .get(&("scrobbler".to_owned(), "lastfm_api_secret".to_owned()))
                        .copied(),
                    Some(false)
                );
            });
        });
    }
}
