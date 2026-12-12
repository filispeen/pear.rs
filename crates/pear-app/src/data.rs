use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

use flume::Receiver;
use pear_core::{
    Album, AlbumId, AlbumSummary, Artist, ArtistId, BrowsePage, BrowseSection, LikeStatus, Playlist, PlaylistId,
    PlaylistPage, PlaylistSummary, SearchFilter, SearchResults, Track, TrackId,
};
use pear_storage::{CoverCache, HistoryEntry, StorageDb};
use pear_ytm::{MoodCategory, YtmProvider};
use reqwest::Client;
use tokio::runtime::Handle;
use tokio::sync::Semaphore;
use tracing::debug;

const LOCAL_HISTORY_LIMIT: usize = 200;
const DEFAULT_COVER_INDEX_CAPACITY: usize = 512;
const MAX_CONCURRENT_COVER_DOWNLOADS: usize = 12;

/// Combined Explore feed sections and mood/genre categories.
pub type ExploreData = (Vec<BrowseSection>, Vec<MoodCategory>);

/// Async loading state for UI pages and detail screens.
#[derive(Debug, Clone, Default)]
pub enum LoadState<T> {
    #[default]
    Idle,
    Loading,
    Loaded(T),
    Error(String),
}

/// Non-blocking bridge from the GPUI main thread to background Tokio I/O.
#[derive(Clone)]
pub struct UiDataClient {
    handle: Handle,
    provider: Arc<dyn YtmProvider>,
    db: StorageDb,
    cover_cache: CoverCache,
    http_client: Client,
    cover_download_semaphore: Arc<Semaphore>,
}

impl UiDataClient {
    #[must_use]
    pub fn new(
        handle: Handle,
        provider: Arc<dyn YtmProvider>,
        db: StorageDb,
        cover_cache: CoverCache,
        http_client: Client,
    ) -> Self {
        Self {
            handle,
            provider,
            db,
            cover_cache,
            http_client,
            cover_download_semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_COVER_DOWNLOADS)),
        }
    }

    /// Resolves a cover image URL to a local PNG path via the disk [`CoverCache`].
    #[must_use]
    pub fn fetch_cover_path(&self, url: String) -> Receiver<Option<PathBuf>> {
        let (tx, rx) = flume::bounded(1);
        if url.trim().is_empty() {
            let _ = tx.send(None);
            return rx;
        }

        let cover_cache = self.cover_cache.clone();
        let http_client = self.http_client.clone();
        let semaphore = Arc::clone(&self.cover_download_semaphore);

        self.handle.spawn(async move {
            let check_url = url.clone();
            let check_cache = cover_cache.clone();
            let existing = tokio::task::spawn_blocking(move || check_cache.get_path(&check_url))
                .await
                .ok()
                .flatten();
            if let Some(path) = existing {
                let _ = tx.send(Some(path));
                return;
            }

            let Ok(_permit) = semaphore.acquire_owned().await else {
                let _ = tx.send(None);
                return;
            };

            let downloaded = match http_client.get(&url).send().await {
                Ok(resp) if resp.status().is_success() => match resp.bytes().await {
                    Ok(bytes) => tokio::task::spawn_blocking(move || {
                        match cover_cache.put(&url, &bytes) {
                            Ok(c) => Some(c.path),
                            Err(err) => {
                                debug!(%url, %err, "failed to decode or cache cover image");
                                None
                            }
                        }
                    })
                    .await
                    .ok()
                    .flatten(),
                    Err(err) => {
                        debug!(%err, "failed to read cover image bytes");
                        None
                    }
                },
                Ok(resp) => {
                    debug!(status = %resp.status(), "cover image HTTP request failed");
                    None
                }
                Err(err) => {
                    debug!(%err, "cover image network request failed");
                    None
                }
            };

            let _ = tx.send(downloaded);
        });

        rx
    }

    /// Fetches the initial Home feed page with an optional continuation token.
    #[must_use]
    pub fn fetch_home_page(&self) -> Receiver<Result<BrowsePage, String>> {
        let (tx, rx) = flume::bounded(1);
        let provider = Arc::clone(&self.provider);
        self.handle.spawn(async move {
            let res = provider.home_page().await.map_err(|err| err.to_string());
            let _ = tx.send(res);
        });
        rx
    }

    /// Fetches the next page of Home feed sections using a continuation token.
    #[allow(dead_code)]
    #[must_use]
    pub fn fetch_home_more(&self, continuation: String) -> Receiver<Result<BrowsePage, String>> {
        let (tx, rx) = flume::bounded(1);
        let provider = Arc::clone(&self.provider);
        self.handle.spawn(async move {
            let res = provider
                .home_more(&continuation)
                .await
                .map_err(|err| err.to_string());
            let _ = tx.send(res);
        });
        rx
    }

    /// Fetches Explore sections and Moods/Genres categories in parallel.
    #[must_use]
    pub fn fetch_explore(&self) -> Receiver<Result<ExploreData, String>> {
        let (tx, rx) = flume::bounded(1);
        let provider = Arc::clone(&self.provider);
        self.handle.spawn(async move {
            let (sections_res, moods_res) = tokio::join!(provider.explore(), provider.moods());
            let moods = moods_res.unwrap_or_default();
            let res = sections_res
                .map(|sections| (sections, moods))
                .map_err(|err| err.to_string());
            let _ = tx.send(res);
        });
        rx
    }

    /// Fetches YouTube Music charts for the given country (`None` for global).
    #[must_use]
    pub fn fetch_charts(
        &self,
        country: Option<String>,
    ) -> Receiver<Result<Vec<BrowseSection>, String>> {
        let (tx, rx) = flume::bounded(1);
        let provider = Arc::clone(&self.provider);
        self.handle.spawn(async move {
            let res = provider
                .charts(country.as_deref())
                .await
                .map_err(|err| err.to_string());
            let _ = tx.send(res);
        });
        rx
    }

    /// Fetches related tracks, albums, playlists, and artists for the given track.
    #[must_use]
    pub fn fetch_related(&self, track_id: TrackId) -> Receiver<Result<Vec<BrowseSection>, String>> {
        let (tx, rx) = flume::bounded(1);
        let provider = Arc::clone(&self.provider);
        self.handle.spawn(async move {
            let res = provider
                .related(&track_id)
                .await
                .map_err(|err| err.to_string());
            let _ = tx.send(res);
        });
        rx
    }

    /// Fetches playlists for a selected mood or genre category.
    #[must_use]
    pub fn fetch_mood_playlists(
        &self,
        mood_id: String,
    ) -> Receiver<Result<Vec<BrowseSection>, String>> {
        let (tx, rx) = flume::bounded(1);
        let provider = Arc::clone(&self.provider);
        self.handle.spawn(async move {
            let res = provider
                .mood_playlists(&mood_id)
                .await
                .map_err(|err| err.to_string());
            let _ = tx.send(res);
        });
        rx
    }

    /// Searches YouTube Music with the given query and category filter.
    #[must_use]
    pub fn fetch_search(
        &self,
        query: String,
        filter: SearchFilter,
    ) -> Receiver<Result<SearchResults, String>> {
        let (tx, rx) = flume::bounded(1);
        let provider = Arc::clone(&self.provider);
        self.handle.spawn(async move {
            let res = provider
                .search(&query, filter)
                .await
                .map_err(|err| err.to_string());
            let _ = tx.send(res);
        });
        rx
    }

    /// Fetches the next page of search results using a continuation token.
    #[allow(dead_code)]
    #[must_use]
    pub fn fetch_search_more(
        &self,
        query: String,
        filter: SearchFilter,
        continuation: String,
    ) -> Receiver<Result<SearchResults, String>> {
        let (tx, rx) = flume::bounded(1);
        let provider = Arc::clone(&self.provider);
        self.handle.spawn(async move {
            let res = provider
                .search_more(&query, filter, &continuation)
                .await
                .map_err(|err| err.to_string());
            let _ = tx.send(res);
        });
        rx
    }

    /// Fetches live search autocomplete suggestions.
    #[must_use]
    pub fn fetch_search_suggestions(&self, query: String) -> Receiver<Result<Vec<String>, String>> {
        let (tx, rx) = flume::bounded(1);
        let provider = Arc::clone(&self.provider);
        self.handle.spawn(async move {
            let res = provider
                .search_suggestions(&query)
                .await
                .map_err(|err| err.to_string());
            let _ = tx.send(res);
        });
        rx
    }

    /// Fetches full album metadata and tracks (using SQLite cache as fallback).
    #[must_use]
    pub fn fetch_album(&self, id: AlbumId) -> Receiver<Result<Album, String>> {
        let (tx, rx) = flume::bounded(1);
        let provider = Arc::clone(&self.provider);
        let db = self.db.clone();
        self.handle.spawn(async move {
            match provider.album(&id).await {
                Ok(album) => {
                    let cached = album.clone();
                    let db_write = db.clone();
                    let _ = tokio::task::spawn_blocking(move || db_write.upsert_album(&cached)).await;
                    let _ = tx.send(Ok(album));
                }
                Err(err) => {
                    let fallback = tokio::task::spawn_blocking(move || db.get_album(&id))
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .flatten();
                    match fallback {
                        Some(album) => {
                            let _ = tx.send(Ok(album));
                        }
                        None => {
                            let _ = tx.send(Err(err.to_string()));
                        }
                    }
                }
            }
        });
        rx
    }

    /// Fetches a local SQLite playlist or a remote YouTube Music playlist.
    #[must_use]
    pub fn fetch_playlist(&self, id: PlaylistId) -> Receiver<Result<Playlist, String>> {
        let (tx, rx) = flume::bounded(1);
        let provider = Arc::clone(&self.provider);
        let db = self.db.clone();
        self.handle.spawn(async move {
            if id.as_str().starts_with("local:") {
                let res = tokio::task::spawn_blocking(move || db.get_local_playlist(&id))
                    .await
                    .map_err(|err| err.to_string())
                    .and_then(|inner| inner.map_err(|err| err.to_string()))
                    .and_then(|opt| opt.ok_or_else(|| "Local playlist not found".to_owned()));
                let _ = tx.send(res);
                return;
            }

            match provider.playlist(&id).await {
                Ok(playlist) => {
                    let cached = playlist.clone();
                    let db_write = db.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        db_write.upsert_playlist_cache(&cached)
                    })
                    .await;
                    let _ = tx.send(Ok(playlist));
                }
                Err(err) => {
                    let fallback =
                        tokio::task::spawn_blocking(move || db.get_playlist_cache(&id))
                            .await
                            .ok()
                            .and_then(Result::ok)
                            .flatten();
                    match fallback {
                        Some(playlist) => {
                            let _ = tx.send(Ok(playlist));
                        }
                        None => {
                            let _ = tx.send(Err(err.to_string()));
                        }
                    }
                }
            }
        });
        rx
    }

    /// Fetches the next page of tracks for a remote YouTube Music playlist.
    #[allow(dead_code)]
    #[must_use]
    pub fn fetch_playlist_more(
        &self,
        id: PlaylistId,
        continuation: String,
    ) -> Receiver<Result<PlaylistPage, String>> {
        let (tx, rx) = flume::bounded(1);
        let provider = Arc::clone(&self.provider);
        self.handle.spawn(async move {
            let res = provider
                .playlist_more(&id, &continuation)
                .await
                .map_err(|err| err.to_string());
            let _ = tx.send(res);
        });
        rx
    }

    /// Fetches a full artist page from YouTube Music.
    #[must_use]
    pub fn fetch_artist(&self, id: ArtistId) -> Receiver<Result<Artist, String>> {
        let (tx, rx) = flume::bounded(1);
        let provider = Arc::clone(&self.provider);
        self.handle.spawn(async move {
            let res = provider.artist(&id).await.map_err(|err| err.to_string());
            let _ = tx.send(res);
        });
        rx
    }

    /// Fetches the full discography (albums, EPs, singles) for an artist.
    #[allow(dead_code)]
    #[must_use]
    pub fn fetch_artist_discography(
        &self,
        id: ArtistId,
    ) -> Receiver<Result<Vec<AlbumSummary>, String>> {
        let (tx, rx) = flume::bounded(1);
        let provider = Arc::clone(&self.provider);
        self.handle.spawn(async move {
            let res = provider
                .artist_discography(&id)
                .await
                .map_err(|err| err.to_string());
            let _ = tx.send(res);
        });
        rx
    }

    /// Loads local playlists, recent playback history, and liked tracks from SQLite.
    #[must_use]
    pub fn fetch_library_local(
        &self,
    ) -> Receiver<(Vec<PlaylistSummary>, Vec<HistoryEntry>, Vec<Track>)> {
        let (tx, rx) = flume::bounded(1);
        let db = self.db.clone();
        self.handle.spawn(async move {
            let result = tokio::task::spawn_blocking(move || {
                let playlists = db.list_local_playlists().unwrap_or_default();
                let history = db
                    .recent_history(LOCAL_HISTORY_LIMIT)
                    .unwrap_or_default();
                let liked = db
                    .list_tracks_by_rating(LikeStatus::Like)
                    .unwrap_or_default();
                (playlists, history, liked)
            })
            .await
            .unwrap_or_default();
            let _ = tx.send(result);
        });
        rx
    }

    /// Enumerates available audio output devices on a blocking Tokio worker thread.
    #[must_use]
    pub fn fetch_output_devices(&self) -> Receiver<Vec<pear_audio::AudioOutputDevice>> {
        let (tx, rx) = flume::bounded(1);
        self.handle.spawn(async move {
            let devices = tokio::task::spawn_blocking(|| {
                pear_audio::list_output_devices().unwrap_or_default()
            })
            .await
            .unwrap_or_default();
            let _ = tx.send(devices);
        });
        rx
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CoverState {
    Loading,
    Ready(PathBuf),
    Failed,
}

/// Bounded, deduplicated in-memory index of cached cover-art file paths for GPUI rendering.
#[derive(Debug)]
pub struct CoverArtCache {
    entries: HashMap<String, CoverState>,
    order: VecDeque<String>,
    max_entries: usize,
}

impl Default for CoverArtCache {
    fn default() -> Self {
        Self::with_capacity(DEFAULT_COVER_INDEX_CAPACITY)
    }
}

impl CoverArtCache {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_capacity(max_entries: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            max_entries: max_entries.max(1),
        }
    }

    /// Returns the local PNG path if the cover art has already been loaded.
    #[must_use]
    pub fn get_ready(&self, url: &str) -> Option<&PathBuf> {
        match self.entries.get(url) {
            Some(CoverState::Ready(path)) => Some(path),
            _ => None,
        }
    }

    /// Marks `url` as loading if it has not been requested before.
    ///
    /// Returns `true` when the caller should start an async fetch.
    pub fn begin_load(&mut self, url: &str) -> bool {
        if url.trim().is_empty() || self.entries.contains_key(url) {
            return false;
        }
        let owned = url.to_owned();
        self.entries.insert(owned.clone(), CoverState::Loading);
        self.order.push_back(owned);
        self.evict_if_needed();
        true
    }

    /// Records the outcome of an async cover fetch.
    pub fn finish_load(&mut self, url: String, path: Option<PathBuf>) {
        let state = match path {
            Some(local_path) => CoverState::Ready(local_path),
            None => CoverState::Failed,
        };
        if !self.entries.contains_key(&url) {
            self.order.push_back(url.clone());
        }
        self.entries.insert(url, state);
        self.evict_if_needed();
    }

    fn evict_if_needed(&mut self) {
        while self.entries.len() > self.max_entries {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.entries.remove(&oldest);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_art_cache_deduplicates_and_tracks_states() {
        let mut cache = CoverArtCache::new();
        let url = "https://lh3.googleusercontent.com/sample-cover";

        assert!(!cache.begin_load("   "));
        assert!(cache.begin_load(url));
        assert!(!cache.begin_load(url));
        assert_eq!(cache.get_ready(url), None);

        let path = PathBuf::from("covers/sample.png");
        cache.finish_load(url.to_owned(), Some(path.clone()));
        assert_eq!(cache.get_ready(url), Some(&path));
        assert!(!cache.begin_load(url));

        let bad_url = "https://lh3.googleusercontent.com/missing";
        assert!(cache.begin_load(bad_url));
        cache.finish_load(bad_url.to_owned(), None);
        assert_eq!(cache.get_ready(bad_url), None);
        assert!(!cache.begin_load(bad_url));
    }

    #[test]
    fn cover_art_cache_evicts_oldest_when_capacity_exceeded() {
        let mut cache = CoverArtCache::with_capacity(2);
        assert!(cache.begin_load("https://example/1"));
        cache.finish_load("https://example/1".to_owned(), Some(PathBuf::from("1.png")));
        assert!(cache.begin_load("https://example/2"));
        cache.finish_load("https://example/2".to_owned(), Some(PathBuf::from("2.png")));
        assert!(cache.begin_load("https://example/3"));
        cache.finish_load("https://example/3".to_owned(), Some(PathBuf::from("3.png")));

        assert_eq!(cache.get_ready("https://example/1"), None);
        assert_eq!(
            cache.get_ready("https://example/2"),
            Some(&PathBuf::from("2.png"))
        );
        assert_eq!(
            cache.get_ready("https://example/3"),
            Some(&PathBuf::from("3.png"))
        );
    }
}
