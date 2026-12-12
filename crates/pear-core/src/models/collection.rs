use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::models::track::{AlbumId, ArtistId, ArtistRef, PlaylistId, Thumbnail, Track};

/// YouTube Music album release type.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlbumType {
    #[default]
    Album,
    Single,
    Ep,
    Unknown,
}

/// Compact album card for lists, recommendations, and search.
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

/// Full album page with tracks.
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
    /// YouTube audio playlist ID for starting radio or album playback.
    pub audio_playlist_id: Option<PlaylistId>,
}

/// Compact playlist card for the library, home page, and search.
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

/// Full playlist page (remote YouTube Music or local SQLite).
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
    #[serde(default)]
    pub continuation: Option<String>,
}

/// Privacy level for a YouTube Music playlist.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlaylistPrivacy {
    Public,
    Unlisted,
    #[default]
    Private,
}

impl PlaylistPrivacy {
    #[must_use]
    pub const fn as_api_str(self) -> &'static str {
        match self {
            Self::Public => "PUBLIC",
            Self::Unlisted => "UNLISTED",
            Self::Private => "PRIVATE",
        }
    }
}

/// Paginated slice of remote playlist tracks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistPage {
    #[serde(default)]
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub continuation: Option<String>,
}

/// Paginated browse feed (e.g. Home / Explore) with optional continuation token.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowsePage {
    #[serde(default)]
    pub sections: Vec<BrowseSection>,
    #[serde(default)]
    pub continuation: Option<String>,
}

/// Compact artist card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistSummary {
    pub id: ArtistId,
    pub name: String,
    pub subscribers: Option<String>,
    #[serde(default)]
    pub thumbnails: Vec<Thumbnail>,
}

/// Full artist page.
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
    pub videos: Vec<Track>,
    #[serde(default)]
    pub albums: Vec<AlbumSummary>,
    #[serde(default)]
    pub singles: Vec<AlbumSummary>,
    #[serde(default)]
    pub related_artists: Vec<ArtistSummary>,
}

/// Generic showcase item for Home and Explore screens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BrowseItem {
    Track(Track),
    Album(AlbumSummary),
    Playlist(PlaylistSummary),
    Artist(ArtistSummary),
}

/// Horizontal or list section on Home and Explore screens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowseSection {
    pub title: String,
    pub subtitle: Option<String>,
    #[serde(default)]
    pub items: Vec<BrowseItem>,
    pub more_browse_id: Option<String>,
}

/// YouTube Music search filter.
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
    /// Returns the UI label for the filter.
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

    /// All available filters in display order.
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

/// Paginated search query results.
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