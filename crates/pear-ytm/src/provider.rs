use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use pear_audio::{AudioError, ResolveUrlFuture, StreamUrlResolver};
use pear_core::{
    Album, AlbumId, Artist, ArtistId, BrowseSection, Playlist, PlaylistId, SearchFilter,
    SearchResults, Track, TrackId,
};
use serde::{Deserialize, Serialize};

use crate::error::YtmResult;
use crate::stream_select::{AudioQuality, ResolvedAudioStream};

/// Асинхронний результат виклику [`YtmProvider`].
pub type YtmFuture<'a, T> = Pin<Box<dyn Future<Output = YtmResult<T>> + Send + 'a>>;

/// Категорія настроїв або жанрів на екрані Explore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoodCategory {
    pub id: String,
    pub title: String,
    pub color_rgb: Option<u32>,
    pub is_mood: bool,
}

/// Текст пісні (fallback із YouTube Music, коли синхронізований LRCLib недоступний).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricsResult {
    pub text: String,
    pub source: Option<String>,
}

/// Ізольований контракт провайдера YouTube Music API.
///
/// Повертає виключно доменні типи `pear-core` і власні легкі моделі — жоден тип
/// зовнішнього клієнта (`rustypipe`) не протікає назовні.
pub trait YtmProvider: Send + Sync {
    /// Головна вітрина (нові релізи, тренди, рекомендації).
    fn home(&self) -> YtmFuture<'_, Vec<BrowseSection>>;

    /// Сторінка Explore (нові альбоми, музичні відео, хіт-паради).
    fn explore(&self) -> YtmFuture<'_, Vec<BrowseSection>>;

    /// Чарти YouTube Music для вказаної країни (`None` або `"ZZ"` = глобальні).
    fn charts<'a>(&'a self, country_code: Option<&'a str>) -> YtmFuture<'a, Vec<BrowseSection>>;

    /// Перелік жанрів і настроїв.
    fn moods(&self) -> YtmFuture<'_, Vec<MoodCategory>>;

    /// Плейлисти для обраного жанру чи настрою.
    fn mood_playlists<'a>(&'a self, mood_id: &'a str) -> YtmFuture<'a, Vec<BrowseSection>>;

    /// Пошук по каталогу YouTube Music із підтримкою фільтрів.
    fn search<'a>(&'a self, query: &'a str, filter: SearchFilter) -> YtmFuture<'a, SearchResults>;

    /// Живі підказки пошуку (autocomplete).
    fn search_suggestions<'a>(&'a self, query: &'a str) -> YtmFuture<'a, Vec<String>>;

    /// Повна сторінка альбому з треками.
    fn album<'a>(&'a self, id: &'a AlbumId) -> YtmFuture<'a, Album>;

    /// Повна сторінка плейлиста з треками.
    fn playlist<'a>(&'a self, id: &'a PlaylistId) -> YtmFuture<'a, Playlist>;

    /// Повна сторінка виконавця (топ-треки, альбоми, сингли, схожі).
    fn artist<'a>(&'a self, id: &'a ArtistId) -> YtmFuture<'a, Artist>;

    /// Автоматична радіо-черга на основі `track_id`.
    fn radio<'a>(&'a self, track_id: &'a TrackId) -> YtmFuture<'a, Vec<Track>>;

    /// Пов'язані треки, альбоми, плейлисти та виконавці для `track_id`.
    fn related<'a>(&'a self, track_id: &'a TrackId) -> YtmFuture<'a, Vec<BrowseSection>>;

    /// Текст пісні з YouTube Music (fallback для плагіна Synced Lyrics).
    fn lyrics<'a>(&'a self, track_id: &'a TrackId) -> YtmFuture<'a, Option<LyricsResult>>;

    /// Резолвить прямий URL аудіопотоку (Opus/AAC) із вибором бітрейту.
    fn resolve_audio_stream<'a>(
        &'a self,
        track_id: &'a TrackId,
        quality: AudioQuality,
    ) -> YtmFuture<'a, ResolvedAudioStream>;
}

/// Адаптер [`YtmProvider`] → [`pear_audio::StreamUrlResolver`] для автоматичного
/// оновлення протухлих URL (HTTP 403/410) усередині `HttpRangeStream`.
#[derive(Clone)]
pub struct YtmStreamUrlResolver {
    provider: Arc<dyn YtmProvider>,
    quality: AudioQuality,
}

impl YtmStreamUrlResolver {
    #[must_use]
    pub fn new(provider: Arc<dyn YtmProvider>, quality: AudioQuality) -> Self {
        Self { provider, quality }
    }
}

impl StreamUrlResolver for YtmStreamUrlResolver {
    fn resolve_stream_url<'a>(&'a self, track_id: &'a TrackId) -> ResolveUrlFuture<'a> {
        let quality = self.quality;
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
                    is_opus: true,
                })
            })
        }
    }

    #[tokio::test]
    async fn stream_url_resolver_bridges_provider_to_pear_audio() -> Result<(), AudioError> {
        let resolver = YtmStreamUrlResolver::new(Arc::new(StubProvider), AudioQuality::High);
        let track_id = TrackId::new("dQw4w9WgXcQ");
        let resolved = resolver.resolve_stream_url(&track_id).await?;
        assert_eq!(resolved.url, "https://stream.example/dQw4w9WgXcQ.webm");
        assert_eq!(resolved.mime_type.as_deref(), Some("audio/webm"));
        assert_eq!(resolved.content_length, Some(4_096_000));
        Ok(())
    }
}
