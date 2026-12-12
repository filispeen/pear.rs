//! Core domain logic for `pear-rs`: models, errors, player state, event bus, and configuration.

pub mod config;
pub mod error;
pub mod events;
pub mod models;
pub mod state;

pub use config::{
    AppConfig, AudioConfig, AudioQuality, CONFIG_SCHEMA_VERSION, PluginsConfig, PrivacyConfig, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH, ThemeConfig, WindowConfig,
    ThemeMode,
};
pub use error::{CoreError, CoreResult};
pub use events::{AppCommand, AppEvent, BotguardStatus, EventBus, ToastLevel};
pub use models::{
    Album, AlbumId, AuthState, AlbumRef, AlbumSummary, AlbumType, Artist, ArtistId, ArtistRef, ArtistSummary,
    BrowseItem, BrowsePage, BrowseSection, LikeStatus, PlaybackQueue, Playlist, PlaylistId,
    PlaylistPage, PlaylistPrivacy, PlaylistSummary,
    QueueEntry, QueueEntryId, RepeatMode, SearchFilter, SearchResults, Thumbnail, Track, TrackId,
    UserProfile, format_duration,
};pub use state::{BufferedRange, PlaybackStatus, PlayerSnapshot, SponsorCategory, SponsorSegment};
