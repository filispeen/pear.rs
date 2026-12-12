use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use flume::{Receiver, Sender, TrySendError};
use tracing::{debug, trace, warn};

const EVENT_SUBSCRIBER_CAPACITY: usize = 256;
const POSITION_TICK_HIGH_WATERMARK: usize = 192;

use crate::config::{AppConfig, AudioQuality, PluginsConfig, WindowConfig};
use crate::error::{CoreError, CoreResult};
use crate::models::{
    AlbumId, AlbumSummary, ArtistId, ArtistSummary, AuthState, LikeStatus, PlaylistId,
    PlaylistPrivacy, PlaylistSummary, QueueEntry, RepeatMode, Track, TrackId,
};
use crate::state::{PlayerSnapshot, SponsorSegment};

/// Severity level for UI toast notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastLevel {
    Info,
    Success,
    Warning,
    Error,
}

/// Runtime availability status of the `rustypipe-botguard` sidecar binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotguardStatus {
    Checking,
    Active(String),
    NotFound,
}

/// Commands sent from the UI, system hotkeys, SMTC/MPRIS, or plugins to the background coordinator.
#[derive(Clone)]
pub enum AppCommand {
    Play,
    Pause,
    TogglePlayPause,
    Stop,
    NextTrack,
    PreviousTrack,
    SeekTo { position_ms: u64 },
    SetVolume(f32),
    ToggleMute,
    SetPlaybackSpeed(f32),
    SetRepeatMode(RepeatMode),
    CycleRepeatMode,
    ToggleShuffle,
    PlayTracks { tracks: Vec<Track>, start_index: usize },
    EnqueueNext(Track),
    EnqueueBack(Track),
    JumpToQueueIndex(usize),
    RemoveQueueIndex(usize),
    MoveQueueEntry { from: usize, to: usize },
    ClearQueue,
    SetLikeStatus { track_id: TrackId, status: LikeStatus },
    StartRadio(TrackId),
    SetPluginEnabled { plugin_id: String, enabled: bool },
    UpdatePluginSetting {
        plugin_id: String,
        key: String,
        value: serde_json::Value,
    },
    QueryPluginSecretStatus {
        plugin_id: String,
        key: String,
    },
    SavePluginSecret {
        plugin_id: String,
        key: String,
        value: String,
    },
    ClearPluginSecret {
        plugin_id: String,
        key: String,
    },
    RequestDownload(Track),
    SaveCookieHeader(String),
    ImportCookiesTxt(String),
    StartBrowserSignIn,
    CancelBrowserSignIn,
    ImportFirefoxCookies {
        profile_path: Option<PathBuf>,
    },
    SignOut,
    RefreshAuth,
    SyncLibrary,
    CreatePlaylist {
        title: String,
        description: Option<String>,
        is_local: bool,
        initial_tracks: Vec<TrackId>,
    },
    DeletePlaylist {
        playlist_id: PlaylistId,
    },
    AddTracksToPlaylist {
        playlist_id: PlaylistId,
        tracks: Vec<Track>,
    },
    /// Removes a track from a playlist.
    ///
    /// For remote YouTube Music playlists, `set_video_id` must be the track's
    /// `playlistSetVideoId`. For `local:` SQLite playlists, `set_video_id` may
    /// optionally specify a 0-based stringified position hint; otherwise the
    /// first matching `track_id` is removed.
    RemoveTrackFromPlaylist {
        playlist_id: PlaylistId,
        track_id: TrackId,
        set_video_id: Option<String>,
    },
    EditPlaylist {
        playlist_id: PlaylistId,
        title: String,
        description: Option<String>,
        privacy: Option<PlaylistPrivacy>,
    },
    ReorderPlaylistTrack {
        playlist_id: PlaylistId,
        from_index: usize,
        to_index: usize,
        set_video_id: Option<String>,
        successor_set_video_id: Option<String>,
    },
    SetArtistSubscribed {
        channel_id: ArtistId,
        subscribed: bool,
    },
    SetAlbumSaved {
        album_id: AlbumId,
        audio_playlist_id: Option<PlaylistId>,
        saved: bool,
    },
    SetPlaylistSaved {
        playlist_id: PlaylistId,
        saved: bool,
    },
    SetAudioQuality(AudioQuality),
    UpdateConfig(Box<AppConfig>),
    SaveWindowBounds(WindowConfig),
    Shutdown(Sender<()>),
}

impl std::fmt::Debug for AppCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SaveCookieHeader(_) => f.write_str("SaveCookieHeader(<redacted>)"),
            Self::ImportCookiesTxt(_) => f.write_str("ImportCookiesTxt(<redacted>)"),
            Self::StartBrowserSignIn => f.write_str("StartBrowserSignIn"),
            Self::CancelBrowserSignIn => f.write_str("CancelBrowserSignIn"),
            Self::ImportFirefoxCookies { profile_path } => f
                .debug_struct("ImportFirefoxCookies")
                .field("profile_path", profile_path)
                .finish(),
            Self::SavePluginSecret { plugin_id, key, .. } => f
                .debug_struct("SavePluginSecret")
                .field("plugin_id", plugin_id)
                .field("key", key)
                .field("value", &"<redacted>")
                .finish(),
            Self::Play => f.write_str("Play"),
            Self::Pause => f.write_str("Pause"),
            Self::TogglePlayPause => f.write_str("TogglePlayPause"),
            Self::Stop => f.write_str("Stop"),
            Self::NextTrack => f.write_str("NextTrack"),
            Self::PreviousTrack => f.write_str("PreviousTrack"),
            Self::SeekTo { position_ms } => f
                .debug_struct("SeekTo")
                .field("position_ms", position_ms)
                .finish(),
            Self::SetVolume(v) => f.debug_tuple("SetVolume").field(v).finish(),
            Self::ToggleMute => f.write_str("ToggleMute"),
            Self::SetPlaybackSpeed(s) => f.debug_tuple("SetPlaybackSpeed").field(s).finish(),
            Self::SetRepeatMode(m) => f.debug_tuple("SetRepeatMode").field(m).finish(),
            Self::CycleRepeatMode => f.write_str("CycleRepeatMode"),
            Self::ToggleShuffle => f.write_str("ToggleShuffle"),
            Self::PlayTracks { tracks, start_index } => f
                .debug_struct("PlayTracks")
                .field("tracks_len", &tracks.len())
                .field("start_index", start_index)
                .finish(),
            Self::JumpToQueueIndex(idx) => f.debug_tuple("JumpToQueueIndex").field(idx).finish(),
            Self::EnqueueNext(t) => f.debug_tuple("EnqueueNext").field(&t.id).finish(),
            Self::EnqueueBack(t) => f.debug_tuple("EnqueueBack").field(&t.id).finish(),
            Self::RemoveQueueIndex(idx) => f.debug_tuple("RemoveQueueIndex").field(idx).finish(),
            Self::MoveQueueEntry { from, to } => f
                .debug_struct("MoveQueueEntry")
                .field("from", from)
                .field("to", to)
                .finish(),
            Self::ClearQueue => f.write_str("ClearQueue"),
            Self::StartRadio(id) => f.debug_tuple("StartRadio").field(id).finish(),
            Self::SetLikeStatus { track_id, status } => f
                .debug_struct("SetLikeStatus")
                .field("track_id", track_id)
                .field("status", status)
                .finish(),
            Self::SetPluginEnabled { plugin_id, enabled } => f
                .debug_struct("SetPluginEnabled")
                .field("plugin_id", plugin_id)
                .field("enabled", enabled)
                .finish(),
            Self::UpdatePluginSetting { plugin_id, key, .. } => f
                .debug_struct("UpdatePluginSetting")
                .field("plugin_id", plugin_id)
                .field("key", key)
                .finish(),
            Self::QueryPluginSecretStatus { plugin_id, key } => f
                .debug_struct("QueryPluginSecretStatus")
                .field("plugin_id", plugin_id)
                .field("key", key)
                .finish(),
            Self::ClearPluginSecret { plugin_id, key } => f
                .debug_struct("ClearPluginSecret")
                .field("plugin_id", plugin_id)
                .field("key", key)
                .finish(),
            Self::RequestDownload(t) => f.debug_tuple("RequestDownload").field(&t.id).finish(),
            Self::SignOut => f.write_str("SignOut"),
            Self::RefreshAuth => f.write_str("RefreshAuth"),
            Self::SyncLibrary => f.write_str("SyncLibrary"),
            Self::CreatePlaylist {
                title,
                is_local,
                initial_tracks,
                ..
            } => f
                .debug_struct("CreatePlaylist")
                .field("title", title)
                .field("is_local", is_local)
                .field("initial_tracks_len", &initial_tracks.len())
                .finish(),
            Self::DeletePlaylist { playlist_id } => f
                .debug_struct("DeletePlaylist")
                .field("playlist_id", playlist_id)
                .finish(),
            Self::AddTracksToPlaylist {
                playlist_id,
                tracks,
            } => f
                .debug_struct("AddTracksToPlaylist")
                .field("playlist_id", playlist_id)
                .field("tracks_len", &tracks.len())
                .finish(),
            Self::RemoveTrackFromPlaylist {
                playlist_id,
                track_id,
                ..
            } => f
                .debug_struct("RemoveTrackFromPlaylist")
                .field("playlist_id", playlist_id)
                .field("track_id", track_id)
                .finish(),
            Self::EditPlaylist {
                playlist_id,
                title,
                privacy,
                ..
            } => f
                .debug_struct("EditPlaylist")
                .field("playlist_id", playlist_id)
                .field("title", title)
                .field("privacy", privacy)
                .finish(),
            Self::ReorderPlaylistTrack {
                playlist_id,
                from_index,
                to_index,
                ..
            } => f
                .debug_struct("ReorderPlaylistTrack")
                .field("playlist_id", playlist_id)
                .field("from_index", from_index)
                .field("to_index", to_index)
                .finish(),
            Self::SetArtistSubscribed {
                channel_id,
                subscribed,
            } => f
                .debug_struct("SetArtistSubscribed")
                .field("channel_id", channel_id)
                .field("subscribed", subscribed)
                .finish(),
            Self::SetAlbumSaved {
                album_id,
                saved,
                ..
            } => f
                .debug_struct("SetAlbumSaved")
                .field("album_id", album_id)
                .field("saved", saved)
                .finish(),
            Self::SetPlaylistSaved { playlist_id, saved } => f
                .debug_struct("SetPlaylistSaved")
                .field("playlist_id", playlist_id)
                .field("saved", saved)
                .finish(),
            Self::SetAudioQuality(q) => f.debug_tuple("SetAudioQuality").field(q).finish(),
            Self::UpdateConfig(_) => f.write_str("UpdateConfig(..)"),
            Self::SaveWindowBounds(w) => f.debug_tuple("SaveWindowBounds").field(w).finish(),
            Self::Shutdown(_) => f.write_str("Shutdown(..)"),
        }
    }
}

/// Events broadcast to all subscribers (GPUI UI, plugins, SMTC/MPRIS, tray).
#[derive(Debug, Clone)]
pub enum AppEvent {
    PlayerStateChanged(PlayerSnapshot),
    PlaybackPositionTick { position_ms: u64, duration_ms: u64 },
    TrackChanged(Option<Track>),
    TrackAccentChanged {
        track_id: TrackId,
        rgb: [u8; 3],
    },
    QueueChanged {
        entries: Vec<QueueEntry>,
        current_index: Option<usize>,
    },
    SponsorSegmentsLoaded {
        track_id: TrackId,
        segments: Vec<SponsorSegment>,
    },
    PluginToggled {
        plugin_id: String,
        enabled: bool,
    },
    PluginsStateChanged(PluginsConfig),
    PluginSecretStatusChanged {
        plugin_id: String,
        key: String,
        configured: bool,
    },
    ConfigChanged(Box<AppConfig>),
    DownloadTrackRequested(Track),
    Toast {
        level: ToastLevel,
        message: String,
    },
    BotguardStatusChanged(BotguardStatus),
    AuthStateChanged(AuthState),
    LibrarySynced {
        playlists: Vec<PlaylistSummary>,
        liked_tracks: Vec<Track>,
        history: Vec<Track>,
        albums: Vec<AlbumSummary>,
        artists: Vec<ArtistSummary>,
        subscriptions: Vec<ArtistSummary>,
    },
    ArtistSubscriptionChanged {
        channel_id: ArtistId,
        subscribed: bool,
    },
    LibraryItemSavedChanged {
        item_id: String,
        saved: bool,
    },
    LibraryChanged,
}

/// Non-blocking `flume`-based command and event bus, safe for bridging Tokio and GPUI.
#[derive(Clone)]
pub struct EventBus {
    inner: Arc<EventBusInner>,
}

struct EventBusInner {
    command_tx: Sender<AppCommand>,
    event_subscribers: Mutex<Vec<Sender<AppEvent>>>,
}

impl EventBus {
    /// Creates a new event bus and returns `(EventBus, Receiver<AppCommand>)`
    /// for the background command coordinator.
    #[must_use]
    pub fn new() -> (Self, Receiver<AppCommand>) {
        let (command_tx, command_rx) = flume::unbounded();
        let bus = Self {
            inner: Arc::new(EventBusInner {
                command_tx,
                event_subscribers: Mutex::new(Vec::new()),
            }),
        };
        (bus, command_rx)
    }

    /// Sends a command without blocking the current thread.
    pub fn send_command(&self, command: AppCommand) -> CoreResult<()> {
        trace!(?command, "sending app command");
        self.inner
            .command_tx
            .send(command)
            .map_err(|_| CoreError::EventBusClosed)
    }

    /// Registers a new subscriber to the `AppEvent` stream.
    ///
    /// The returned `flume::Receiver` supports both synchronous `try_recv()` (for UI)
    /// and asynchronous `recv_async()` (for `cx.spawn` and Tokio tasks).
    #[must_use]
    pub fn subscribe_events(&self) -> Receiver<AppEvent> {
        let (tx, rx) = flume::bounded(EVENT_SUBSCRIBER_CAPACITY);
        let mut subscribers = self
            .inner
            .event_subscribers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        subscribers.push(tx);
        debug!(subscriber_count = subscribers.len(), "registered event subscriber");
        rx
    }

    /// Publishes an event to all active subscribers without blocking, pruning closed channels.
    pub fn publish_event(&self, event: AppEvent) {
        trace!(?event, "publishing app event");
        let is_position_tick = matches!(event, AppEvent::PlaybackPositionTick { .. });
        let mut subscribers = self
            .inner
            .event_subscribers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let before = subscribers.len();
        subscribers.retain(|tx| {
            if tx.is_disconnected() {
                return false;
            }
            if is_position_tick && tx.len() >= POSITION_TICK_HIGH_WATERMARK {
                return true;
            }
            match tx.try_send(event.clone()) {
                Ok(()) => true,
                Err(TrySendError::Full(_)) => {
                    warn!(
                        queue_len = tx.len(),
                        capacity = EVENT_SUBSCRIBER_CAPACITY,
                        "dropping event for slow subscriber"
                    );
                    true
                }
                Err(TrySendError::Disconnected(_)) => false,
            }
        });
        let dropped = before.saturating_sub(subscribers.len());
        if dropped > 0 {
            warn!(dropped, remaining = subscribers.len(), "pruned disconnected event subscribers");
        }
    }

    /// Number of active event subscribers.
    #[must_use]
    pub fn subscriber_count(&self) -> usize {
        self.inner
            .event_subscribers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_and_fanout_events_deliver_and_prune_disconnected() -> CoreResult<()> {
        let (bus, cmd_rx) = EventBus::new();
        let sub_a = bus.subscribe_events();
        let sub_b = bus.subscribe_events();
        assert_eq!(bus.subscriber_count(), 2);

        bus.send_command(AppCommand::TogglePlayPause)?;
        assert!(matches!(cmd_rx.try_recv(), Ok(AppCommand::TogglePlayPause)));

        bus.publish_event(AppEvent::Toast {
            level: ToastLevel::Info,
            message: "Ready".to_owned(),
        });
        assert!(matches!(
            sub_a.try_recv(),
            Ok(AppEvent::Toast {
                level: ToastLevel::Info,
                ..
            })
        ));
        assert!(matches!(
            sub_b.try_recv(),
            Ok(AppEvent::Toast {
                level: ToastLevel::Info,
                ..
            })
        ));

        drop(sub_b);
        bus.publish_event(AppEvent::TrackChanged(None));
        assert_eq!(bus.subscriber_count(), 1);
        assert!(matches!(sub_a.try_recv(), Ok(AppEvent::TrackChanged(None))));

        Ok(())
    }

    #[test]
    fn bounded_event_bus_reserves_slots_for_critical_events_and_never_blocks() {
        let (bus, _cmd_rx) = EventBus::new();
        let sub = bus.subscribe_events();

        // Fill with more than 192 position ticks; ticks must stop at the 192 watermark.
        for i in 0..220u64 {
            bus.publish_event(AppEvent::PlaybackPositionTick {
                position_ms: i * 250,
                duration_ms: 180_000,
            });
        }
        assert_eq!(sub.len(), POSITION_TICK_HIGH_WATERMARK);
        assert_eq!(bus.subscriber_count(), 1);

        // All 64 reserved slots accept critical events without dropping them.
        for i in 0..(EVENT_SUBSCRIBER_CAPACITY - POSITION_TICK_HIGH_WATERMARK) {
            bus.publish_event(AppEvent::Toast {
                level: ToastLevel::Info,
                message: format!("critical-{i}"),
            });
        }
        assert_eq!(sub.len(), EVENT_SUBSCRIBER_CAPACITY);

        // Publishing when completely full must not block and must keep the subscriber registered.
        bus.publish_event(AppEvent::TrackChanged(None));
        assert_eq!(sub.len(), EVENT_SUBSCRIBER_CAPACITY);
        assert_eq!(bus.subscriber_count(), 1);
    }

    #[test]
    fn botguard_status_event_uses_reserved_slots_after_position_ticks() {
        let (bus, _cmd_rx) = EventBus::new();
        let sub = bus.subscribe_events();

        for i in 0..220u64 {
            bus.publish_event(AppEvent::PlaybackPositionTick {
                position_ms: i * 250,
                duration_ms: 180_000,
            });
        }
        assert_eq!(sub.len(), POSITION_TICK_HIGH_WATERMARK);

        bus.publish_event(AppEvent::BotguardStatusChanged(BotguardStatus::Active(
            "0.1.2".to_owned(),
        )));
        assert_eq!(sub.len(), POSITION_TICK_HIGH_WATERMARK + 1);

        let mut saw_status = false;
        while let Ok(ev) = sub.try_recv() {
            if matches!(
                ev,
                AppEvent::BotguardStatusChanged(BotguardStatus::Active(ref ver)) if ver == "0.1.2"
            ) {
                saw_status = true;
            }
        }
        assert!(saw_status);
    }
}
