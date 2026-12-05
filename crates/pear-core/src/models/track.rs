use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};

macro_rules! define_string_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Creates an identifier from any string.
            #[must_use]
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            /// Returns the inner string slice.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }

            /// Returns whether the identifier is empty.
            #[must_use]
            pub fn is_empty(&self) -> bool {
                self.0.trim().is_empty()
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self(value)
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_owned())
            }
        }
    };
}

define_string_id!(
    /// Track identifier (YouTube video ID).
    TrackId
);
define_string_id!(
    /// Artist identifier (browse/channel ID).
    ArtistId
);
define_string_id!(
    /// Album identifier (browse ID).
    AlbumId
);
define_string_id!(
    /// Playlist identifier (YouTube playlist ID or local UUID).
    PlaylistId
);

impl TrackId {
    /// Validated `TrackId` constructor rejecting empty values.
    pub fn try_new(value: impl Into<String>) -> CoreResult<Self> {
        let raw = value.into();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(CoreError::EmptyTrackId);
        }
        Ok(Self(trimmed.to_owned()))
    }
}

/// Cover art or avatar image with known dimensions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thumbnail {
    pub url: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

impl Thumbnail {
    #[must_use]
    pub fn new(url: impl Into<String>, width: Option<u32>, height: Option<u32>) -> Self {
        Self {
            url: url.into(),
            width,
            height,
        }
    }

    #[must_use]
    pub fn area(&self) -> u64 {
        u64::from(self.width.unwrap_or(0)) * u64::from(self.height.unwrap_or(0))
    }
}

/// Compact artist reference in track or album metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistRef {
    pub id: Option<ArtistId>,
    pub name: String,
}

impl ArtistRef {
    #[must_use]
    pub fn new(id: Option<ArtistId>, name: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
        }
    }
}

/// Compact album reference in track metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlbumRef {
    pub id: Option<AlbumId>,
    pub title: String,
}

impl AlbumRef {
    #[must_use]
    pub fn new(id: Option<AlbumId>, title: impl Into<String>) -> Self {
        Self {
            id,
            title: title.into(),
        }
    }
}

/// User rating status for a track.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LikeStatus {
    #[default]
    Indifferent,
    Like,
    Dislike,
}

/// Core domain model for a YouTube Music audio track.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    pub id: TrackId,
    pub title: String,
    #[serde(default)]
    pub artists: Vec<ArtistRef>,
    pub album: Option<AlbumRef>,
    /// Duration in milliseconds (convenient for JSON, SQLite, and accurate seeking).
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub thumbnails: Vec<Thumbnail>,
    #[serde(default)]
    pub is_explicit: bool,
    #[serde(default = "default_is_available")]
    pub is_available: bool,
    #[serde(default)]
    pub like_status: LikeStatus,
    /// Internal YouTube playlist item ID (required for removing from a playlist).
    pub playlist_set_video_id: Option<String>,
}

const fn default_is_available() -> bool {
    true
}

impl Track {
    /// Creates a minimal track with basic fields.
    #[must_use]
    pub fn new(id: TrackId, title: impl Into<String>) -> Self {
        Self {
            id,
            title: title.into(),
            artists: Vec::new(),
            album: None,
            duration_ms: None,
            thumbnails: Vec::new(),
            is_explicit: false,
            is_available: true,
            like_status: LikeStatus::Indifferent,
            playlist_set_video_id: None,
        }
    }

    /// Track duration as `std::time::Duration`.
    #[must_use]
    pub fn duration(&self) -> Option<Duration> {
        self.duration_ms.map(Duration::from_millis)
    }

    /// Formatted artist string (for example `"Artist A, Artist B"`).
    #[must_use]
    pub fn artists_display(&self) -> String {
        if self.artists.is_empty() {
            return "Unknown Artist".to_owned();
        }
        self.artists
            .iter()
            .map(|artist| artist.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Formatted duration (`M:SS`, `H:MM:SS`, or `--:--`).
    #[must_use]
    pub fn duration_display(&self) -> String {
        self.duration()
            .map_or_else(|| "--:--".to_owned(), format_duration)
    }

    /// Selects the optimal cover image for the given target width:
    /// the smallest one with width `>= target_width`, or the largest available.
    #[must_use]
    pub fn best_thumbnail(&self, target_width: u32) -> Option<&Thumbnail> {
        let smallest_matching = self
            .thumbnails
            .iter()
            .filter(|thumb| thumb.width.is_some_and(|w| w >= target_width))
            .min_by_key(|thumb| (thumb.width.unwrap_or(u32::MAX), thumb.area()));

        smallest_matching.or_else(|| self.largest_thumbnail())
    }

    /// Returns the highest-resolution cover image.
    #[must_use]
    pub fn largest_thumbnail(&self) -> Option<&Thumbnail> {
        self.thumbnails
            .iter()
            .max_by_key(|thumb| (thumb.width.unwrap_or(0), thumb.area()))
            .or_else(|| self.thumbnails.first())
    }

    /// Direct URL to the track on YouTube Music.
    #[must_use]
    pub fn watch_url(&self) -> String {
        format!("https://music.youtube.com/watch?v={}", self.id)
    }
}

/// Formats a `Duration` as `M:SS` or `H:MM:SS`.
#[must_use]
pub fn format_duration(duration: Duration) -> String {
    let total_secs = duration.as_secs();
    let hours = total_secs / 3600;
    let minutes = (total_secs % 3600) / 60;
    let seconds = total_secs % 60;

    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_id_rejects_blank() {
        assert!(matches!(
            TrackId::try_new("   "),
            Err(CoreError::EmptyTrackId)
        ));
    }

    #[test]
    fn track_id_trims_valid_value() -> CoreResult<()> {
        let id = TrackId::try_new("  dQw4w9WgXcQ ")?;
        assert_eq!(id.as_str(), "dQw4w9WgXcQ");
        Ok(())
    }

    #[test]
    fn best_thumbnail_selects_smallest_sufficient_or_largest() {
        let mut track = Track::new(TrackId::new("abc12345678"), "Sample");
        track.thumbnails = vec![
            Thumbnail::new("https://img/60", Some(60), Some(60)),
            Thumbnail::new("https://img/226", Some(226), Some(226)),
            Thumbnail::new("https://img/544", Some(544), Some(544)),
        ];

        assert_eq!(
            track.best_thumbnail(120).map(|t| t.url.as_str()),
            Some("https://img/226")
        );
        assert_eq!(
            track.best_thumbnail(226).map(|t| t.url.as_str()),
            Some("https://img/226")
        );
        assert_eq!(
            track.best_thumbnail(1024).map(|t| t.url.as_str()),
            Some("https://img/544")
        );
    }

    #[test]
    fn duration_formatting_handles_minutes_and_hours() {
        assert_eq!(format_duration(Duration::from_secs(0)), "0:00");
        assert_eq!(format_duration(Duration::from_secs(65)), "1:05");
        assert_eq!(format_duration(Duration::from_secs(3661)), "1:01:01");
    }

    #[test]
    fn artists_display_formats_list_and_fallback() {
        let mut track = Track::new(TrackId::new("abc12345678"), "Sample");
        assert_eq!(track.artists_display(), "Unknown Artist");

        track.artists = vec![
            ArtistRef::new(None, "Daft Punk"),
            ArtistRef::new(None, "Pharrell Williams"),
        ];
        assert_eq!(track.artists_display(), "Daft Punk, Pharrell Williams");
    }
}