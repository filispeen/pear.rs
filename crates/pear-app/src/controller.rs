use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use pear_audio::{
    AudioEngine, AudioEngineConfig, AudioEngineEvent, AudioSource, DecodeHint, NullAudioSink,
    StreamUrlResolver,
};
use pear_core::{
    AppCommand, AppConfig, AppEvent, BrowseItem, EventBus, PlaybackQueue, PlaybackStatus,
    PlayerSnapshot, ToastLevel, Track, TrackId,
};
use pear_storage::{AppPaths, ConfigStore, CoverCache, StorageDb};
use pear_ytm::{
    AudioQuality, ResolvedAudioStream, RustyPipeYtmProvider, YtmProvider, YtmStreamUrlResolver,
};
use reqwest::Client;
use tokio::runtime::Handle;
use tracing::{debug, info, warn};

const COVER_CACHE_MAX_BYTES: u64 = 128 * 1024 * 1024;
const COVER_CACHE_MAX_DIMENSION: u32 = 512;
const INITIAL_FEED_TRACK_LIMIT: usize = 25;

/// Runtime dependencies injected into [`spawn_app_controller`].
pub struct ControllerDeps {
    pub provider: Arc<dyn YtmProvider>,
    pub db: StorageDb,
    pub config_store: ConfigStore,
    pub cover_cache: CoverCache,
    pub http_client: Client,
    pub audio: AudioEngine,
}

/// Bootstrapped application configuration and background service handles.
pub struct AppBootstrap {
    pub config: AppConfig,
    pub deps: ControllerDeps,
}

/// Initializes local storage, configuration, InnerTube provider, and audio engine.
pub fn bootstrap_production(bus: &EventBus, handle: &Handle) -> anyhow::Result<AppBootstrap> {
    let paths = match AppPaths::resolve() {
        Ok(resolved) => resolved,
        Err(err) => {
            warn!(%err, "failed to resolve OS directories, falling back to temp directory");
            AppPaths::from_root(std::env::temp_dir().join("pear-rs"))
        }
    };
    paths
        .ensure_dirs()
        .context("failed to create pear-rs data directories")?;

    let config_store = ConfigStore::new(paths.config_file_path());
    let config = match config_store.load_or_default() {
        Ok(loaded) => loaded,
        Err(err) => {
            warn!(%err, "failed to load config.toml, using defaults");
            AppConfig::default()
        }
    };

    let db = StorageDb::open(paths.db_path()).context("failed to open SQLite database")?;
    let cover_cache = CoverCache::new(
        paths.cover_cache_dir(),
        COVER_CACHE_MAX_BYTES,
        COVER_CACHE_MAX_DIMENSION,
    )
    .context("failed to initialize cover art cache")?;

    let http_client = Client::builder()
        .user_agent("pear-rs/0.1")
        .build()
        .context("failed to build HTTP client")?;

    let rp_cache_dir = paths.cache_dir.join("rustypipe");
    let _ = std::fs::create_dir_all(&rp_cache_dir);
    let provider_impl = match RustyPipeYtmProvider::with_storage_dir(&rp_cache_dir) {
        Ok(client) => client,
        Err(err) => {
            warn!(%err, "failed to initialize RustyPipe storage cache, using in-memory client");
            RustyPipeYtmProvider::new()
        }
    };
    let provider: Arc<dyn YtmProvider> = Arc::new(provider_impl);

    let engine_config = AudioEngineConfig {
        output_device_id: config.audio.preferred_device.clone(),
        ..AudioEngineConfig::default()
    };
    let audio = match AudioEngine::start(
        bus.clone(),
        http_client.clone(),
        handle.clone(),
        engine_config.clone(),
    ) {
        Ok(engine) => engine,
        Err(err) => {
            warn!(%err, "failed to open CPAL audio output, falling back to NullAudioSink");
            AudioEngine::start_with_sink(
                bus.clone(),
                http_client.clone(),
                handle.clone(),
                engine_config,
                NullAudioSink::new(48_000, 2),
            )
            .context("failed to start fallback audio engine")?
        }
    };

    if let Err(err) = audio.set_volume(config.audio.volume) {
        warn!(%err, "failed to apply initial volume");
    }
    if let Err(err) = audio.set_muted(config.audio.muted) {
        warn!(%err, "failed to apply initial mute state");
    }
    if let Err(err) = audio.set_playback_speed(config.audio.playback_speed) {
        warn!(%err, "failed to apply initial playback speed");
    }

    Ok(AppBootstrap {
        config,
        deps: ControllerDeps {
            provider,
            db,
            config_store,
            cover_cache,
            http_client,
            audio,
        },
    })
}

enum InternalMessage {
    StreamResolved {
        generation: u64,
        track_id: TrackId,
        duration_ms: Option<u64>,
        result: Result<ResolvedAudioStream, String>,
    },
    InitialFeedLoaded(Vec<Track>),
    RadioLoaded {
        tracks: Vec<Track>,
    },
    RadioFailed(String),
}

enum PersistOp {
    SaveQueue {
        queue: Box<PlaybackQueue>,
        position_ms: u64,
    },
    SaveConfig(Box<AppConfig>),
    RecordHistory {
        track: Box<Track>,
        played_ms: u64,
    },
    UpsertTrack(Box<Track>),
}

struct AppController {
    handle: Handle,
    bus: EventBus,
    deps: ControllerDeps,
    stream_resolver: Arc<dyn StreamUrlResolver>,
    internal_tx: flume::Sender<InternalMessage>,
    persist_tx: flume::Sender<PersistOp>,
    config: AppConfig,
    queue: PlaybackQueue,
    snapshot: PlayerSnapshot,
    active_loaded_track: Option<TrackId>,
    pending_load_track: Option<TrackId>,
    load_generation: u64,
}

impl AppController {
    fn new(
        handle: Handle,
        bus: EventBus,
        initial_config: AppConfig,
        deps: ControllerDeps,
        internal_tx: flume::Sender<InternalMessage>,
    ) -> Self {
        let stream_resolver: Arc<dyn StreamUrlResolver> = Arc::new(YtmStreamUrlResolver::new(
            Arc::clone(&deps.provider),
            AudioQuality::High,
        ));
        let (persist_tx, persist_rx) = flume::unbounded::<PersistOp>();
        let persist_db = deps.db.clone();
        let persist_store = deps.config_store.clone();
        handle.spawn_blocking(move || {
            while let Ok(op) = persist_rx.recv() {
                match op {
                    PersistOp::SaveQueue { queue, position_ms } => {
                        if let Err(err) = persist_db.save_queue(&queue, position_ms) {
                            warn!(%err, "failed to persist playback queue");
                        }
                    }
                    PersistOp::SaveConfig(cfg) => {
                        if let Err(err) = persist_store.save(&cfg) {
                            warn!(%err, "failed to save config.toml");
                        }
                    }
                    PersistOp::RecordHistory { track, played_ms } => {
                        if let Err(err) = persist_db.record_history(&track, played_ms) {
                            warn!(%err, "failed to record playback history");
                        }
                    }
                    PersistOp::UpsertTrack(track) => {
                        if let Err(err) = persist_db.upsert_track(&track) {
                            debug!(%err, "failed to cache track metadata");
                        }
                    }
                }
            }
        });

        let snapshot = PlayerSnapshot {
            volume: initial_config.audio.volume,
            muted: initial_config.audio.muted,
            playback_speed: initial_config.audio.playback_speed,
            status: PlaybackStatus::Stopped,
            ..PlayerSnapshot::default()
        };

        Self {
            handle,
            bus,
            deps,
            stream_resolver,
            internal_tx,
            persist_tx,
            config: initial_config,
            queue: PlaybackQueue::new(),
            snapshot,
            active_loaded_track: None,
            pending_load_track: None,
            load_generation: 0,
        }
    }

    async fn initialize(&mut self) {
        let db = self.deps.db.clone();
        let saved = tokio::task::spawn_blocking(move || db.load_queue()).await;
        match saved {
            Ok(Ok(Some(state))) if !state.queue.is_empty() => {
                info!(
                    tracks = state.queue.len(),
                    position_ms = state.position_ms,
                    "restored saved playback queue"
                );
                self.queue = state.queue;
                self.snapshot.position_ms = state.position_ms;
                self.snapshot.status = PlaybackStatus::Paused;
                self.sync_snapshot_from_queue();
            }
            Ok(Ok(_)) => {
                self.spawn_initial_feed_fetch();
            }
            Ok(Err(err)) => {
                warn!(%err, "failed to load saved playback queue");
                self.spawn_initial_feed_fetch();
            }
            Err(err) => {
                warn!(%err, "queue restore task failed");
                self.spawn_initial_feed_fetch();
            }
        }

        // Brief delay so the UI entity can register its EventBus subscription before initial sync.
        tokio::time::sleep(Duration::from_millis(60)).await;
        self.publish_queue_and_state();
    }

    fn spawn_initial_feed_fetch(&self) {
        let provider = Arc::clone(&self.deps.provider);
        let tx = self.internal_tx.clone();
        self.handle.spawn(async move {
            match provider.home().await {
                Ok(sections) => {
                    let tracks: Vec<Track> = sections
                        .into_iter()
                        .flat_map(|section| section.items.into_iter())
                        .filter_map(|item| match item {
                            BrowseItem::Track(track) => Some(track),
                            _ => None,
                        })
                        .take(INITIAL_FEED_TRACK_LIMIT)
                        .collect();
                    if !tracks.is_empty() {
                        let _ = tx.send(InternalMessage::InitialFeedLoaded(tracks));
                    }
                }
                Err(err) => {
                    debug!(%err, "initial YouTube Music home feed fetch skipped");
                }
            }
        });
    }

    fn sync_snapshot_from_queue(&mut self) {
        self.snapshot.current_track = self.queue.current_track().cloned();
        let track_duration = self
            .snapshot
            .current_track
            .as_ref()
            .and_then(|t| t.duration_ms)
            .unwrap_or(0);
        if self.snapshot.duration_ms == 0 || self.active_loaded_track.is_none() {
            self.snapshot.duration_ms = track_duration;
        }
        self.snapshot.repeat_mode = self.queue.repeat_mode();
        self.snapshot.shuffled = self.queue.is_shuffled();
        self.snapshot.queue_len = self.queue.len();
        self.snapshot.queue_index = self.queue.current_index();
    }

    fn publish_queue_and_state(&self) {
        self.bus.publish_event(AppEvent::QueueChanged {
            entries: self.queue.entries().to_vec(),
            current_index: self.queue.current_index(),
        });
        self.bus
            .publish_event(AppEvent::PlayerStateChanged(self.snapshot.clone()));
    }

    fn sync_live_position(&mut self) {
        if self.active_loaded_track.is_some()
            && matches!(
                self.snapshot.status,
                PlaybackStatus::Playing | PlaybackStatus::Paused | PlaybackStatus::Buffering
            )
        {
            self.snapshot.position_ms = self.deps.audio.position_ms();
            let live_duration = self.deps.audio.duration_ms();
            if live_duration > 0 {
                self.snapshot.duration_ms = live_duration;
            }
        }
    }

    fn publish_state(&self) {
        self.bus
            .publish_event(AppEvent::PlayerStateChanged(self.snapshot.clone()));
    }

    fn persist_queue_async(&self) {
        let _ = self.persist_tx.send(PersistOp::SaveQueue {
            queue: Box::new(self.queue.clone()),
            position_ms: self.snapshot.position_ms,
        });
    }

    fn persist_config_async(&self) {
        let _ = self
            .persist_tx
            .send(PersistOp::SaveConfig(Box::new(self.config.clone())));
    }

    fn record_history_async(&self, track: Track, played_ms: u64) {
        let _ = self.persist_tx.send(PersistOp::RecordHistory {
            track: Box::new(track),
            played_ms,
        });
    }

    fn cache_track_metadata_and_cover(&self, track: &Track) {
        let _ = self
            .persist_tx
            .send(PersistOp::UpsertTrack(Box::new(track.clone())));

        let Some(url) = track.best_thumbnail(256).map(|thumb| thumb.url.clone()) else {
            return;
        };
        if url.trim().is_empty() {
            return;
        }

        let track_id = track.id.clone();
        let bus = self.bus.clone();
        let client = self.deps.http_client.clone();
        let cover_cache = self.deps.cover_cache.clone();

        self.handle.spawn(async move {
            let cached_url = url.clone();
            let cache_read = cover_cache.clone();
            let existing = tokio::task::spawn_blocking(move || match cache_read.get(&cached_url) {
                Ok(Some(bytes)) => CoverCache::extract_accent_rgb(&bytes).ok(),
                _ => None,
            })
            .await
            .ok()
            .flatten();

            if let Some(rgb) = existing {
                bus.publish_event(AppEvent::TrackAccentChanged { track_id, rgb });
                return;
            }

            match client.get(&url).send().await {
                Ok(resp) if resp.status().is_success() => match resp.bytes().await {
                    Ok(bytes) => {
                        let stored = tokio::task::spawn_blocking(move || {
                            cover_cache.put(&url, &bytes).ok().map(|c| c.accent_rgb)
                        })
                        .await
                        .ok()
                        .flatten();
                        if let Some(rgb) = stored {
                            bus.publish_event(AppEvent::TrackAccentChanged { track_id, rgb });
                        }
                    }
                    Err(err) => debug!(%err, "failed to read cover image response"),
                },
                Ok(resp) => debug!(status = %resp.status(), "cover image request failed"),
                Err(err) => debug!(%err, "cover image download failed"),
            }
        });
    }

    fn start_loading_current_track(&mut self) {
        let Some(track) = self.queue.current_track().cloned() else {
            let _ = self.deps.audio.stop();
            self.active_loaded_track = None;
            self.pending_load_track = None;
            self.snapshot.status = PlaybackStatus::Stopped;
            self.snapshot.position_ms = 0;
            self.snapshot.duration_ms = 0;
            self.snapshot.buffered.clear();
            self.snapshot.sponsor_segments.clear();
            self.snapshot.error_message = None;
            self.sync_snapshot_from_queue();
            self.bus.publish_event(AppEvent::TrackChanged(None));
            self.publish_queue_and_state();
            return;
        };

        self.load_generation = self.load_generation.wrapping_add(1);
        let generation = self.load_generation;

        // Stop any active track before resolving the next stream URL.
        let _ = self.deps.audio.stop();
        self.active_loaded_track = None;
        self.pending_load_track = Some(track.id.clone());

        self.snapshot.status = PlaybackStatus::Buffering;
        self.snapshot.position_ms = 0;
        self.snapshot.duration_ms = track.duration_ms.unwrap_or(0);
        self.snapshot.buffered.clear();
        self.snapshot.sponsor_segments.clear();
        self.snapshot.error_message = None;
        self.sync_snapshot_from_queue();

        self.cache_track_metadata_and_cover(&track);
        self.bus
            .publish_event(AppEvent::TrackChanged(Some(track.clone())));
        self.publish_queue_and_state();

        let provider = Arc::clone(&self.deps.provider);
        let tx = self.internal_tx.clone();
        let track_id = track.id;
        let duration_ms = track.duration_ms;

        self.handle.spawn(async move {
            let result = provider
                .resolve_audio_stream(&track_id, AudioQuality::High)
                .await
                .map_err(|err| err.to_string());
            let _ = tx.send(InternalMessage::StreamResolved {
                generation,
                track_id,
                duration_ms,
                result,
            });
        });
    }

    fn handle_command(&mut self, command: AppCommand) {
        debug!(?command, "controller handling command");
        match command {
            AppCommand::Play => {
                let current_id = self.queue.current_track().map(|t| t.id.clone());
                if current_id.is_some()
                    && self.active_loaded_track == current_id
                    && matches!(self.snapshot.status, PlaybackStatus::Paused)
                {
                    if let Err(err) = self.deps.audio.play() {
                        self.report_error(err.to_string());
                    }
                } else if current_id.is_some() && self.pending_load_track != current_id {
                    self.start_loading_current_track();
                }
            }
            AppCommand::Pause => {
                if self.snapshot.is_playing()
                    && let Err(err) = self.deps.audio.pause()
                {
                    self.report_error(err.to_string());
                }
            }
            AppCommand::TogglePlayPause => {
                if self.snapshot.is_playing() {
                    if let Err(err) = self.deps.audio.pause() {
                        self.report_error(err.to_string());
                    }
                } else {
                    let current_id = self.queue.current_track().map(|t| t.id.clone());
                    if current_id.is_some()
                        && self.active_loaded_track == current_id
                        && matches!(self.snapshot.status, PlaybackStatus::Paused)
                    {
                        if let Err(err) = self.deps.audio.play() {
                            self.report_error(err.to_string());
                        }
                    } else if current_id.is_some() && self.pending_load_track != current_id {
                        self.start_loading_current_track();
                    }
                }
            }
            AppCommand::Stop => {
                self.load_generation = self.load_generation.wrapping_add(1);
                self.active_loaded_track = None;
                self.pending_load_track = None;
                let _ = self.deps.audio.stop();
                self.snapshot.status = PlaybackStatus::Stopped;
                self.snapshot.position_ms = 0;
                self.snapshot.buffered.clear();
                self.snapshot.error_message = None;
                self.publish_state();
            }
            AppCommand::NextTrack => {
                if self.queue.advance_next(true).is_some() {
                    self.persist_queue_async();
                    self.start_loading_current_track();
                }
            }
            AppCommand::PreviousTrack => {
                self.sync_live_position();
                if self.snapshot.position_ms > 3_000 && self.active_loaded_track.is_some() {
                    if let Err(err) = self.deps.audio.seek(0) {
                        self.report_error(err.to_string());
                    } else {
                        self.snapshot.position_ms = 0;
                        self.publish_state();
                    }
                } else if self.queue.step_previous().is_some() {
                    self.persist_queue_async();
                    self.start_loading_current_track();
                }
            }
            AppCommand::SeekTo { position_ms } => {
                let target = if self.snapshot.duration_ms > 0 {
                    position_ms.min(self.snapshot.duration_ms)
                } else {
                    position_ms
                };
                if self.active_loaded_track.is_some()
                    && let Err(err) = self.deps.audio.seek(target)
                {
                    self.report_error(err.to_string());
                    return;
                }
                self.snapshot.position_ms = target;
                self.publish_state();
            }
            AppCommand::SetVolume(vol) => {
                if let Ok(valid) = PlayerSnapshot::validate_volume(vol) {
                    self.snapshot.volume = valid;
                    self.config.audio.volume = valid;
                    let _ = self.deps.audio.set_volume(valid);
                    if valid > 0.0 && self.snapshot.muted {
                        self.snapshot.muted = false;
                        self.config.audio.muted = false;
                        let _ = self.deps.audio.set_muted(false);
                    }
                    self.sync_live_position();
                    self.persist_config_async();
                    self.publish_state();
                }
            }
            AppCommand::ToggleMute => {
                self.sync_live_position();
                self.snapshot.muted = !self.snapshot.muted;
                self.config.audio.muted = self.snapshot.muted;
                let _ = self.deps.audio.set_muted(self.snapshot.muted);
                self.persist_config_async();
                self.publish_state();
            }
            AppCommand::SetPlaybackSpeed(speed) => {
                if let Ok(valid) = PlayerSnapshot::validate_speed(speed) {
                    self.sync_live_position();
                    self.snapshot.playback_speed = valid;
                    self.config.audio.playback_speed = valid;
                    let _ = self.deps.audio.set_playback_speed(valid);
                    self.persist_config_async();
                    self.publish_state();
                }
            }
            AppCommand::SetRepeatMode(mode) => {
                self.queue.set_repeat_mode(mode);
                self.sync_snapshot_from_queue();
                self.persist_queue_async();
                self.publish_queue_and_state();
            }
            AppCommand::CycleRepeatMode => {
                self.queue.cycle_repeat_mode();
                self.sync_snapshot_from_queue();
                self.persist_queue_async();
                self.publish_queue_and_state();
            }
            AppCommand::ToggleShuffle => {
                self.queue.toggle_shuffle();
                self.sync_snapshot_from_queue();
                self.persist_queue_async();
                self.publish_queue_and_state();
            }
            AppCommand::PlayTracks {
                tracks,
                start_index,
            } => {
                if self.queue.replace_with(tracks, start_index).is_ok() {
                    self.persist_queue_async();
                    self.start_loading_current_track();
                }
            }
            AppCommand::EnqueueNext(track) => {
                self.queue.insert_next(track);
                self.sync_snapshot_from_queue();
                self.persist_queue_async();
                self.publish_queue_and_state();
            }
            AppCommand::EnqueueBack(track) => {
                self.queue.push_back(track);
                self.sync_snapshot_from_queue();
                self.persist_queue_async();
                self.publish_queue_and_state();
            }
            AppCommand::JumpToQueueIndex(idx) => {
                if self.queue.jump_to(idx).is_ok() {
                    self.persist_queue_async();
                    self.start_loading_current_track();
                }
            }
            AppCommand::RemoveQueueIndex(idx) => {
                let removing_current = self.queue.current_index() == Some(idx);
                let was_playing = self.snapshot.is_playing();
                if self.queue.remove_at(idx).is_ok() {
                    self.persist_queue_async();
                    if self.queue.is_empty() || (removing_current && was_playing) {
                        self.start_loading_current_track();
                    } else {
                        self.sync_snapshot_from_queue();
                        self.publish_queue_and_state();
                    }
                }
            }
            AppCommand::MoveQueueEntry { from, to } => {
                if self.queue.move_entry(from, to).is_ok() {
                    self.sync_snapshot_from_queue();
                    self.persist_queue_async();
                    self.publish_queue_and_state();
                }
            }
            AppCommand::ClearQueue => {
                self.queue.clear();
                self.persist_queue_async();
                self.start_loading_current_track();
            }
            AppCommand::SetLikeStatus { track_id, status } => {
                if let Some(track) = &mut self.snapshot.current_track
                    && track.id == track_id
                {
                    track.like_status = status;
                    self.sync_live_position();
                    self.publish_state();
                }
            }
            AppCommand::StartRadio(track_id) => {
                let provider = Arc::clone(&self.deps.provider);
                let tx = self.internal_tx.clone();
                self.handle.spawn(async move {
                    match provider.radio(&track_id).await {
                        Ok(tracks) => {
                            let _ = tx.send(InternalMessage::RadioLoaded { tracks });
                        }
                        Err(err) => {
                            let _ = tx.send(InternalMessage::RadioFailed(err.to_string()));
                        }
                    }
                });
            }
            AppCommand::SetPluginEnabled { plugin_id, enabled } => {
                self.config.set_plugin_enabled(plugin_id.clone(), enabled);
                self.persist_config_async();
                self.bus
                    .publish_event(AppEvent::PluginToggled { plugin_id, enabled });
            }
            AppCommand::UpdateConfig(new_config) => {
                if new_config.validate().is_err() {
                    return;
                }
                let device_changed =
                    new_config.audio.preferred_device != self.config.audio.preferred_device;
                self.config = *new_config;
                self.snapshot.volume = self.config.audio.volume;
                self.snapshot.muted = self.config.audio.muted;
                self.snapshot.playback_speed = self.config.audio.playback_speed;
                let _ = self.deps.audio.set_volume(self.config.audio.volume);
                let _ = self.deps.audio.set_muted(self.config.audio.muted);
                let _ = self
                    .deps
                    .audio
                    .set_playback_speed(self.config.audio.playback_speed);
                if device_changed {
                    match self
                        .deps
                        .audio
                        .switch_output_device(self.config.audio.preferred_device.clone())
                    {
                        Ok(()) => {
                            self.bus.publish_event(AppEvent::Toast {
                                level: ToastLevel::Success,
                                message: "Switched audio output device.".to_owned(),
                            });
                        }
                        Err(err) => {
                            warn!(%err, "failed to switch audio output device");
                            self.bus.publish_event(AppEvent::Toast {
                                level: ToastLevel::Error,
                                message: format!("Audio device switch failed: {err}"),
                            });
                        }
                    }
                }
                self.sync_live_position();
                self.persist_config_async();
                self.bus
                    .publish_event(AppEvent::ConfigChanged(Box::new(self.config.clone())));
                self.publish_state();
            }
        }
    }

    fn handle_internal(&mut self, msg: InternalMessage) {
        match msg {
            InternalMessage::StreamResolved {
                generation,
                track_id,
                duration_ms,
                result,
            } => {
                if generation != self.load_generation {
                    debug!(%track_id, "ignoring stale stream resolution");
                    return;
                }
                match result {
                    Ok(resolved) => {
                        let hint = DecodeHint::from_mime_type(resolved.mime_type.clone());
                        let source = AudioSource::HttpStream {
                            track_id: track_id.clone(),
                            resolved: resolved.into_audio_resolved(),
                            hint,
                            resolver: Some(Arc::clone(&self.stream_resolver)),
                        };
                        match self
                            .deps
                            .audio
                            .load_and_play(source, Some(track_id.clone()), duration_ms)
                        {
                            Ok(()) => {
                                self.active_loaded_track = Some(track_id);
                            }
                            Err(err) => {
                                self.pending_load_track = None;
                                self.report_error(err.to_string());
                            }
                        }
                    }
                    Err(err_msg) => {
                        self.pending_load_track = None;
                        self.report_error(format!("Stream resolution failed: {err_msg}"));
                    }
                }
            }
            InternalMessage::InitialFeedLoaded(tracks) => {
                if self.queue.is_empty() && self.queue.replace_with(tracks, 0).is_ok() {
                    self.snapshot.status = PlaybackStatus::Paused;
                    self.snapshot.position_ms = 0;
                    self.sync_snapshot_from_queue();
                    self.publish_queue_and_state();
                }
            }
            InternalMessage::RadioLoaded { tracks } => {
                if tracks.is_empty() {
                    self.bus.publish_event(AppEvent::Toast {
                        level: ToastLevel::Info,
                        message: "No radio tracks found for this song".to_owned(),
                    });
                    return;
                }
                if self.queue.replace_with(tracks, 0).is_ok() {
                    self.persist_queue_async();
                    self.start_loading_current_track();
                }
            }
            InternalMessage::RadioFailed(err_msg) => {
                self.bus.publish_event(AppEvent::Toast {
                    level: ToastLevel::Error,
                    message: format!("Failed to start radio: {err_msg}"),
                });
            }
        }
    }

    fn handle_audio_event(&mut self, event: AudioEngineEvent) {
        match event {
            AudioEngineEvent::StateChanged {
                status,
                position_ms,
                duration_ms,
            } => {
                if self.pending_load_track.is_some() && status == PlaybackStatus::Stopped {
                    return;
                }
                if matches!(status, PlaybackStatus::Playing | PlaybackStatus::Error) {
                    self.pending_load_track = None;
                }
                self.snapshot.status = status;
                self.snapshot.position_ms = position_ms;
                if duration_ms > 0 {
                    self.snapshot.duration_ms = duration_ms;
                }
                if matches!(status, PlaybackStatus::Playing | PlaybackStatus::Buffering) {
                    self.snapshot.error_message = None;
                }
                self.publish_state();
            }
            AudioEngineEvent::BufferedUpdated { track_id, ranges } => {
                let matches_current = self
                    .snapshot
                    .current_track
                    .as_ref()
                    .is_some_and(|t| track_id.as_ref() == Some(&t.id));
                if matches_current {
                    self.sync_live_position();
                    self.snapshot.buffered = ranges;
                    self.publish_state();
                }
            }
            AudioEngineEvent::TrackEnded => {
                if let Some(finished) = self.snapshot.current_track.clone() {
                    let played_ms = self.snapshot.duration_ms.max(self.snapshot.position_ms);
                    self.record_history_async(finished, played_ms);
                }
                if self.queue.advance_next(false).is_some() {
                    self.persist_queue_async();
                    self.start_loading_current_track();
                } else {
                    self.active_loaded_track = None;
                    self.snapshot.status = PlaybackStatus::Paused;
                    self.snapshot.position_ms = self.snapshot.duration_ms;
                    self.publish_state();
                }
            }
            AudioEngineEvent::Error(msg) => {
                self.pending_load_track = None;
                self.active_loaded_track = None;
                self.report_error(msg);
            }
            AudioEngineEvent::CrossfadePrepareNext { remaining_ms } => {
                debug!(remaining_ms, "crossfade prepare-next signal received");
            }
            AudioEngineEvent::CrossfadeCompleted {
                track_id,
                duration_ms,
            } => {
                debug!(?track_id, duration_ms, "crossfade completed");
            }
            AudioEngineEvent::SilenceChanged(is_silent) => {
                debug!(is_silent, "silence detector state changed");
            }
            AudioEngineEvent::OutputDeviceChanged { device_id, format } => {
                info!(?device_id, ?format, "audio output device changed");
            }
        }
    }

    fn report_error(&mut self, message: String) {
        warn!(error = %message, "playback error");
        self.snapshot.status = PlaybackStatus::Error;
        self.snapshot.error_message = Some(message.clone());
        self.publish_state();
        self.bus.publish_event(AppEvent::Toast {
            level: ToastLevel::Error,
            message,
        });
    }
}

/// Spawns the real background `AppController` loop on the Tokio runtime.
pub fn spawn_app_controller(
    handle: &Handle,
    bus: EventBus,
    cmd_rx: flume::Receiver<AppCommand>,
    initial_config: AppConfig,
    deps: ControllerDeps,
) {
    let audio_rx = deps.audio.subscribe_events();
    let (internal_tx, internal_rx) = flume::unbounded();
    let mut controller = AppController::new(handle.clone(), bus, initial_config, deps, internal_tx);

    handle.spawn(async move {
        info!("app controller started");
        controller.initialize().await;

        loop {
            tokio::select! {
                res = cmd_rx.recv_async() => {
                    let Ok(command) = res else {
                        break;
                    };
                    controller.handle_command(command);
                }
                res = internal_rx.recv_async() => {
                    let Ok(msg) = res else {
                        break;
                    };
                    controller.handle_internal(msg);
                }
                res = audio_rx.recv_async() => {
                    let Ok(event) = res else {
                        break;
                    };
                    controller.handle_audio_event(event);
                }
            }
        }

        controller.deps.audio.shutdown();
        info!("app controller stopped");
    });
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use pear_core::{
        Album, AlbumId, Artist, ArtistId, BrowseSection, Playlist, PlaylistId, SearchFilter,
        SearchResults,
    };
    use pear_ytm::{LyricsResult, MoodCategory, YtmError, YtmFuture};

    use super::*;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_test_dir(prefix: &str) -> PathBuf {
        let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("pear-app-{prefix}-{}-{seq}", std::process::id()))
    }

    struct StubYtmProvider {
        radio_tracks: Vec<Track>,
    }

    impl YtmProvider for StubYtmProvider {
        fn home(&self) -> YtmFuture<'_, Vec<BrowseSection>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn explore(&self) -> YtmFuture<'_, Vec<BrowseSection>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn charts<'a>(
            &'a self,
            _country_code: Option<&'a str>,
        ) -> YtmFuture<'a, Vec<BrowseSection>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn moods(&self) -> YtmFuture<'_, Vec<MoodCategory>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn mood_playlists<'a>(&'a self, _mood_id: &'a str) -> YtmFuture<'a, Vec<BrowseSection>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn search<'a>(
            &'a self,
            query: &'a str,
            filter: SearchFilter,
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
            let tracks = self.radio_tracks.clone();
            Box::pin(async move { Ok(tracks) })
        }
        fn related<'a>(&'a self, _track_id: &'a TrackId) -> YtmFuture<'a, Vec<BrowseSection>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn lyrics<'a>(&'a self, _track_id: &'a TrackId) -> YtmFuture<'a, Option<LyricsResult>> {
            Box::pin(async { Ok(None) })
        }
        fn resolve_audio_stream<'a>(
            &'a self,
            _track_id: &'a TrackId,
            _quality: AudioQuality,
        ) -> YtmFuture<'a, ResolvedAudioStream> {
            Box::pin(async { Err(YtmError::NoAudioStream) })
        }
    }

    fn make_test_deps(
        bus: &EventBus,
        handle: &Handle,
        root: &Path,
        radio_tracks: Vec<Track>,
    ) -> anyhow::Result<(ControllerDeps, StorageDb, ConfigStore)> {
        let db = StorageDb::open_in_memory()?;
        let config_store = ConfigStore::new(root.join("config.toml"));
        let cover_cache = CoverCache::new(root.join("covers"), 4 * 1024 * 1024, 256)?;
        let http_client = Client::builder().user_agent("pear-rs-test/0.1").build()?;
        let audio = AudioEngine::start_with_sink(
            bus.clone(),
            http_client.clone(),
            handle.clone(),
            AudioEngineConfig::default(),
            NullAudioSink::new(48_000, 2),
        )?;
        let deps = ControllerDeps {
            provider: Arc::new(StubYtmProvider { radio_tracks }),
            db: db.clone(),
            config_store: config_store.clone(),
            cover_cache,
            http_client,
            audio,
        };
        Ok((deps, db, config_store))
    }

    #[tokio::test]
    async fn controller_updates_volume_speed_and_persists_config() -> anyhow::Result<()> {
        let root = temp_test_dir("config");
        let (bus, cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let handle = Handle::current();
        let (deps, _db, config_store) = make_test_deps(&bus, &handle, &root, Vec::new())?;

        spawn_app_controller(&handle, bus.clone(), cmd_rx, AppConfig::default(), deps);

        bus.send_command(AppCommand::SetVolume(0.55))?;
        bus.send_command(AppCommand::SetPlaybackSpeed(1.25))?;
        bus.send_command(AppCommand::SetPluginEnabled {
            plugin_id: "equalizer".to_owned(),
            enabled: true,
        })?;

        let mut saw_plugin_toggle = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(event)) =
                tokio::time::timeout(Duration::from_millis(200), events.recv_async()).await
                && matches!(
                    event,
                    AppEvent::PluginToggled { ref plugin_id, enabled: true }
                        if plugin_id == "equalizer"
                )
            {
                saw_plugin_toggle = true;
                break;
            }
        }
        assert!(saw_plugin_toggle);

        // Allow spawn_blocking config writes to flush.
        tokio::time::sleep(Duration::from_millis(80)).await;
        let persisted = config_store.load_or_default()?;
        assert!((persisted.audio.volume - 0.55).abs() < f32::EPSILON);
        assert!((persisted.audio.playback_speed - 1.25).abs() < f32::EPSILON);
        assert!(persisted.is_plugin_enabled("equalizer", false));

        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn controller_handles_queue_persistence_and_radio() -> anyhow::Result<()> {
        let root = temp_test_dir("queue");
        let (bus, cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let handle = Handle::current();

        let mut radio_track = Track::new(TrackId::new("radio_01"), "Radio Song");
        radio_track.duration_ms = Some(180_000);
        let (deps, db, _config_store) =
            make_test_deps(&bus, &handle, &root, vec![radio_track.clone()])?;

        spawn_app_controller(&handle, bus.clone(), cmd_rx, AppConfig::default(), deps);

        bus.send_command(AppCommand::StartRadio(TrackId::new("seed_01")))?;

        let mut saw_radio_queue = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(AppEvent::QueueChanged { entries, .. })) =
                tokio::time::timeout(Duration::from_millis(200), events.recv_async()).await
                && entries.len() == 1
                && entries[0].track.id == radio_track.id
            {
                saw_radio_queue = true;
                break;
            }
        }
        assert!(saw_radio_queue);

        tokio::time::sleep(Duration::from_millis(80)).await;
        let saved = db.load_queue()?;
        assert!(saved.is_some_and(|s| s.queue.len() == 1));

        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }
}
