use std::time::Duration;

use gpui_kit::{Context, Entity};
use pear_core::{
    Album, AlbumId, Artist, ArtistId, BrowseItem, BrowseSection, Playlist, PlaylistId,
    SearchFilter, SearchResults, TrackId,
};
use pear_ytm::MoodCategory;

use crate::data::{LoadState, UiDataClient};
use crate::router::Route;
use crate::stores::PlayerStore;
use crate::ui::track_list::pick_thumbnail_url;

const MAX_SECTION_PREFETCH: usize = 160;

/// Reactive GPUI store for YouTube Music catalog views (Home, Explore, Search, Album, Playlist, Artist).
pub struct CatalogStore {
    data_client: UiDataClient,
    player_store: Entity<PlayerStore>,
    pub search_query: String,
    pub search_filter: SearchFilter,
    pub search_suggestions: Vec<String>,
    pub search_results: LoadState<SearchResults>,
    pub home_sections: LoadState<Vec<BrowseSection>>,
    pub explore_sections: LoadState<Vec<BrowseSection>>,
    pub explore_moods: Vec<MoodCategory>,
    pub active_mood_id: Option<String>,
    pub charts_sections: LoadState<Vec<BrowseSection>>,
    pub charts_country: Option<String>,
    pub charts_active: bool,
    pub related_sections: LoadState<Vec<BrowseSection>>,
    pub related_track_id: Option<TrackId>,
    pub active_album: LoadState<Album>,
    pub active_playlist: LoadState<Playlist>,
    pub active_artist: LoadState<Artist>,
    home_gen: u64,
    search_gen: u64,
    suggest_gen: u64,
    album_gen: u64,
    playlist_gen: u64,
    artist_gen: u64,
    mood_gen: u64,
    charts_gen: u64,
    related_gen: u64,
}

impl CatalogStore {
    #[must_use]
    pub fn new(data_client: UiDataClient, player_store: Entity<PlayerStore>) -> Self {
        Self {
            data_client,
            player_store,
            search_query: String::new(),
            search_filter: SearchFilter::All,
            search_suggestions: Vec::new(),
            search_results: LoadState::Idle,
            home_sections: LoadState::Idle,
            explore_sections: LoadState::Idle,
            explore_moods: Vec::new(),
            active_mood_id: None,
            charts_sections: LoadState::Idle,
            charts_country: None,
            charts_active: false,
            related_sections: LoadState::Idle,
            related_track_id: None,
            active_album: LoadState::Idle,
            active_playlist: LoadState::Idle,
            active_artist: LoadState::Idle,
            home_gen: 0,
            search_gen: 0,
            suggest_gen: 0,
            album_gen: 0,
            playlist_gen: 0,
            artist_gen: 0,
            mood_gen: 0,
            charts_gen: 0,
            related_gen: 0,
        }
    }

    pub fn load_home(&mut self, cx: &mut Context<Self>) {
        self.home_gen = self.home_gen.wrapping_add(1);
        let generation = self.home_gen;
        self.home_sections = LoadState::Loading;
        let rx = self.data_client.fetch_home();
        cx.spawn(async move |this, cx| {
            let res = rx
                .recv_async()
                .await
                .unwrap_or_else(|_| Err("Home fetch cancelled".to_owned()));
            let _ = this.update(cx, |store, cx| {
                if store.home_gen != generation {
                    return;
                }
                match res {
                    Ok(sections) => {
                        store.prefetch_sections_covers(&sections, cx);
                        store.home_sections = LoadState::Loaded(sections);
                    }
                    Err(err) => {
                        store.home_sections = LoadState::Error(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn load_explore(&mut self, cx: &mut Context<Self>) {
        self.mood_gen = self.mood_gen.wrapping_add(1);
        let generation = self.mood_gen;
        self.active_mood_id = None;
        self.charts_active = false;
        self.explore_sections = LoadState::Loading;
        let rx = self.data_client.fetch_explore();
        cx.spawn(async move |this, cx| {
            let res = rx
                .recv_async()
                .await
                .unwrap_or_else(|_| Err("Explore fetch cancelled".to_owned()));
            let _ = this.update(cx, |store, cx| {
                if store.mood_gen != generation {
                    return;
                }
                match res {
                    Ok((sections, moods)) => {
                        store.prefetch_sections_covers(&sections, cx);
                        store.explore_moods = moods;
                        store.explore_sections = LoadState::Loaded(sections);
                    }
                    Err(err) => {
                        store.explore_sections = LoadState::Error(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn select_mood(&mut self, mood_id: Option<String>, cx: &mut Context<Self>) {
        let Some(id) = mood_id else {
            self.load_explore(cx);
            return;
        };
        self.mood_gen = self.mood_gen.wrapping_add(1);
        let generation = self.mood_gen;
        self.active_mood_id = Some(id.clone());
        self.charts_active = false;
        self.explore_sections = LoadState::Loading;
        let rx = self.data_client.fetch_mood_playlists(id);
        cx.spawn(async move |this, cx| {
            let res = rx
                .recv_async()
                .await
                .unwrap_or_else(|_| Err("Mood fetch cancelled".to_owned()));
            let _ = this.update(cx, |store, cx| {
                if store.mood_gen != generation {
                    return;
                }
                match res {
                    Ok(sections) => {
                        store.prefetch_sections_covers(&sections, cx);
                        store.explore_sections = LoadState::Loaded(sections);
                    }
                    Err(err) => {
                        store.explore_sections = LoadState::Error(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn load_charts(&mut self, country: Option<String>, cx: &mut Context<Self>) {
        self.charts_gen = self.charts_gen.wrapping_add(1);
        let generation = self.charts_gen;
        self.active_mood_id = None;
        self.charts_country = country.clone();
        self.charts_active = true;
        self.charts_sections = LoadState::Loading;
        let rx = self.data_client.fetch_charts(country);
        cx.spawn(async move |this, cx| {
            let res = rx
                .recv_async()
                .await
                .unwrap_or_else(|_| Err("Charts fetch cancelled".to_owned()));
            let _ = this.update(cx, |store, cx| {
                if store.charts_gen != generation {
                    return;
                }
                match res {
                    Ok(sections) => {
                        store.prefetch_sections_covers(&sections, cx);
                        store.charts_sections = LoadState::Loaded(sections);
                    }
                    Err(err) => {
                        store.charts_sections = LoadState::Error(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn load_related(&mut self, track_id: TrackId, force: bool, cx: &mut Context<Self>) {
        if !force
            && self.related_track_id.as_ref() == Some(&track_id)
            && matches!(
                self.related_sections,
                LoadState::Loading | LoadState::Loaded(_)
            )
        {
            return;
        }
        self.related_gen = self.related_gen.wrapping_add(1);
        let generation = self.related_gen;
        self.related_track_id = Some(track_id.clone());
        self.related_sections = LoadState::Loading;
        let rx = self.data_client.fetch_related(track_id);
        cx.spawn(async move |this, cx| {
            let res = rx
                .recv_async()
                .await
                .unwrap_or_else(|_| Err("Related tracks fetch cancelled".to_owned()));
            let _ = this.update(cx, |store, cx| {
                if store.related_gen != generation {
                    return;
                }
                match res {
                    Ok(sections) => {
                        store.prefetch_sections_covers(&sections, cx);
                        store.related_sections = LoadState::Loaded(sections);
                    }
                    Err(err) => {
                        store.related_sections = LoadState::Error(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn clear_related(&mut self, cx: &mut Context<Self>) {
        self.related_gen = self.related_gen.wrapping_add(1);
        self.related_track_id = None;
        self.related_sections = LoadState::Idle;
        cx.notify();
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
                .timer(Duration::from_millis(250))
                .await;
            let still_current = this
                .update(cx, |store, _| store.suggest_gen == generation)
                .unwrap_or(false);
            if !still_current {
                return;
            }
            let rx = data_client.fetch_search_suggestions(trimmed);
            if let Ok(Ok(suggestions)) = rx.recv_async().await {
                let _ = this.update(cx, |store, cx| {
                    if store.suggest_gen == generation {
                        store.search_suggestions = suggestions;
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
            let _ = this.update(cx, |store, cx| {
                if store.search_gen != generation {
                    return;
                }
                match res {
                    Ok(results) => {
                        let cover_urls: Vec<String> = results
                            .tracks
                            .iter()
                            .filter_map(|t| t.best_thumbnail(120).map(|th| th.url.clone()))
                            .chain(results.albums.iter().filter_map(|a| {
                                pick_thumbnail_url(&a.thumbnails, 256).map(str::to_owned)
                            }))
                            .chain(results.playlists.iter().filter_map(|p| {
                                pick_thumbnail_url(&p.thumbnails, 256).map(str::to_owned)
                            }))
                            .chain(results.artists.iter().filter_map(|a| {
                                pick_thumbnail_url(&a.thumbnails, 256).map(str::to_owned)
                            }))
                            .take(80)
                            .collect();
                        store.player_store.update(cx, |player, cx| {
                            player.prefetch_covers(cover_urls, cx);
                        });
                        store.search_results = LoadState::Loaded(results);
                    }
                    Err(err) => {
                        store.search_results = LoadState::Error(err);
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
            let _ = this.update(cx, |store, cx| {
                if store.album_gen != generation {
                    return;
                }
                match res {
                    Ok(album) => {
                        let mut urls = Vec::new();
                        if let Some(url) = pick_thumbnail_url(&album.thumbnails, 256) {
                            urls.push(url.to_owned());
                        }
                        for track in &album.tracks {
                            if let Some(url) = track.best_thumbnail(120).map(|t| t.url.clone()) {
                                urls.push(url);
                            }
                        }
                        store.player_store.update(cx, |player, cx| {
                            player.prefetch_covers(urls, cx);
                        });
                        store.active_album = LoadState::Loaded(album);
                    }
                    Err(err) => {
                        store.active_album = LoadState::Error(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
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
            let _ = this.update(cx, |store, cx| {
                if store.playlist_gen != generation {
                    return;
                }
                match res {
                    Ok(playlist) => {
                        let mut urls = Vec::new();
                        if let Some(url) = pick_thumbnail_url(&playlist.thumbnails, 256) {
                            urls.push(url.to_owned());
                        }
                        for track in &playlist.tracks {
                            if let Some(url) = track.best_thumbnail(120).map(|t| t.url.clone()) {
                                urls.push(url);
                            }
                        }
                        store.player_store.update(cx, |player, cx| {
                            player.prefetch_covers(urls, cx);
                        });
                        store.active_playlist = LoadState::Loaded(playlist);
                    }
                    Err(err) => {
                        store.active_playlist = LoadState::Error(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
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
            let _ = this.update(cx, |store, cx| {
                if store.artist_gen != generation {
                    return;
                }
                match res {
                    Ok(artist) => {
                        let mut urls = Vec::new();
                        if let Some(url) = pick_thumbnail_url(&artist.thumbnails, 256) {
                            urls.push(url.to_owned());
                        }
                        for track in &artist.top_tracks {
                            if let Some(url) = track.best_thumbnail(120).map(|t| t.url.clone()) {
                                urls.push(url);
                            }
                        }
                        for item in artist.albums.iter().chain(artist.singles.iter()).take(20) {
                            if let Some(url) = pick_thumbnail_url(&item.thumbnails, 256) {
                                urls.push(url.to_owned());
                            }
                        }
                        for related in artist.related_artists.iter().take(20) {
                            if let Some(url) = pick_thumbnail_url(&related.thumbnails, 256) {
                                urls.push(url.to_owned());
                            }
                        }
                        store.player_store.update(cx, |player, cx| {
                            player.prefetch_covers(urls, cx);
                        });
                        store.active_artist = LoadState::Loaded(artist);
                    }
                    Err(err) => {
                        store.active_artist = LoadState::Error(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Re-prefetches covers for an already-loaded route (O(1) cache hits for non-evicted entries).
    pub fn prefetch_route_covers(&self, route: &Route, cx: &mut Context<Self>) {
        match route {
            Route::Home => {
                if let LoadState::Loaded(sections) = &self.home_sections {
                    self.prefetch_sections_covers(sections, cx);
                }
            }
            Route::Explore => {
                let sections = if self.charts_active {
                    &self.charts_sections
                } else {
                    &self.explore_sections
                };
                if let LoadState::Loaded(sections) = sections {
                    self.prefetch_sections_covers(sections, cx);
                }
            }
            Route::Album(_) => {
                if let LoadState::Loaded(album) = &self.active_album {
                    let mut urls = Vec::new();
                    if let Some(url) = pick_thumbnail_url(&album.thumbnails, 256) {
                        urls.push(url.to_owned());
                    }
                    for track in &album.tracks {
                        if let Some(url) = track.best_thumbnail(120).map(|t| t.url.clone()) {
                            urls.push(url);
                        }
                    }
                    self.player_store.update(cx, |player, cx| {
                        player.prefetch_covers(urls, cx);
                    });
                }
            }
            Route::Playlist(_) => {
                if let LoadState::Loaded(playlist) = &self.active_playlist {
                    let mut urls = Vec::new();
                    if let Some(url) = pick_thumbnail_url(&playlist.thumbnails, 256) {
                        urls.push(url.to_owned());
                    }
                    for track in &playlist.tracks {
                        if let Some(url) = track.best_thumbnail(120).map(|t| t.url.clone()) {
                            urls.push(url);
                        }
                    }
                    self.player_store.update(cx, |player, cx| {
                        player.prefetch_covers(urls, cx);
                    });
                }
            }
            Route::Artist(_) => {
                if let LoadState::Loaded(artist) = &self.active_artist {
                    let mut urls = Vec::new();
                    if let Some(url) = pick_thumbnail_url(&artist.thumbnails, 256) {
                        urls.push(url.to_owned());
                    }
                    for track in &artist.top_tracks {
                        if let Some(url) = track.best_thumbnail(120).map(|t| t.url.clone()) {
                            urls.push(url);
                        }
                    }
                    for item in artist.albums.iter().chain(artist.singles.iter()).take(20) {
                        if let Some(url) = pick_thumbnail_url(&item.thumbnails, 256) {
                            urls.push(url.to_owned());
                        }
                    }
                    for related in artist.related_artists.iter().take(20) {
                        if let Some(url) = pick_thumbnail_url(&related.thumbnails, 256) {
                            urls.push(url.to_owned());
                        }
                    }
                    self.player_store.update(cx, |player, cx| {
                        player.prefetch_covers(urls, cx);
                    });
                }
            }
            Route::Search => {
                if let LoadState::Loaded(results) = &self.search_results {
                    let mut urls = Vec::new();
                    for track in results.tracks.iter().take(40) {
                        if let Some(url) = track.best_thumbnail(120).map(|t| t.url.clone()) {
                            urls.push(url);
                        }
                    }
                    for album in results.albums.iter().take(20) {
                        if let Some(url) = pick_thumbnail_url(&album.thumbnails, 256) {
                            urls.push(url.to_owned());
                        }
                    }
                    for artist in results.artists.iter().take(20) {
                        if let Some(url) = pick_thumbnail_url(&artist.thumbnails, 256) {
                            urls.push(url.to_owned());
                        }
                    }
                    for pl in results.playlists.iter().take(20) {
                        if let Some(url) = pick_thumbnail_url(&pl.thumbnails, 256) {
                            urls.push(url.to_owned());
                        }
                    }
                    self.player_store.update(cx, |player, cx| {
                        player.prefetch_covers(urls, cx);
                    });
                }
            }
            Route::Library | Route::Settings | Route::Plugins => {}
        }
    }

    fn prefetch_sections_covers(&self, sections: &[BrowseSection], cx: &mut Context<Self>) {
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
                if urls.len() >= MAX_SECTION_PREFETCH {
                    break;
                }
            }
            if urls.len() >= MAX_SECTION_PREFETCH {
                break;
            }
        }
        self.player_store.update(cx, |player, cx| {
            player.prefetch_covers(urls, cx);
        });
    }
}
