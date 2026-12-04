use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::models::track::{AlbumId, ArtistId, ArtistRef, PlaylistId, Thumbnail, Track};

/// Тип релізу альбому в YouTube Music.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlbumType {
    #[default]
    Album,
    Single,
    Ep,
    Unknown,
}

/// Скорочена картка альбому для списків, рекомендацій та пошуку.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlbumSummary {
    pub id: AlbumId,
    pub title: String,
    #[serde(default)]
    pub artists: Vec<ArtistRef>,
    pub year: Option<u16>,
    #[serde(default)]
    pub album_type: AlbumType,
    #[serde(default)]
    pub thumbnails: Vec<Thumbnail>,
}

/// Повна сторінка альбому з треками.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Album {
    pub id: AlbumId,
    pub title: String,
    #[serde(default)]
    pub artists: Vec<ArtistRef>,
    pub year: Option<u16>,
    #[serde(default)]
    pub album_type: AlbumType,
    pub description: Option<String>,
    #[serde(default)]
    pub thumbnails: Vec<Thumbnail>,
    #[serde(default)]
    pub tracks: Vec<Track>,
    /// Ідентифікатор аудіоплейлиста YouTube для запуску радіо/відтворення альбому.
    pub audio_playlist_id: Option<PlaylistId>,
}

/// Скорочена картка плейлиста для бібліотеки, головної сторінки та пошуку.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistSummary {
    pub id: PlaylistId,
    pub title: String,
    pub author: Option<ArtistRef>,
    pub track_count: Option<usize>,
    #[serde(default)]
    pub thumbnails: Vec<Thumbnail>,
    #[serde(default)]
    pub is_local: bool,
}

/// Повна сторінка плейлиста (віддаленого YouTube Music або локального SQLite).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Playlist {
    pub id: PlaylistId,
    pub title: String,
    pub author: Option<ArtistRef>,
    pub description: Option<String>,
    #[serde(default)]
    pub thumbnails: Vec<Thumbnail>,
    pub track_count: Option<usize>,
    #[serde(default)]
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub is_local: bool,
    pub updated_at: Option<Timestamp>,
}

/// Скорочена картка виконавця.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistSummary {
    pub id: ArtistId,
    pub name: String,
    pub subscribers: Option<String>,
    #[serde(default)]
    pub thumbnails: Vec<Thumbnail>,
}

/// Повна сторінка виконавця.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artist {
    pub id: ArtistId,
    pub name: String,
    pub description: Option<String>,
    pub subscribers: Option<String>,
    #[serde(default)]
    pub thumbnails: Vec<Thumbnail>,
    #[serde(default)]
    pub top_tracks: Vec<Track>,
    #[serde(default)]
    pub albums: Vec<AlbumSummary>,
    #[serde(default)]
    pub singles: Vec<AlbumSummary>,
    #[serde(default)]
    pub related_artists: Vec<ArtistSummary>,
}

/// Універсальний елемент вітрин Home / Explore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BrowseItem {
    Track(Track),
    Album(AlbumSummary),
    Playlist(PlaylistSummary),
    Artist(ArtistSummary),
}

/// Горизонтальна або спискова секція на екранах Home / Explore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowseSection {
    pub title: String,
    pub subtitle: Option<String>,
    #[serde(default)]
    pub items: Vec<BrowseItem>,
    pub more_browse_id: Option<String>,
}

/// Фільтр пошуку YouTube Music.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchFilter {
    #[default]
    All,
    Songs,
    Videos,
    Albums,
    Playlists,
    Artists,
}

impl SearchFilter {
    /// Повертає підпис фільтра для інтерфейсу.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Songs => "Songs",
            Self::Videos => "Videos",
            Self::Albums => "Albums",
            Self::Playlists => "Playlists",
            Self::Artists => "Artists",
        }
    }

    /// Усі доступні фільтри в порядку відображення.
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &[
            Self::All,
            Self::Songs,
            Self::Videos,
            Self::Albums,
            Self::Playlists,
            Self::Artists,
        ]
    }
}

/// Результати пошукового запиту з підтримкою пагінації.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResults {
    pub query: String,
    pub filter: SearchFilter,
    #[serde(default)]
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub albums: Vec<AlbumSummary>,
    #[serde(default)]
    pub playlists: Vec<PlaylistSummary>,
    #[serde(default)]
    pub artists: Vec<ArtistSummary>,
    pub continuation: Option<String>,
}

impl SearchResults {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
            && self.albums.is_empty()
            && self.playlists.is_empty()
            && self.artists.is_empty()
    }
}