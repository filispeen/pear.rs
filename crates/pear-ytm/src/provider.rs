use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use pear_audio::{AudioError, ResolveUrlFuture, StreamUrlResolver};
use pear_core::{
    Album, AlbumId, AlbumSummary, Artist, ArtistId, BrowsePage, BrowseSection, Playlist, PlaylistId,
    PlaylistPage, SearchFilter, SearchResults, Track, TrackId,
};
use serde::{Deserialize, Serialize};

use crate::error::YtmResult;
use crate::stream_select::{AudioQuality, ResolvedAudioStream};

/// Asynchronous result of a [`YtmProvider`] call.
pub type YtmFuture<'a, T> = Pin<Box<dyn Future<Output = YtmResult<T>> + Send + 'a>>;

/// Mood or genre category on the Explore screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoodCategory {
    pub id: String,
    pub title: String,
    pub color_rgb: Option<u32>,
    pub is_mood: bool,
}

/// Song lyrics (fallback from YouTube Music when synced LRCLib lyrics are unavailable).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricsResult {
    pub text: String,
    pub source: Option<String>,
}

/// Isolated contract for the YouTube Music API provider.
///
/// Returns exclusively `pear-core` domain types and lightweight local models so no
/// external client types (`rustypipe`) leak outside.
pub trait YtmProvider: Send + Sync {
    /// Home feed (new releases, trends, recommendations).
    fn home(&self) -> YtmFuture<'_, Vec<BrowseSection>>;

    /// Explore page (new albums, music videos, charts).
    fn explore(&self) -> YtmFuture<'_, Vec<BrowseSection>>;

    /// YouTube Music charts for the specified country (`None` or `"ZZ"` for global).
    fn charts<'a>(&'a self, country_code: Option<&'a str>) -> YtmFuture<'a, Vec<BrowseSection>>;

    /// List of genres and moods.
    fn moods(&self) -> YtmFuture<'_, Vec<MoodCategory>>;

    /// Playlists for a selected genre or mood.
    fn mood_playlists<'a>(&'a self, mood_id: &'a str) -> YtmFuture<'a, Vec<BrowseSection>>;

    /// Searches the YouTube Music catalog with filter support.
    fn search<'a>(&'a self, query: &'a str, filter: SearchFilter) -> YtmFuture<'a, SearchResults>;

    /// Live search autocomplete suggestions.
    fn search_suggestions<'a>(&'a self, query: &'a str) -> YtmFuture<'a, Vec<String>>;

    /// Full album page with tracks.
    fn album<'a>(&'a self, id: &'a AlbumId) -> YtmFuture<'a, Album>;

    /// Full playlist page with tracks.
    fn playlist<'a>(&'a self, id: &'a PlaylistId) -> YtmFuture<'a, Playlist>;

    /// Full artist page (top tracks, albums, singles, related artists).
    fn artist<'a>(&'a self, id: &'a ArtistId) -> YtmFuture<'a, Artist>;

    /// Automatic radio queue seeded from `track_id`.
    fn radio<'a>(&'a self, track_id: &'a TrackId) -> YtmFuture<'a, Vec<Track>>;

    /// Related tracks, albums, playlists, and artists for `track_id`.
    fn related<'a>(&'a self, track_id: &'a TrackId) -> YtmFuture<'a, Vec<BrowseSection>>;

    /// Song lyrics from YouTube Music (fallback for the Synced Lyrics plugin).
    fn lyrics<'a>(&'a self, track_id: &'a TrackId) -> YtmFuture<'a, Option<LyricsResult>>;

    /// Resolves a direct audio stream URL (Opus/AAC) with bitrate selection.
    fn resolve_audio_stream<'a>(
        &'a self,
        track_id: &'a TrackId,
        quality: AudioQuality,
    ) -> YtmFuture<'a, ResolvedAudioStream>;

    /// Home feed page including an optional InnerTube continuation token.
    fn home_page(&self) -> YtmFuture<'_, BrowsePage> {
        Box::pin(async move {
            let sections = self.home().await?;
            Ok(BrowsePage {
                sections,
                continuation: None,
            })
        })
    }

    /// Fetches the next page of Home feed sections using a continuation token.
    fn home_more<'a>(&'a self, _continuation: &'a str) -> YtmFuture<'a, BrowsePage> {
        Box::pin(async { Ok(BrowsePage::default()) })
    }

    /// Fetches the next page of search results using a continuation token.
    fn search_more<'a>(
        &'a self,
        query: &'a str,
        filter: SearchFilter,
        _continuation: &'a str,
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

    /// Fetches the next page of tracks for a playlist using a continuation token.
    fn playlist_more<'a>(
        &'a self,
        _id: &'a PlaylistId,
        _continuation: &'a str,
    ) -> YtmFuture<'a, PlaylistPage> {
        Box::pin(async { Ok(PlaylistPage::default()) })
    }

    /// Fetches the full artist discography (all albums, EPs, and singles).
    fn artist_discography<'a>(&'a self, _id: &'a ArtistId) -> YtmFuture<'a, Vec<AlbumSummary>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    /// Returns whether the `rustypipe-botguard` sidecar is active for PO token generation.
    fn is_botguard_active(&self) -> bool {
        false
    }
}

/// Adapter from [`YtmProvider`] to [`pear_audio::StreamUrlResolver`] for automatic
/// refresh of expired URLs (HTTP 403/410) inside `HttpRangeStream`.
const fn encode_audio_quality(q: AudioQuality) -> u8 {
    match q {
        AudioQuality::Low => 0,
        AudioQuality::Normal => 1,
        AudioQuality::High => 2,
        AudioQuality::Best => 3,
    }
}

const fn decode_audio_quality(raw: u8) -> AudioQuality {
    match raw {
        0 => AudioQuality::Low,
        1 => AudioQuality::Normal,
        3 => AudioQuality::Best,
        _ => AudioQuality::High,
    }
}

#[derive(Clone)]
pub struct YtmStreamUrlResolver {
    provider: Arc<dyn YtmProvider>,
    quality: Arc<AtomicU8>,
}

impl YtmStreamUrlResolver {
    #[must_use]
    pub fn new(provider: Arc<dyn YtmProvider>, quality: AudioQuality) -> Self {
        Self {
            provider,
            quality: Arc::new(AtomicU8::new(encode_audio_quality(quality))),
        }
    }

    /// Returns the currently configured audio quality tier.
    #[must_use]
    pub fn quality(&self) -> AudioQuality {
        decode_audio_quality(self.quality.load(Ordering::Relaxed))
    }

    /// Updates the preferred audio quality tier for subsequent stream resolutions and refreshes.
    pub fn set_quality(&self, quality: AudioQuality) {
        self.quality
            .store(encode_audio_quality(quality), Ordering::Relaxed);
    }
}

impl StreamUrlResolver for YtmStreamUrlResolver {
    fn resolve_stream_url<'a>(&'a self, track_id: &'a TrackId) -> ResolveUrlFuture<'a> {
        let quality = self.quality();
        Box::pin(async move {
            let resolved = self
                .provider
                .resolve_audio_stream(track_id, quality)
                .await
                .map_err(|err| AudioError::Network(err.to_string()))?;
            Ok(resolved.into_audio_resolved())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::YtmError;

    struct StubProvider;

    impl YtmProvider for StubProvider {
        fn home(&self) -> YtmFuture<'_, Vec<BrowseSection>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn explore(&self) -> YtmFuture<'_, Vec<BrowseSection>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn charts<'a>(&'a self, _country_code: Option<&'a str>) -> YtmFuture<'a, Vec<BrowseSection>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn moods(&self) -> YtmFuture<'_, Vec<MoodCategory>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn mood_playlists<'a>(&'a self, _mood_id: &'a str) -> YtmFuture<'a, Vec<BrowseSection>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn search<'a>(&'a self, query: &'a str, filter: SearchFilter) -> YtmFuture<'a, SearchResults> {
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
            track_id: &'a TrackId,
            _quality: AudioQuality,
        ) -> YtmFuture<'a, ResolvedAudioStream> {
            let url = format!("https://stream.example/{}.webm", track_id.as_str());
            Box::pin(async move {
                Ok(ResolvedAudioStream {
                    url,
                    mime_type: "audio/webm".to_owned(),
                    codec: "opus".to_owned(),
                    bitrate_bps: 160_000,
                    content_length: Some(4_096_000),
                    duration_ms: Some(180_000),
                    is_opus: true,
                    sabr: None,
                })
            })
        }
    }

    #[tokio::test]
    async fn stream_url_resolver_bridges_provider_to_pear_audio() -> Result<(), AudioError> {
        let resolver = YtmStreamUrlResolver::new(Arc::new(StubProvider), AudioQuality::High);
        let track_id = TrackId::new("dQw4w9WgXcQ");
        assert_eq!(resolver.quality(), AudioQuality::High);
        resolver.set_quality(AudioQuality::Best);
        assert_eq!(resolver.quality(), AudioQuality::Best);
        let resolved = resolver.resolve_stream_url(&track_id).await?;
        assert_eq!(resolved.url, "https://stream.example/dQw4w9WgXcQ.webm");
        assert_eq!(resolved.mime_type.as_deref(), Some("audio/webm"));
        assert_eq!(resolved.content_length, Some(4_096_000));
        Ok(())
    }
}
