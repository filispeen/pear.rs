use std::path::Path;
use std::str::FromStr;

use pear_core::{
    Album, AlbumId, AlbumRef, AlbumSummary, AlbumType, Artist, ArtistId, ArtistRef, ArtistSummary,
    BrowseItem, BrowseSection, LikeStatus, Playlist, PlaylistId, PlaylistSummary, SearchFilter,
    SearchResults, Thumbnail, Track, TrackId,
};
use rustypipe::client::{ClientType, RustyPipe};
use rustypipe::model as rp;
use rustypipe::model::richtext::ToPlaintext as _;
use rustypipe::param::Country;
use tracing::debug;

use crate::error::{YtmError, YtmResult};
use crate::provider::{LyricsResult, MoodCategory, YtmFuture, YtmProvider};
use crate::stream_select::{
    AudioQuality, ResolvedAudioStream, StreamCandidate, select_best_audio_stream,
};

/// [`YtmProvider`] implementation backed by the native `rustypipe 0.11` InnerTube client.
///
/// All `rustypipe` types remain fully isolated inside this module.
#[derive(Clone)]
pub struct RustyPipeYtmProvider {
    client: RustyPipe,
}

impl RustyPipeYtmProvider {
    /// Creates a client with default settings (no disk cache).
    #[must_use]
    pub fn new() -> Self {
        Self {
            client: RustyPipe::new(),
        }
    }

    /// Creates a client with a cache directory for client versions and JS deobfuscation.
    pub fn with_storage_dir(storage_dir: impl AsRef<Path>) -> YtmResult<Self> {
        let client = RustyPipe::builder()
            .storage_dir(storage_dir.as_ref())
            .build()
            .map_err(|err| YtmError::Client(err.to_string()))?;
        Ok(Self { client })
    }

    /// Returns the inner `RustyPipe` instance for syncing authentication sessions.
    #[must_use]
    pub fn inner_client(&self) -> &RustyPipe {
        &self.client
    }
}

impl Default for RustyPipeYtmProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl YtmProvider for RustyPipeYtmProvider {
    fn home(&self) -> YtmFuture<'_, Vec<BrowseSection>> {
        Box::pin(async move {
            let mut sections = Vec::new();
            if let Ok(albums) = self.client.query().music_new_albums().await
                && !albums.is_empty()
            {
                sections.push(BrowseSection {
                    title: "New albums & singles".to_owned(),
                    subtitle: Some("Fresh releases on YouTube Music".to_owned()),
                    items: albums
                        .into_iter()
                        .map(|a| BrowseItem::Album(map_album_item(a)))
                        .collect(),
                    more_browse_id: None,
                });
            }
            if let Ok(videos) = self.client.query().music_new_videos().await
                && !videos.is_empty()
            {
                sections.push(BrowseSection {
                    title: "New music videos".to_owned(),
                    subtitle: None,
                    items: videos
                        .into_iter()
                        .map(|t| BrowseItem::Track(map_track_item(t)))
                        .collect(),
                    more_browse_id: None,
                });
            }
            if let Ok(charts) = self.client.query().music_charts(None).await {
                sections.extend(map_charts_to_sections(charts));
            }
            Ok(sections)
        })
    }

    fn explore(&self) -> YtmFuture<'_, Vec<BrowseSection>> {
        self.home()
    }

    fn charts<'a>(&'a self, country_code: Option<&'a str>) -> YtmFuture<'a, Vec<BrowseSection>> {
        let parsed_country = country_code.and_then(|c| Country::from_str(c).ok());
        Box::pin(async move {
            let charts = self
                .client
                .query()
                .music_charts(parsed_country)
                .await
                .map_err(map_rp_error)?;
            Ok(map_charts_to_sections(charts))
        })
    }

    fn moods(&self) -> YtmFuture<'_, Vec<MoodCategory>> {
        Box::pin(async move {
            let genres = self
                .client
                .query()
                .music_genres()
                .await
                .map_err(map_rp_error)?;
            Ok(genres
                .into_iter()
                .map(|g| MoodCategory {
                    id: g.id,
                    title: g.name,
                    color_rgb: Some(g.color),
                    is_mood: g.is_mood,
                })
                .collect())
        })
    }

    fn mood_playlists<'a>(&'a self, mood_id: &'a str) -> YtmFuture<'a, Vec<BrowseSection>> {
        let mood_id = mood_id.to_owned();
        Box::pin(async move {
            let genre = self
                .client
                .query()
                .music_genre(&mood_id)
                .await
                .map_err(map_rp_error)?;
            let sections = genre
                .sections
                .into_iter()
                .map(|sec| BrowseSection {
                    title: sec.name,
                    subtitle: None,
                    items: sec
                        .playlists
                        .into_iter()
                        .map(|p| BrowseItem::Playlist(map_playlist_item(p)))
                        .collect(),
                    more_browse_id: sec.subgenre_id,
                })
                .collect();
            Ok(sections)
        })
    }

    fn search<'a>(&'a self, query: &'a str, filter: SearchFilter) -> YtmFuture<'a, SearchResults> {
        let trimmed = query.trim().to_owned();
        Box::pin(async move {
            if trimmed.is_empty() {
                return Err(YtmError::InvalidQuery("search query is empty".to_owned()));
            }
            let mut results = SearchResults {
                query: trimmed.clone(),
                filter,
                ..SearchResults::default()
            };
            match filter {
                SearchFilter::All => {
                    let res = self
                        .client
                        .query()
                        .music_search_main(&trimmed)
                        .await
                        .map_err(map_rp_error)?;
                    results.continuation = res.items.ctoken;
                    for item in res.items.items {
                        match item {
                            rp::MusicItem::Track(t) => results.tracks.push(map_track_item(t)),
                            rp::MusicItem::Album(a) => results.albums.push(map_album_item(a)),
                            rp::MusicItem::Artist(a) => results.artists.push(map_artist_item(a)),
                            rp::MusicItem::Playlist(p) => {
                                results.playlists.push(map_playlist_item(p));
                            }
                            _ => {}
                        }
                    }
                }
                SearchFilter::Songs => {
                    let res = self
                        .client
                        .query()
                        .music_search_tracks(&trimmed)
                        .await
                        .map_err(map_rp_error)?;
                    results.continuation = res.items.ctoken;
                    results.tracks = res.items.items.into_iter().map(map_track_item).collect();
                }
                SearchFilter::Videos => {
                    let res = self
                        .client
                        .query()
                        .music_search_videos(&trimmed)
                        .await
                        .map_err(map_rp_error)?;
                    results.continuation = res.items.ctoken;
                    results.tracks = res.items.items.into_iter().map(map_track_item).collect();
                }
                SearchFilter::Albums => {
                    let res = self
                        .client
                        .query()
                        .music_search_albums(&trimmed)
                        .await
                        .map_err(map_rp_error)?;
                    results.continuation = res.items.ctoken;
                    results.albums = res.items.items.into_iter().map(map_album_item).collect();
                }
                SearchFilter::Playlists => {
                    let res = self
                        .client
                        .query()
                        .music_search_playlists(&trimmed, true)
                        .await
                        .map_err(map_rp_error)?;
                    results.continuation = res.items.ctoken;
                    results.playlists = res.items.items.into_iter().map(map_playlist_item).collect();
                }
                SearchFilter::Artists => {
                    let res = self
                        .client
                        .query()
                        .music_search_artists(&trimmed)
                        .await
                        .map_err(map_rp_error)?;
                    results.continuation = res.items.ctoken;
                    results.artists = res.items.items.into_iter().map(map_artist_item).collect();
                }
            }
            Ok(results)
        })
    }

    fn search_suggestions<'a>(&'a self, query: &'a str) -> YtmFuture<'a, Vec<String>> {
        let trimmed = query.trim().to_owned();
        Box::pin(async move {
            if trimmed.is_empty() {
                return Ok(Vec::new());
            }
            let res = self
                .client
                .query()
                .music_search_suggestion(&trimmed)
                .await
                .map_err(map_rp_error)?;
            Ok(res.terms)
        })
    }

    fn album<'a>(&'a self, id: &'a AlbumId) -> YtmFuture<'a, Album> {
        let album_id = id.as_str().to_owned();
        Box::pin(async move {
            let album = self
                .client
                .query()
                .music_album(&album_id)
                .await
                .map_err(map_rp_error)?;
            Ok(Album {
                id: AlbumId::new(album.id),
                title: album.name,
                artists: album.artists.into_iter().map(map_artist_ref).collect(),
                year: album.year,
                album_type: map_album_type(album.album_type),
                description: album.description.map(|d| d.to_plaintext()),
                thumbnails: map_thumbnails(album.cover),
                tracks: album.tracks.into_iter().map(map_track_item).collect(),
                audio_playlist_id: album.playlist_id.map(PlaylistId::new),
            })
        })
    }

    fn playlist<'a>(&'a self, id: &'a PlaylistId) -> YtmFuture<'a, Playlist> {
        let playlist_id = id.as_str().to_owned();
        Box::pin(async move {
            let playlist = self
                .client
                .query()
                .music_playlist(&playlist_id)
                .await
                .map_err(map_rp_error)?;
            let tracks: Vec<Track> = playlist
                .tracks
                .items
                .into_iter()
                .map(map_track_item)
                .collect();
            let track_count = playlist
                .track_count
                .and_then(|c| usize::try_from(c).ok())
                .or(Some(tracks.len()));
            Ok(Playlist {
                id: PlaylistId::new(playlist.id),
                title: playlist.name,
                author: playlist
                    .channel
                    .map(|c| ArtistRef::new(Some(ArtistId::new(c.id)), c.name)),
                description: playlist.description.map(|d| d.to_plaintext()),
                thumbnails: map_thumbnails(playlist.thumbnail),
                track_count,
                tracks,
                is_local: false,
                updated_at: None,
            })
        })
    }

    fn artist<'a>(&'a self, id: &'a ArtistId) -> YtmFuture<'a, Artist> {
        let artist_id = id.as_str().to_owned();
        Box::pin(async move {
            let artist = self
                .client
                .query()
                .music_artist(&artist_id, false)
                .await
                .map_err(map_rp_error)?;
            let mut albums = Vec::new();
            let mut singles = Vec::new();
            for item in artist.albums {
                let summary = map_album_item(item);
                if matches!(summary.album_type, AlbumType::Single | AlbumType::Ep) {
                    singles.push(summary);
                } else {
                    albums.push(summary);
                }
            }
            Ok(Artist {
                id: ArtistId::new(artist.id),
                name: artist.name,
                description: artist.description,
                subscribers: artist.subscriber_count.map(format_subscribers),
                thumbnails: map_thumbnails(artist.header_image),
                top_tracks: artist.tracks.into_iter().map(map_track_item).collect(),
                albums,
                singles,
                related_artists: artist
                    .similar_artists
                    .into_iter()
                    .map(map_artist_item)
                    .collect(),
            })
        })
    }

    fn radio<'a>(&'a self, track_id: &'a TrackId) -> YtmFuture<'a, Vec<Track>> {
        let id = track_id.as_str().to_owned();
        Box::pin(async move {
            let radio = self
                .client
                .query()
                .music_radio_track(&id)
                .await
                .map_err(map_rp_error)?;
            Ok(radio.items.into_iter().map(map_track_item).collect())
        })
    }

    fn related<'a>(&'a self, track_id: &'a TrackId) -> YtmFuture<'a, Vec<BrowseSection>> {
        let id = track_id.as_str().to_owned();
        Box::pin(async move {
            let details = self
                .client
                .query()
                .music_details(&id)
                .await
                .map_err(map_rp_error)?;
            let Some(related_id) = details.related_id else {
                return Ok(Vec::new());
            };
            let related = self
                .client
                .query()
                .music_related(&related_id)
                .await
                .map_err(map_rp_error)?;
            let mut sections = Vec::new();
            if !related.tracks.is_empty() {
                sections.push(BrowseSection {
                    title: "You might also like".to_owned(),
                    subtitle: None,
                    items: related
                        .tracks
                        .into_iter()
                        .map(|t| BrowseItem::Track(map_track_item(t)))
                        .collect(),
                    more_browse_id: None,
                });
            }
            if !related.albums.is_empty() {
                sections.push(BrowseSection {
                    title: "Recommended albums".to_owned(),
                    subtitle: None,
                    items: related
                        .albums
                        .into_iter()
                        .map(|a| BrowseItem::Album(map_album_item(a)))
                        .collect(),
                    more_browse_id: None,
                });
            }
            if !related.playlists.is_empty() {
                sections.push(BrowseSection {
                    title: "Recommended playlists".to_owned(),
                    subtitle: None,
                    items: related
                        .playlists
                        .into_iter()
                        .map(|p| BrowseItem::Playlist(map_playlist_item(p)))
                        .collect(),
                    more_browse_id: None,
                });
            }
            if !related.artists.is_empty() {
                sections.push(BrowseSection {
                    title: "Similar artists".to_owned(),
                    subtitle: None,
                    items: related
                        .artists
                        .into_iter()
                        .map(|a| BrowseItem::Artist(map_artist_item(a)))
                        .collect(),
                    more_browse_id: None,
                });
            }
            Ok(sections)
        })
    }

    fn lyrics<'a>(&'a self, track_id: &'a TrackId) -> YtmFuture<'a, Option<LyricsResult>> {
        let id = track_id.as_str().to_owned();
        Box::pin(async move {
            let details = self
                .client
                .query()
                .music_details(&id)
                .await
                .map_err(map_rp_error)?;
            let Some(lyrics_id) = details.lyrics_id else {
                return Ok(None);
            };
            let lyrics = self
                .client
                .query()
                .music_lyrics(&lyrics_id)
                .await
                .map_err(map_rp_error)?;
            let text = lyrics.body.trim().to_owned();
            if text.is_empty() {
                return Ok(None);
            }
            let source = (!lyrics.footer.trim().is_empty()).then(|| lyrics.footer.trim().to_owned());
            Ok(Some(LyricsResult { text, source }))
        })
    }

    fn resolve_audio_stream<'a>(
        &'a self,
        track_id: &'a TrackId,
        quality: AudioQuality,
    ) -> YtmFuture<'a, ResolvedAudioStream> {
        let id = track_id.as_str().to_owned();
        Box::pin(async move {
            const STREAM_CLIENTS: &[ClientType] = &[
                ClientType::Ios,
                ClientType::Android,
                ClientType::Mobile,
                ClientType::Desktop,
                ClientType::Tv,
            ];
            let mut last_err: Option<YtmError> = None;
            for &client_type in STREAM_CLIENTS {
                let player = match self
                    .client
                    .query()
                    .player_from_client(&id, client_type)
                    .await
                {
                    Ok(player) => player,
                    Err(err) => {
                        debug!(
                            track_id = %id,
                            client = ?client_type,
                            %err,
                            "InnerTube client failed to resolve player, trying next client"
                        );
                        last_err = Some(map_rp_error(err));
                        continue;
                    }
                };
                let candidates: Vec<StreamCandidate> = player
                    .audio_streams
                    .into_iter()
                    .map(|s| StreamCandidate {
                        url: s.url,
                        mime_type: s.mime,
                        codec: format!("{:?}", s.codec),
                        bitrate_bps: s.bitrate,
                        content_length: Some(s.size).filter(|&n| n > 0),
                        drm: false,
                    })
                    .collect();
                match select_best_audio_stream(&candidates, quality) {
                    Ok(chosen) => {
                        let has_pot = chosen.url.contains("pot=");
                        debug!(
                            track_id = %id,
                            client = ?player.client_type,
                            codec = %chosen.codec,
                            bitrate_bps = chosen.bitrate_bps,
                            content_length = ?chosen.content_length,
                            has_pot,
                            "selected YouTube Music audio stream"
                        );
                        return Ok(chosen);
                    }
                    Err(err) => {
                        debug!(
                            track_id = %id,
                            client = ?player.client_type,
                            %err,
                            "InnerTube client returned no playable audio streams, trying next client"
                        );
                        last_err = Some(err);
                    }
                }
            }
            Err(last_err.unwrap_or_else(|| {
                YtmError::Client("no InnerTube client returned playable audio streams".to_owned())
            }))
        })
    }
}

fn map_rp_error(err: rustypipe::error::Error) -> YtmError {
    YtmError::Client(err.to_string())
}

fn map_thumbnails(items: Vec<rp::Thumbnail>) -> Vec<Thumbnail> {
    items
        .into_iter()
        .map(|t| Thumbnail::new(t.url, Some(t.width), Some(t.height)))
        .collect()
}

fn map_artist_ref(artist: rp::ArtistId) -> ArtistRef {
    ArtistRef::new(artist.id.map(ArtistId::new), artist.name)
}

fn map_album_type(kind: rp::AlbumType) -> AlbumType {
    match kind {
        rp::AlbumType::Album => AlbumType::Album,
        rp::AlbumType::Single => AlbumType::Single,
        rp::AlbumType::Ep => AlbumType::Ep,
        _ => AlbumType::Unknown,
    }
}

fn map_track_item(item: rp::TrackItem) -> Track {
    Track {
        id: TrackId::new(item.id),
        title: item.name,
        artists: item.artists.into_iter().map(map_artist_ref).collect(),
        album: item.album.map(|a| AlbumRef::new(Some(AlbumId::new(a.id)), a.name)),
        duration_ms: item.duration.map(|s| u64::from(s).saturating_mul(1_000)),
        thumbnails: map_thumbnails(item.cover),
        is_explicit: false,
        is_available: true,
        like_status: LikeStatus::Indifferent,
        playlist_set_video_id: None,
    }
}

fn map_album_item(item: rp::AlbumItem) -> AlbumSummary {
    AlbumSummary {
        id: AlbumId::new(item.id),
        title: item.name,
        artists: item.artists.into_iter().map(map_artist_ref).collect(),
        year: item.year,
        album_type: map_album_type(item.album_type),
        thumbnails: map_thumbnails(item.cover),
    }
}

fn map_playlist_item(item: rp::MusicPlaylistItem) -> PlaylistSummary {
    PlaylistSummary {
        id: PlaylistId::new(item.id),
        title: item.name,
        author: item
            .channel
            .map(|c| ArtistRef::new(Some(ArtistId::new(c.id)), c.name)),
        track_count: item.track_count.and_then(|c| usize::try_from(c).ok()),
        thumbnails: map_thumbnails(item.thumbnail),
        is_local: false,
    }
}

fn map_artist_item(item: rp::ArtistItem) -> ArtistSummary {
    ArtistSummary {
        id: ArtistId::new(item.id),
        name: item.name,
        subscribers: item.subscriber_count.map(format_subscribers),
        thumbnails: map_thumbnails(item.avatar),
    }
}

fn map_charts_to_sections(charts: rp::MusicCharts) -> Vec<BrowseSection> {
    let mut sections = Vec::new();
    if !charts.top_tracks.is_empty() {
        sections.push(BrowseSection {
            title: "Top songs".to_owned(),
            subtitle: None,
            items: charts
                .top_tracks
                .into_iter()
                .map(|t| BrowseItem::Track(map_track_item(t)))
                .collect(),
            more_browse_id: charts.top_playlist_id,
        });
    }
    if !charts.trending_tracks.is_empty() {
        sections.push(BrowseSection {
            title: "Trending".to_owned(),
            subtitle: None,
            items: charts
                .trending_tracks
                .into_iter()
                .map(|t| BrowseItem::Track(map_track_item(t)))
                .collect(),
            more_browse_id: charts.trending_playlist_id,
        });
    }
    if !charts.artists.is_empty() {
        sections.push(BrowseSection {
            title: "Top artists".to_owned(),
            subtitle: None,
            items: charts
                .artists
                .into_iter()
                .map(|a| BrowseItem::Artist(map_artist_item(a)))
                .collect(),
            more_browse_id: None,
        });
    }
    if !charts.playlists.is_empty() {
        sections.push(BrowseSection {
            title: "Chart playlists".to_owned(),
            subtitle: None,
            items: charts
                .playlists
                .into_iter()
                .map(|p| BrowseItem::Playlist(map_playlist_item(p)))
                .collect(),
            more_browse_id: None,
        });
    }
    sections
}

fn format_subscribers(count: u64) -> String {
    if count >= 1_000_000 {
        format!("{:.1}M subscribers", (count as f64) / 1_000_000.0)
    } else if count >= 1_000 {
        format!("{:.1}K subscribers", (count as f64) / 1_000.0)
    } else {
        format!("{count} subscribers")
    }
}
