use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::Context as _;
use pear_audio::{
    AudioEngine, AudioEngineConfig, AudioEngineEvent, AudioError, AudioSource, DecodeHint,
    NullAudioSink, PreparedTrack, StreamUrlResolver,
};
use pear_core::{
    AlbumId, AppCommand, AppConfig, AppEvent, ArtistId, AuthState, BotguardStatus, BrowseItem,
    EventBus, LikeStatus, PlaybackQueue, PlaybackStatus, PlayerSnapshot, PlaylistId, RepeatMode,
    ToastLevel, Track, TrackId,
};
use pear_plugins::{
    PluginContext, PluginManager, SharedLyricsStore, builtin_secret_setting_keys,
    new_shared_lyrics_store, plugin_secret_key, register_builtin_plugins,
    silence_skip_speed_multiplier,
};
use pear_storage::{AppPaths, ConfigStore, CoverCache, SecretVault, StorageDb};
use pear_ytm::{
    AuthStatus, BrowserAuthError, BrowserAuthOutcome, ChromiumBrowser, FirefoxCookiesError,
    FirefoxImportOutcome, InnerTubeActionsClient, LibrarySnapshot, PlaylistPrivacy,
    ResolvedAudioStream, RustyPipeYtmProvider, YtmActions, YtmAuthManager, YtmError, YtmProvider,
    YtmStreamUrlResolver, discover_chromium_browsers, import_firefox_cookies,
    resolve_botguard_bin_path, sign_in_with_browser,
};
use reqwest::Client;
use tokio::runtime::Handle;
use tracing::{debug, info, warn};

const COVER_CACHE_MAX_BYTES: u64 = 128 * 1024 * 1024;
const COVER_CACHE_MAX_DIMENSION: u32 = 512;
const INITIAL_FEED_TRACK_LIMIT: usize = 25;
const METADATA_CACHE_MAX_AGE_SECS: i64 = 7 * 24 * 60 * 60;

/// Boxed future returned by [`ExternalAuthDriver::start_browser_sign_in`].
pub type BrowserSignInFuture =
    Pin<Box<dyn Future<Output = Result<BrowserAuthOutcome, BrowserAuthError>> + Send>>;

/// Abstraction over Chromium CDP sign-in and Firefox-family cookie import so
/// controller logic can be tested deterministically without launching real browsers.
pub trait ExternalAuthDriver: Send + Sync {
    fn discover_chromium_browser(&self) -> Option<ChromiumBrowser>;

    fn start_browser_sign_in(
        &self,
        browser: ChromiumBrowser,
        cancel_rx: tokio::sync::watch::Receiver<bool>,
    ) -> BrowserSignInFuture;

    fn import_firefox_cookies(
        &self,
        profile_path: Option<PathBuf>,
    ) -> Result<FirefoxImportOutcome, FirefoxCookiesError>;
}

/// Default production driver delegating to `pear_ytm::browser_auth` and `pear_ytm::firefox_cookies`.
pub struct SystemExternalAuthDriver;

impl ExternalAuthDriver for SystemExternalAuthDriver {
    fn discover_chromium_browser(&self) -> Option<ChromiumBrowser> {
        discover_chromium_browsers().into_iter().next()
    }

    fn start_browser_sign_in(
        &self,
        browser: ChromiumBrowser,
        cancel_rx: tokio::sync::watch::Receiver<bool>,
    ) -> BrowserSignInFuture {
        Box::pin(async move { sign_in_with_browser(&browser, cancel_rx).await })
    }

    fn import_firefox_cookies(
        &self,
        profile_path: Option<PathBuf>,
    ) -> Result<FirefoxImportOutcome, FirefoxCookiesError> {
        import_firefox_cookies(profile_path.as_deref())
    }
}

/// Runtime dependencies injected into [`spawn_app_controller`].
pub struct ControllerDeps {
    pub provider: Arc<dyn YtmProvider>,
    pub rustypipe_provider: Option<Arc<RustyPipeYtmProvider>>,
    pub auth: YtmAuthManager,
    pub ytm_actions: Arc<dyn YtmActions>,
    pub external_auth: Arc<dyn ExternalAuthDriver>,
    pub db: StorageDb,
    pub config_store: ConfigStore,
    pub cover_cache: CoverCache,
    pub secrets: SecretVault,
    pub http_client: Client,
    pub audio: AudioEngine,
    pub lyrics_store: SharedLyricsStore,
}

/// Bootstrapped application configuration and background service handles.
pub struct AppBootstrap {
    pub config: AppConfig,
    pub deps: ControllerDeps,
    pub botguard_status: Arc<RwLock<BotguardStatus>>,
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

    let secrets = SecretVault::system();

    let db = StorageDb::open(paths.db_path()).context("failed to open SQLite database")?;
    let cover_cache = CoverCache::new(
        paths.cover_cache_dir(),
        COVER_CACHE_MAX_BYTES,
        COVER_CACHE_MAX_DIMENSION,
    )
    .context("failed to initialize cover art cache")?;

    let http_client = Client::builder()
        .user_agent("pear-rs/0.1")
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(20))
        .build()
        .context("failed to build HTTP client")?;

    let rp_cache_dir = paths.cache_dir.join("rustypipe");
    let _ = std::fs::create_dir_all(&rp_cache_dir);
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let botguard_bin = resolve_botguard_bin_path(
        config.botguard_bin.as_deref(),
        exe_dir.as_deref(),
        Some(&paths.botguard_bin_path()),
    );
    let auth = YtmAuthManager::new(secrets.clone(), http_client.clone());
    let provider_impl = Arc::new(
        match RustyPipeYtmProvider::with_storage_and_botguard(
            &rp_cache_dir,
            botguard_bin.as_deref(),
        ) {
            Ok(client) => client,
            Err(err) => {
                warn!(
                    %err,
                    "failed to initialize RustyPipe storage cache, falling back to in-memory client"
                );
                match RustyPipeYtmProvider::with_botguard(botguard_bin.as_deref()) {
                    Ok(client) => client,
                    Err(fallback_err) => {
                        warn!(
                            %fallback_err,
                            "failed to initialize RustyPipe client with botguard, using default client"
                        );
                        RustyPipeYtmProvider::new()
                    }
                }
            }
        }
        .with_auth(auth.clone()),
    );
    let provider: Arc<dyn YtmProvider> = Arc::clone(&provider_impl) as Arc<dyn YtmProvider>;

    let botguard_status = Arc::new(RwLock::new(BotguardStatus::Checking));
    let probe_provider = Arc::clone(&provider_impl);
    let probe_status = Arc::clone(&botguard_status);
    let probe_bus = bus.clone();
    handle.spawn(async move {
        let status = match probe_provider.probe_botguard().await {
            Some(ver) => {
                info!(version = %ver, "rustypipe-botguard sidecar detected");
                BotguardStatus::Active(ver)
            }
            None => {
                warn!("rustypipe-botguard sidecar not found; playback will use unauthenticated fallback");
                BotguardStatus::NotFound
            }
        };
        {
            let mut guard = probe_status.write().unwrap_or_else(|e| e.into_inner());
            *guard = status.clone();
        }
        probe_bus.publish_event(AppEvent::BotguardStatusChanged(status));
    });
    let ytm_actions: Arc<dyn YtmActions> = Arc::new(InnerTubeActionsClient::new(
        auth.clone(),
        http_client.clone(),
    ));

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
            rustypipe_provider: Some(provider_impl),
            auth,
            ytm_actions,
            external_auth: Arc::new(SystemExternalAuthDriver),
            db,
            config_store,
            cover_cache,
            secrets,
            http_client,
            audio,
            lyrics_store: new_shared_lyrics_store(),
        },
        botguard_status,
    })
}

/// Migrates plaintext secret plugin settings from `config.toml` into the system keyring.
///
/// Keys are removed from `config.plugins.settings` and written back to disk only when
/// `secrets.set(...)` succeeds. On keyring failure, the value stays in `config.toml`.
fn migrate_plaintext_plugin_secrets(
    config: &mut AppConfig,
    secrets: &SecretVault,
    config_store: &ConfigStore,
) {
    let mut migrated_any = false;
    for (plugin_id, key) in builtin_secret_setting_keys() {
        let plaintext = config
            .plugins
            .settings
            .get(plugin_id)
            .and_then(serde_json::Value::as_object)
            .and_then(|obj| obj.get(key))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|val| !val.is_empty())
            .map(str::to_owned);

        let Some(secret_value) = plaintext else {
            continue;
        };

        let secret_key = plugin_secret_key(plugin_id, key);
        match secrets.set(&secret_key, &secret_value) {
            Ok(()) => {
                if let Some(obj) = config
                    .plugins
                    .settings
                    .get_mut(plugin_id)
                    .and_then(serde_json::Value::as_object_mut)
                {
                    obj.remove(key);
                }
                migrated_any = true;
                info!(
                    plugin_id,
                    key,
                    "migrated plaintext plugin secret from config.toml to system keyring"
                );
            }
            Err(err) => {
                warn!(
                    plugin_id,
                    key,
                    %err,
                    "failed to migrate plugin secret to system keyring; keeping value in config.toml"
                );
            }
        }
    }

    if migrated_any && let Err(err) = config_store.save(config) {
        warn!(%err, "failed to save config.toml after migrating plugin secrets");
    }
}

enum InternalMessage {
    StreamResolved {
        generation: u64,
        track_id: TrackId,
        duration_ms: Option<u64>,
        result: Result<ResolvedAudioStream, String>,
    },
    CrossfadePrepared {
        generation: u64,
        track: Box<PreparedTrack>,
    },
    GaplessPrepared {
        generation: u64,
        track: Box<PreparedTrack>,
    },
    InitialFeedLoaded(Vec<Track>),
    RadioLoaded {
        generation: u64,
        tracks: Vec<Track>,
    },
    RadioFailed {
        generation: u64,
        message: String,
    },
    AutoplayRadioLoaded {
        generation: u64,
        seed_track_id: TrackId,
        result: Result<Vec<Track>, String>,
    },
    PluginSecretQueried {
        plugin_id: String,
        key: String,
        configured: bool,
        generation: u64,
    },
    PluginSecretUpdated {
        plugin_id: String,
        key: String,
        configured: bool,
        action: &'static str,
        generation: u64,
        result: Result<(), String>,
    },
    AuthStateResolved {
        state: Option<AuthState>,
        toast: Option<(ToastLevel, String)>,
    },
    BrowserSignInStarted {
        generation: u64,
        browser_name: String,
    },
    BrowserSignInCompleted {
        generation: u64,
        result: Result<BrowserAuthOutcome, BrowserAuthError>,
    },
    LibrarySynced {
        generation: u64,
        notify_toast: bool,
        snapshot: Box<LibrarySnapshot>,
    },
    LibraryMutationDone {
        changed: bool,
        refresh_remote: bool,
        toast: Option<(ToastLevel, String)>,
    },
    ArtistSubscriptionDone {
        channel_id: ArtistId,
        subscribed: bool,
        refresh_remote: bool,
        toast: Option<(ToastLevel, String)>,
    },
    LibraryItemSavedDone {
        item_id: String,
        saved: bool,
        refresh_remote: bool,
        toast: Option<(ToastLevel, String)>,
    },
}

enum AuthOp {
    Initialize,
    Refresh,
    SaveCookieHeader(String),
    ImportCookiesTxt(String),
    SaveBrowserCookies {
        cookie_header: String,
        browser_name: String,
    },
    ImportFirefoxCookies {
        profile_path: Option<PathBuf>,
    },
    SignOut,
}

struct ActiveBrowserAuth {
    generation: u64,
    cancel_tx: tokio::sync::watch::Sender<bool>,
    join_handle: tokio::task::JoinHandle<()>,
    fallback_state: AuthState,
}

enum SecretOp {
    Query {
        plugin_id: String,
        key: String,
        secret_key: String,
        generation: u64,
    },
    Save {
        plugin_id: String,
        key: String,
        secret_key: String,
        value: String,
        generation: u64,
    },
    Clear {
        plugin_id: String,
        key: String,
        secret_key: String,
        generation: u64,
    },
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
    SetTrackRating {
        track: Box<Track>,
        status: LikeStatus,
    },
    PruneMetadataCache {
        max_age_secs: i64,
    },
}

struct AppController {
    handle: Handle,
    bus: EventBus,
    deps: ControllerDeps,
    stream_resolver: Arc<YtmStreamUrlResolver>,
    internal_tx: flume::Sender<InternalMessage>,
    persist_tx: Option<flume::Sender<PersistOp>>,
    persist_handle: Option<tokio::task::JoinHandle<()>>,
    secret_tx: Option<flume::Sender<SecretOp>>,
    secret_handle: Option<tokio::task::JoinHandle<()>>,
    secret_op_gen: HashMap<(String, String), u64>,
    config: AppConfig,
    queue: PlaybackQueue,
    ratings_cache: HashMap<TrackId, LikeStatus>,
    snapshot: PlayerSnapshot,
    active_loaded_track: Option<TrackId>,
    pending_load_track: Option<TrackId>,
    silence_skip_active: bool,
    load_generation: u64,
    crossfade_generation: u64,
    radio_generation: u64,
    autoplay_generation: u64,
    library_sync_gen: u64,
    plugin_manager: PluginManager,
    plugin_ctx: PluginContext,
    auth_state: AuthState,
    auth_fallback_state: AuthState,
    auth_generation: u64,
    active_browser_auth: Option<ActiveBrowserAuth>,
    auth_tx: Option<flume::Sender<AuthOp>>,
    auth_handle: Option<tokio::task::JoinHandle<()>>,
}

impl AppController {
    fn new(
        handle: Handle,
        bus: EventBus,
        initial_config: AppConfig,
        deps: ControllerDeps,
        internal_tx: flume::Sender<InternalMessage>,
    ) -> Self {
        let stream_resolver = Arc::new(YtmStreamUrlResolver::new(
            Arc::clone(&deps.provider),
            initial_config.audio.audio_quality,
        ));
        let (persist_tx, persist_rx) = flume::unbounded::<PersistOp>();
        let persist_db = deps.db.clone();
        let persist_store = deps.config_store.clone();
        let persist_handle = handle.spawn_blocking(move || {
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
                    PersistOp::SetTrackRating { track, status } => {
                        if let Err(err) = persist_db.set_track_rating(&track, status) {
                            warn!(%err, track_id = %track.id, "failed to persist track rating");
                        }
                    }
                    PersistOp::PruneMetadataCache { max_age_secs } => {
                        match persist_db.prune_metadata_cache(max_age_secs) {
                            Ok(removed) if removed > 0 => {
                                debug!(removed, max_age_secs, "pruned stale metadata cache entries");
                            }
                            Ok(_) => {}
                            Err(err) => {
                                warn!(%err, "failed to prune metadata cache");
                            }
                        }
                    }
                }
            }
        });

        let plugin_ctx = PluginContext::new(bus.clone(), Some(deps.audio.dsp_sender()))
            .with_runtime(handle.clone())
            .with_http_client(deps.http_client.clone())
            .with_ytm_provider(Arc::clone(&deps.provider))
            .with_db(deps.db.clone())
            .with_secrets(deps.secrets.clone())
            .with_cover_cache(deps.cover_cache.clone());
        let (secret_tx, secret_rx) = flume::unbounded::<SecretOp>();
        let secret_vault = deps.secrets.clone();
        let secret_internal_tx = internal_tx.clone();
        let secret_handle = handle.spawn_blocking(move || {
            while let Ok(op) = secret_rx.recv() {
                match op {
                    SecretOp::Query {
                        plugin_id,
                        key,
                        secret_key,
                        generation,
                    } => {
                        let configured = secret_vault
                            .get(&secret_key)
                            .ok()
                            .flatten()
                            .is_some_and(|v| !v.is_empty());
                        let _ = secret_internal_tx.send(InternalMessage::PluginSecretQueried {
                            plugin_id,
                            key,
                            configured,
                            generation,
                        });
                    }
                    SecretOp::Save {
                        plugin_id,
                        key,
                        secret_key,
                        value,
                        generation,
                    } => {
                        let result = secret_vault
                            .set(&secret_key, &value)
                            .map_err(|err| err.to_string());
                        let _ = secret_internal_tx.send(InternalMessage::PluginSecretUpdated {
                            plugin_id,
                            key,
                            configured: true,
                            action: "save",
                            generation,
                            result,
                        });
                    }
                    SecretOp::Clear {
                        plugin_id,
                        key,
                        secret_key,
                        generation,
                    } => {
                        let result = secret_vault
                            .delete(&secret_key)
                            .map_err(|err| err.to_string());
                        let _ = secret_internal_tx.send(InternalMessage::PluginSecretUpdated {
                            plugin_id,
                            key,
                            configured: false,
                            action: "clear",
                            generation,
                            result,
                        });
                    }
                }
            }
        });

        let (auth_tx, auth_rx) = flume::unbounded::<AuthOp>();
        let auth_worker_mgr = deps.auth.clone();
        let auth_worker_rp = deps.rustypipe_provider.clone();
        let auth_worker_actions = Arc::clone(&deps.ytm_actions);
        let auth_worker_external = Arc::clone(&deps.external_auth);
        let auth_worker_internal_tx = internal_tx.clone();
        let auth_handle = handle.spawn(async move {
            while let Ok(op) = auth_rx.recv_async().await {
                run_auth_op(
                    op,
                    &auth_worker_mgr,
                    auth_worker_rp.as_ref(),
                    &auth_worker_actions,
                    &auth_worker_external,
                    &auth_worker_internal_tx,
                )
                .await;
            }
        });

        let mut plugin_manager = PluginManager::new();
        register_builtin_plugins(&mut plugin_manager, deps.lyrics_store.clone());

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
            persist_tx: Some(persist_tx),
            persist_handle: Some(persist_handle),
            secret_tx: Some(secret_tx),
            secret_handle: Some(secret_handle),
            secret_op_gen: HashMap::new(),
            config: initial_config,
            queue: PlaybackQueue::new(),
            ratings_cache: HashMap::new(),
            snapshot,
            active_loaded_track: None,
            pending_load_track: None,
            silence_skip_active: false,
            load_generation: 0,
            crossfade_generation: 0,
            radio_generation: 0,
            autoplay_generation: 0,
            library_sync_gen: 0,
            plugin_manager,
            plugin_ctx,
            auth_state: AuthState::SignedOut,
            auth_fallback_state: AuthState::SignedOut,
            auth_generation: 0,
            active_browser_auth: None,
            auth_tx: Some(auth_tx),
            auth_handle: Some(auth_handle),
        }
    }

    fn hydrate_track_rating(&self, track: &mut Track) {
        track.like_status = self
            .ratings_cache
            .get(&track.id)
            .copied()
            .unwrap_or(LikeStatus::Indifferent);
    }

    async fn initialize(&mut self) {
        let db = self.deps.db.clone();
        let secrets = self.deps.secrets.clone();
        let config_store = self.deps.config_store.clone();
        let mut cfg_for_migration = self.config.clone();
        let startup = tokio::task::spawn_blocking(move || {
            migrate_plaintext_plugin_secrets(&mut cfg_for_migration, &secrets, &config_store);
            let ratings = db.list_all_track_ratings();
            let saved_queue = db.load_queue();
            (cfg_for_migration.plugins, ratings, saved_queue)
        })
        .await;

        if let Some(rp_provider) = &self.deps.rustypipe_provider
            && let Err(err) = self
                .deps
                .auth
                .sync_rustypipe_session(rp_provider.inner_client())
                .await
        {
            warn!(%err, "failed to sync RustyPipe session during startup");
        }

        match startup {
            Ok((migrated_plugins, ratings_res, queue_res)) => {
                self.config.plugins = migrated_plugins;
                self.plugin_manager
                    .apply_config(&self.config, &self.plugin_ctx);
                self.config.plugins = self.plugin_manager.export_config();
                match ratings_res {
                    Ok(ratings) => {
                        self.ratings_cache = ratings;
                    }
                    Err(err) => {
                        warn!(%err, "failed to load track ratings cache");
                    }
                }
                match queue_res {
                    Ok(Some(state)) if !state.queue.is_empty() => {
                        info!(
                            tracks = state.queue.len(),
                            position_ms = state.position_ms,
                            "restored saved playback queue"
                        );
                        self.queue = state.queue;
                        self.queue.hydrate_ratings(&self.ratings_cache);
                        self.snapshot.position_ms = state.position_ms;
                        self.snapshot.status = PlaybackStatus::Paused;
                        self.sync_snapshot_from_queue();
                    }
                    Ok(_) => {
                        self.spawn_initial_feed_fetch();
                    }
                    Err(err) => {
                        warn!(%err, "failed to load saved playback queue");
                        self.spawn_initial_feed_fetch();
                    }
                }
            }
            Err(err) => {
                warn!(%err, "startup storage restore task failed");
                self.plugin_manager
                    .apply_config(&self.config, &self.plugin_ctx);
                self.config.plugins = self.plugin_manager.export_config();
                self.spawn_initial_feed_fetch();
            }
        }

        // Brief delay so the UI entity can register its EventBus subscription before initial sync.
        tokio::time::sleep(Duration::from_millis(60)).await;
        self.publish_queue_and_state();
        self.bus
            .publish_event(AppEvent::PluginsStateChanged(self.plugin_manager.export_config()));
        self.enqueue_prune_metadata_cache(METADATA_CACHE_MAX_AGE_SECS);
        self.enqueue_auth_op(AuthOp::Initialize);
    }

    fn enqueue_prune_metadata_cache(&self, max_age_secs: i64) {
        if let Some(tx) = &self.persist_tx {
            let _ = tx.send(PersistOp::PruneMetadataCache { max_age_secs });
        }
    }

    fn effective_playback_speed(&self) -> f32 {
        let base = self.snapshot.playback_speed.clamp(0.25, 4.0);
        if self.silence_skip_active && self.plugin_manager.is_enabled("skip-silences") {
            let multiplier = self
                .plugin_manager
                .settings("skip-silences")
                .map_or(2.5, silence_skip_speed_multiplier);
            (base * multiplier).clamp(0.25, 4.0)
        } else {
            base
        }
    }

    fn apply_effective_playback_speed(&mut self) {
        if !self.plugin_manager.is_enabled("skip-silences") {
            self.silence_skip_active = false;
        }
        let speed = self.effective_playback_speed();
        let _ = self.deps.audio.set_playback_speed(speed);
    }

    fn reset_silence_skip(&mut self) {
        if self.silence_skip_active {
            self.silence_skip_active = false;
            let _ = self
                .deps
                .audio
                .set_playback_speed(self.snapshot.playback_speed.clamp(0.25, 4.0));
        }
    }

    fn enqueue_auth_op(&self, op: AuthOp) {
        if let Some(tx) = &self.auth_tx {
            let _ = tx.send(op);
        }
    }

    fn start_browser_sign_in(&mut self) {
        if self.active_browser_auth.is_some() {
            debug!("ignoring duplicate StartBrowserSignIn while sign-in is already active");
            return;
        }
        self.auth_generation = self.auth_generation.wrapping_add(1);
        let generation = self.auth_generation;
        let fallback_state = Self::restore_fallback_state(self.auth_state.clone());
        self.auth_fallback_state = fallback_state.clone();
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);

        let initial_state = AuthState::SigningIn {
            browser_name: "browser".to_owned(),
        };
        self.auth_state = initial_state.clone();
        self.bus
            .publish_event(AppEvent::AuthStateChanged(initial_state));

        let driver = Arc::clone(&self.deps.external_auth);
        let internal_tx = self.internal_tx.clone();
        let join_handle = self.handle.spawn(async move {
            let discover_driver = Arc::clone(&driver);
            let discovered =
                tokio::task::spawn_blocking(move || discover_driver.discover_chromium_browser())
                    .await;
            let browser = match discovered {
                Ok(Some(browser)) => browser,
                Ok(None) => {
                    let _ = internal_tx.send(InternalMessage::BrowserSignInCompleted {
                        generation,
                        result: Err(BrowserAuthError::NoBrowserFound),
                    });
                    return;
                }
                Err(err) => {
                    let _ = internal_tx.send(InternalMessage::BrowserSignInCompleted {
                        generation,
                        result: Err(BrowserAuthError::LaunchFailed(format!(
                            "browser discovery task failed: {err}"
                        ))),
                    });
                    return;
                }
            };

            if *cancel_rx.borrow() {
                let _ = internal_tx.send(InternalMessage::BrowserSignInCompleted {
                    generation,
                    result: Err(BrowserAuthError::Cancelled),
                });
                return;
            }

            let _ = internal_tx.send(InternalMessage::BrowserSignInStarted {
                generation,
                browser_name: browser.name.clone(),
            });

            let result = driver.start_browser_sign_in(browser, cancel_rx).await;
            let _ = internal_tx.send(InternalMessage::BrowserSignInCompleted { generation, result });
        });

        self.active_browser_auth = Some(ActiveBrowserAuth {
            generation,
            cancel_tx,
            join_handle,
            fallback_state,
        });
    }

    fn restore_fallback_state(fallback: AuthState) -> AuthState {
        if fallback.is_signed_in() || fallback.is_expired() {
            fallback
        } else {
            AuthState::SignedOut
        }
    }

    fn cancel_active_browser_sign_in(&mut self, publish_state: bool) {
        self.auth_generation = self.auth_generation.wrapping_add(1);
        if let Some(active) = self.active_browser_auth.take() {
            debug!(
                generation = active.generation,
                "cancelling active browser sign-in session"
            );
            let _ = active.cancel_tx.send(true);
            self.auth_fallback_state = Self::restore_fallback_state(active.fallback_state);
            if publish_state {
                let next_state = self.auth_fallback_state.clone();
                self.auth_state = next_state.clone();
                self.bus
                    .publish_event(AppEvent::AuthStateChanged(next_state));
            }
        }
    }

    fn spawn_library_sync(&mut self, notify_toast: bool) {
        self.library_sync_gen = self.library_sync_gen.wrapping_add(1);
        let generation = self.library_sync_gen;
        let auth = self.deps.auth.clone();
        let actions = Arc::clone(&self.deps.ytm_actions);
        let db = self.deps.db.clone();
        let internal_tx = self.internal_tx.clone();
        self.handle.spawn(async move {
            let has_cookie_auth = tokio::task::spawn_blocking(move || auth.status())
                .await
                .ok()
                .and_then(Result::ok)
                .is_some_and(AuthStatus::has_cookies);
            if !has_cookie_auth {
                if notify_toast {
                    let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                        changed: false,
                        refresh_remote: false,
                        toast: Some((
                            ToastLevel::Warning,
                            "Sign in with YouTube Music cookies to sync your library".to_owned(),
                        )),
                    });
                }
                return;
            }
            match actions.sync_library().await {
                Ok(snapshot) => {
                    let liked_for_db = snapshot.liked_tracks.clone();
                    if let Err(err) = tokio::task::spawn_blocking(move || {
                        // Insert oldest-to-newest so `ORDER BY updated_at_ms DESC, rowid DESC`
                        // returns YouTube Music's newest-to-oldest Liked Music order.
                        for track in liked_for_db.iter().rev() {
                            if let Err(db_err) = db.set_track_rating(track, LikeStatus::Like) {
                                warn!(track_id = %track.id, %db_err, "failed to persist synced liked track");
                            }
                        }
                    })
                    .await
                    {
                        warn!(%err, "library sync DB persistence task failed");
                    }
                    let _ = internal_tx.send(InternalMessage::LibrarySynced {
                        generation,
                        notify_toast,
                        snapshot: Box::new(snapshot),
                    });
                }
                Err(YtmError::AuthRequired) => {
                    let toast = notify_toast.then(|| {
                        (
                            ToastLevel::Warning,
                            "YouTube Music session expired - please reconnect".to_owned(),
                        )
                    });
                    let _ = internal_tx.send(InternalMessage::AuthStateResolved {
                        state: Some(AuthState::Expired),
                        toast,
                    });
                }
                Err(err) => {
                    if notify_toast {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Error,
                                format!("Library sync failed: {err}"),
                            )),
                        });
                    } else {
                        warn!(%err, "background library refresh failed");
                    }
                }
            }
        });
    }

    fn spawn_create_playlist(
        &self,
        title: String,
        description: Option<String>,
        is_local: bool,
        initial_tracks: Vec<TrackId>,
    ) {
        let trimmed = title.trim().to_owned();
        if trimmed.is_empty() {
            self.bus.publish_event(AppEvent::Toast {
                level: ToastLevel::Warning,
                message: "Playlist title cannot be empty".to_owned(),
            });
            return;
        }
        let internal_tx = self.internal_tx.clone();
        if is_local {
            let db = self.deps.db.clone();
            self.handle.spawn(async move {
                let title_for_toast = trimmed.clone();
                let res = tokio::task::spawn_blocking(move || {
                    let tracks: Vec<Track> = initial_tracks
                        .iter()
                        .map(|track_id| {
                            db.get_track(track_id)
                                .ok()
                                .flatten()
                                .unwrap_or_else(|| Track::new(track_id.clone(), track_id.as_str()))
                        })
                        .collect();
                    let playlist = db.create_local_playlist_with_tracks(
                        &trimmed,
                        description.as_deref(),
                        &tracks,
                    )?;
                    Ok::<_, pear_storage::StorageError>(playlist.id)
                })
                .await;
                match res {
                    Ok(Ok(_)) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: true,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Success,
                                format!("Created local playlist '{title_for_toast}'"),
                            )),
                        });
                    }
                    Ok(Err(err)) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Error,
                                format!("Failed to create playlist: {err}"),
                            )),
                        });
                    }
                    Err(err) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Error,
                                format!("Playlist worker failed: {err}"),
                            )),
                        });
                    }
                }
            });
        } else {
            let actions = Arc::clone(&self.deps.ytm_actions);
            self.handle.spawn(async move {
                match actions
                    .create_playlist(
                        &trimmed,
                        description.as_deref().unwrap_or(""),
                        PlaylistPrivacy::Private,
                        &initial_tracks,
                    )
                    .await
                {
                    Ok(_) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: true,
                            refresh_remote: true,
                            toast: Some((
                                ToastLevel::Success,
                                format!("Created YouTube Music playlist '{trimmed}'"),
                            )),
                        });
                    }
                    Err(YtmError::AuthRequired) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Warning,
                                "Sign in to YouTube Music to create remote playlists".to_owned(),
                            )),
                        });
                    }
                    Err(err) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Error,
                                format!("Failed to create remote playlist: {err}"),
                            )),
                        });
                    }
                }
            });
        }
    }

    fn spawn_delete_playlist(&self, playlist_id: pear_core::PlaylistId) {
        let internal_tx = self.internal_tx.clone();
        if playlist_id.as_str().starts_with("local:") {
            let db = self.deps.db.clone();
            self.handle.spawn(async move {
                let res =
                    tokio::task::spawn_blocking(move || db.delete_local_playlist(&playlist_id))
                        .await;
                match res {
                    Ok(Ok(true)) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: true,
                            refresh_remote: false,
                            toast: Some((ToastLevel::Info, "Deleted local playlist".to_owned())),
                        });
                    }
                    Ok(Ok(false)) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((ToastLevel::Warning, "Local playlist not found".to_owned())),
                        });
                    }
                    Ok(Err(err)) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Error,
                                format!("Failed to delete playlist: {err}"),
                            )),
                        });
                    }
                    Err(err) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Error,
                                format!("Playlist worker failed: {err}"),
                            )),
                        });
                    }
                }
            });
        } else {
            let actions = Arc::clone(&self.deps.ytm_actions);
            self.handle.spawn(async move {
                match actions.delete_playlist(&playlist_id).await {
                    Ok(()) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: true,
                            refresh_remote: true,
                            toast: Some((
                                ToastLevel::Info,
                                "Deleted YouTube Music playlist".to_owned(),
                            )),
                        });
                    }
                    Err(YtmError::AuthRequired) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Warning,
                                "Sign in to YouTube Music to delete remote playlists".to_owned(),
                            )),
                        });
                    }
                    Err(err) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Error,
                                format!("Failed to delete remote playlist: {err}"),
                            )),
                        });
                    }
                }
            });
        }
    }

    fn spawn_add_tracks_to_playlist(
        &self,
        playlist_id: pear_core::PlaylistId,
        tracks: Vec<Track>,
    ) {
        if tracks.is_empty() {
            return;
        }
        let internal_tx = self.internal_tx.clone();
        if playlist_id.as_str().starts_with("local:") {
            let db = self.deps.db.clone();
            self.handle.spawn(async move {
                let count = tracks.len();
                let res = tokio::task::spawn_blocking(move || {
                    db.add_tracks_to_local_playlist(&playlist_id, &tracks)
                })
                .await;
                match res {
                    Ok(Ok(())) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: true,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Success,
                                format!("Added {count} track(s) to local playlist"),
                            )),
                        });
                    }
                    Ok(Err(err)) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Error,
                                format!("Failed to add tracks: {err}"),
                            )),
                        });
                    }
                    Err(err) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Error,
                                format!("Playlist worker failed: {err}"),
                            )),
                        });
                    }
                }
            });
        } else {
            let actions = Arc::clone(&self.deps.ytm_actions);
            self.handle.spawn(async move {
                let ids: Vec<TrackId> = tracks.into_iter().map(|t| t.id).collect();
                let count = ids.len();
                match actions.add_tracks_to_playlist(&playlist_id, &ids).await {
                    Ok(()) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: true,
                            refresh_remote: true,
                            toast: Some((
                                ToastLevel::Success,
                                format!("Added {count} track(s) to playlist"),
                            )),
                        });
                    }
                    Err(YtmError::AuthRequired) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Warning,
                                "Sign in to YouTube Music to edit remote playlists".to_owned(),
                            )),
                        });
                    }
                    Err(err) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Error,
                                format!("Failed to add tracks to playlist: {err}"),
                            )),
                        });
                    }
                }
            });
        }
    }

    fn spawn_remove_track_from_playlist(
        &self,
        playlist_id: pear_core::PlaylistId,
        track_id: TrackId,
        set_video_id: Option<String>,
    ) {
        let internal_tx = self.internal_tx.clone();
        if playlist_id.as_str().starts_with("local:") {
            let db = self.deps.db.clone();
            self.handle.spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    let preferred_pos = set_video_id.as_deref().and_then(|s| s.parse::<usize>().ok());
                    db.remove_track_from_local_playlist_matching(
                        &playlist_id,
                        &track_id,
                        preferred_pos,
                    )
                })
                .await;
                match res {
                    Ok(Ok(())) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: true,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Info,
                                "Removed track from local playlist".to_owned(),
                            )),
                        });
                    }
                    Ok(Err(err)) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Error,
                                format!("Failed to remove track: {err}"),
                            )),
                        });
                    }
                    Err(err) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Error,
                                format!("Playlist worker failed: {err}"),
                            )),
                        });
                    }
                }
            });
        } else {
            let Some(set_id) = set_video_id.filter(|s| !s.trim().is_empty()) else {
                self.bus.publish_event(AppEvent::Toast {
                    level: ToastLevel::Warning,
                    message: "Track cannot be removed: missing playlist item ID".to_owned(),
                });
                return;
            };
            let actions = Arc::clone(&self.deps.ytm_actions);
            self.handle.spawn(async move {
                match actions
                    .remove_track_from_playlist(&playlist_id, &track_id, &set_id)
                    .await
                {
                    Ok(()) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: true,
                            refresh_remote: true,
                            toast: Some((
                                ToastLevel::Info,
                                "Removed track from playlist".to_owned(),
                            )),
                        });
                    }
                    Err(YtmError::AuthRequired) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Warning,
                                "Sign in to YouTube Music to edit remote playlists".to_owned(),
                            )),
                        });
                    }
                    Err(err) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Error,
                                format!("Failed to remove track from playlist: {err}"),
                            )),
                        });
                    }
                }
            });
        }
    }

    fn spawn_edit_playlist(
        &self,
        playlist_id: PlaylistId,
        title: String,
        description: Option<String>,
        privacy: Option<PlaylistPrivacy>,
    ) {
        let trimmed = title.trim().to_owned();
        if trimmed.is_empty() {
            self.bus.publish_event(AppEvent::Toast {
                level: ToastLevel::Warning,
                message: "Playlist title cannot be empty".to_owned(),
            });
            return;
        }
        let internal_tx = self.internal_tx.clone();
        if playlist_id.as_str().starts_with("local:") {
            let db = self.deps.db.clone();
            self.handle.spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    let effective_desc = match description {
                        Some(desc) => Some(desc),
                        None => db
                            .get_local_playlist(&playlist_id)?
                            .and_then(|pl| pl.description),
                    };
                    db.rename_local_playlist(&playlist_id, &trimmed, effective_desc.as_deref())
                })
                .await;
                match res {
                    Ok(Ok(())) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: true,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Success,
                                "Updated local playlist".to_owned(),
                            )),
                        });
                    }
                    Ok(Err(err)) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Error,
                                format!("Failed to update local playlist: {err}"),
                            )),
                        });
                    }
                    Err(err) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Error,
                                format!("Playlist worker failed: {err}"),
                            )),
                        });
                    }
                }
            });
        } else {
            let actions = Arc::clone(&self.deps.ytm_actions);
            self.handle.spawn(async move {
                match actions
                    .edit_playlist(&playlist_id, &trimmed, description.as_deref(), privacy)
                    .await
                {
                    Ok(()) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: true,
                            refresh_remote: true,
                            toast: Some((ToastLevel::Success, "Updated playlist".to_owned())),
                        });
                    }
                    Err(YtmError::AuthRequired) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Warning,
                                "Sign in to YouTube Music to edit remote playlists".to_owned(),
                            )),
                        });
                    }
                    Err(err) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Error,
                                format!("Failed to update playlist: {err}"),
                            )),
                        });
                    }
                }
            });
        }
    }

    fn spawn_reorder_playlist_track(
        &self,
        playlist_id: PlaylistId,
        from_index: usize,
        to_index: usize,
        set_video_id: Option<String>,
        successor_set_video_id: Option<String>,
    ) {
        let internal_tx = self.internal_tx.clone();
        if playlist_id.as_str().starts_with("local:") {
            let db = self.deps.db.clone();
            self.handle.spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    db.move_local_playlist_track(&playlist_id, from_index, to_index)
                })
                .await;
                match res {
                    Ok(Ok(())) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: true,
                            refresh_remote: false,
                            toast: None,
                        });
                    }
                    Ok(Err(err)) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Error,
                                format!("Failed to reorder track: {err}"),
                            )),
                        });
                    }
                    Err(err) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Error,
                                format!("Playlist worker failed: {err}"),
                            )),
                        });
                    }
                }
            });
        } else {
            let Some(set_id) = set_video_id.filter(|s| !s.trim().is_empty()) else {
                self.bus.publish_event(AppEvent::Toast {
                    level: ToastLevel::Warning,
                    message: "Track cannot be reordered: missing playlist item ID".to_owned(),
                });
                return;
            };
            let actions = Arc::clone(&self.deps.ytm_actions);
            self.handle.spawn(async move {
                match actions
                    .move_playlist_track(
                        &playlist_id,
                        &set_id,
                        successor_set_video_id.as_deref(),
                    )
                    .await
                {
                    Ok(()) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: true,
                            refresh_remote: true,
                            toast: None,
                        });
                    }
                    Err(YtmError::AuthRequired) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Warning,
                                "Sign in to YouTube Music to reorder remote playlists".to_owned(),
                            )),
                        });
                    }
                    Err(err) => {
                        let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                            changed: false,
                            refresh_remote: false,
                            toast: Some((
                                ToastLevel::Error,
                                format!("Failed to reorder track: {err}"),
                            )),
                        });
                    }
                }
            });
        }
    }

    fn spawn_set_artist_subscribed(&self, channel_id: ArtistId, subscribed: bool) {
        let internal_tx = self.internal_tx.clone();
        let actions = Arc::clone(&self.deps.ytm_actions);
        self.handle.spawn(async move {
            match actions.set_subscription(&channel_id, subscribed).await {
                Ok(()) => {
                    let msg = if subscribed {
                        "Subscribed to artist"
                    } else {
                        "Unsubscribed from artist"
                    };
                    let _ = internal_tx.send(InternalMessage::ArtistSubscriptionDone {
                        channel_id,
                        subscribed,
                        refresh_remote: true,
                        toast: Some((ToastLevel::Success, msg.to_owned())),
                    });
                }
                Err(YtmError::AuthRequired) => {
                    let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                        changed: false,
                        refresh_remote: false,
                        toast: Some((
                            ToastLevel::Warning,
                            "Sign in to YouTube Music to manage subscriptions".to_owned(),
                        )),
                    });
                }
                Err(err) => {
                    let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                        changed: false,
                        refresh_remote: false,
                        toast: Some((
                            ToastLevel::Error,
                            format!("Failed to update subscription: {err}"),
                        )),
                    });
                }
            }
        });
    }

    fn spawn_set_album_saved(
        &self,
        album_id: AlbumId,
        audio_playlist_id: Option<PlaylistId>,
        saved: bool,
    ) {
        let Some(pl_id) = audio_playlist_id.filter(|id| !id.as_str().trim().is_empty()) else {
            self.bus.publish_event(AppEvent::Toast {
                level: ToastLevel::Warning,
                message: "Album cannot be saved: missing audio playlist ID".to_owned(),
            });
            return;
        };
        let internal_tx = self.internal_tx.clone();
        let actions = Arc::clone(&self.deps.ytm_actions);
        self.handle.spawn(async move {
            match actions.set_library_item_saved(&pl_id, saved).await {
                Ok(()) => {
                    let msg = if saved {
                        "Saved album to library"
                    } else {
                        "Removed album from library"
                    };
                    let _ = internal_tx.send(InternalMessage::LibraryItemSavedDone {
                        item_id: album_id.as_str().to_owned(),
                        saved,
                        refresh_remote: true,
                        toast: Some((ToastLevel::Success, msg.to_owned())),
                    });
                }
                Err(YtmError::AuthRequired) => {
                    let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                        changed: false,
                        refresh_remote: false,
                        toast: Some((
                            ToastLevel::Warning,
                            "Sign in to YouTube Music to save albums".to_owned(),
                        )),
                    });
                }
                Err(err) => {
                    let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                        changed: false,
                        refresh_remote: false,
                        toast: Some((
                            ToastLevel::Error,
                            format!("Failed to update saved album: {err}"),
                        )),
                    });
                }
            }
        });
    }

    fn spawn_set_playlist_saved(&self, playlist_id: PlaylistId, saved: bool) {
        if playlist_id.as_str().starts_with("local:") {
            self.bus.publish_event(AppEvent::Toast {
                level: ToastLevel::Warning,
                message: "Local playlists are already stored in your library".to_owned(),
            });
            return;
        }
        let internal_tx = self.internal_tx.clone();
        let actions = Arc::clone(&self.deps.ytm_actions);
        self.handle.spawn(async move {
            match actions.set_library_item_saved(&playlist_id, saved).await {
                Ok(()) => {
                    let msg = if saved {
                        "Saved playlist to library"
                    } else {
                        "Removed playlist from library"
                    };
                    let _ = internal_tx.send(InternalMessage::LibraryItemSavedDone {
                        item_id: playlist_id.as_str().to_owned(),
                        saved,
                        refresh_remote: true,
                        toast: Some((ToastLevel::Success, msg.to_owned())),
                    });
                }
                Err(YtmError::AuthRequired) => {
                    let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                        changed: false,
                        refresh_remote: false,
                        toast: Some((
                            ToastLevel::Warning,
                            "Sign in to YouTube Music to save playlists".to_owned(),
                        )),
                    });
                }
                Err(err) => {
                    let _ = internal_tx.send(InternalMessage::LibraryMutationDone {
                        changed: false,
                        refresh_remote: false,
                        toast: Some((
                            ToastLevel::Error,
                            format!("Failed to update saved playlist: {err}"),
                        )),
                    });
                }
            }
        });
    }

    fn next_secret_gen(&mut self, plugin_id: &str, key: &str) -> u64 {
        let entry = self
            .secret_op_gen
            .entry((plugin_id.to_owned(), key.to_owned()))
            .or_insert(0);
        *entry = entry.wrapping_add(1);
        *entry
    }

    fn is_current_secret_gen(&self, plugin_id: &str, key: &str, generation: u64) -> bool {
        self.secret_op_gen
            .get(&(plugin_id.to_owned(), key.to_owned()))
            .is_some_and(|&current| current == generation)
    }

    fn invalidate_crossfade(&mut self) {
        self.crossfade_generation = self.crossfade_generation.wrapping_add(1);
        self.deps.audio.cancel_crossfade();
        self.deps.audio.cancel_gapless_next();
    }

    fn invalidate_pending_radio_and_autoplay(&mut self) {
        self.radio_generation = self.radio_generation.wrapping_add(1);
        self.autoplay_generation = self.autoplay_generation.wrapping_add(1);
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
        if let Some(tx) = &self.persist_tx {
            let _ = tx.send(PersistOp::SaveQueue {
                queue: Box::new(self.queue.clone()),
                position_ms: self.snapshot.position_ms,
            });
        }
    }

    fn persist_config_async(&self) {
        if let Some(tx) = &self.persist_tx {
            let _ = tx.send(PersistOp::SaveConfig(Box::new(self.config.clone())));
        }
    }

    fn record_history_async(&self, track: Track, played_ms: u64) {
        if self.config.privacy.report_playback_history && played_ms >= 5_000 {
            let actions = Arc::clone(&self.deps.ytm_actions);
            let track_id = track.id.clone();
            let duration_secs = track
                .duration_ms
                .filter(|&d| d > 0)
                .unwrap_or(played_ms) as f64
                / 1_000.0;
            let played_secs = played_ms as f64 / 1_000.0;
            let cpn = pear_ytm::generate_cpn();
            self.handle.spawn(async move {
                if let Err(err) = actions
                    .report_playback(&track_id, &cpn, duration_secs, played_secs)
                    .await
                {
                    debug!(%track_id, %err, "playback history reporting failed");
                }
            });
        }
        if let Some(tx) = &self.persist_tx {
            let _ = tx.send(PersistOp::RecordHistory {
                track: Box::new(track),
                played_ms,
            });
        }
    }

    fn cache_track_metadata_and_cover(&self, track: &Track) {
        if let Some(tx) = &self.persist_tx {
            let _ = tx.send(PersistOp::UpsertTrack(Box::new(track.clone())));
        }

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
        self.reset_silence_skip();
        self.invalidate_crossfade();
        self.load_generation = self.load_generation.wrapping_add(1);
        self.autoplay_generation = self.autoplay_generation.wrapping_add(1);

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
        let audio_quality = self.config.audio.audio_quality;

        self.handle.spawn(async move {
            let result = provider
                .resolve_audio_stream(&track_id, audio_quality)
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
                    self.autoplay_generation = self.autoplay_generation.wrapping_add(1);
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
                        self.autoplay_generation = self.autoplay_generation.wrapping_add(1);
                        if let Err(err) = self.deps.audio.play() {
                            self.report_error(err.to_string());
                        }
                    } else if current_id.is_some() && self.pending_load_track != current_id {
                        self.start_loading_current_track();
                    }
                }
            }
            AppCommand::Stop => {
                self.reset_silence_skip();
                self.invalidate_crossfade();
                self.invalidate_pending_radio_and_autoplay();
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
                self.invalidate_crossfade();
                self.invalidate_pending_radio_and_autoplay();
                if self.queue.advance_next(true).is_some() {
                    self.persist_queue_async();
                    self.start_loading_current_track();
                }
            }
            AppCommand::PreviousTrack => {
                self.invalidate_crossfade();
                self.invalidate_pending_radio_and_autoplay();
                self.sync_live_position();
                if self.snapshot.position_ms > 3_000 && self.active_loaded_track.is_some() {
                    self.reset_silence_skip();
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
                self.reset_silence_skip();
                self.invalidate_crossfade();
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
                    self.apply_effective_playback_speed();
                    self.persist_config_async();
                    self.publish_state();
                }
            }
            AppCommand::SetRepeatMode(mode) => {
                self.invalidate_crossfade();
                self.autoplay_generation = self.autoplay_generation.wrapping_add(1);
                self.queue.set_repeat_mode(mode);
                self.sync_snapshot_from_queue();
                self.persist_queue_async();
                self.publish_queue_and_state();
            }
            AppCommand::CycleRepeatMode => {
                self.invalidate_crossfade();
                self.autoplay_generation = self.autoplay_generation.wrapping_add(1);
                self.queue.cycle_repeat_mode();
                self.sync_snapshot_from_queue();
                self.persist_queue_async();
                self.publish_queue_and_state();
            }
            AppCommand::ToggleShuffle => {
                self.invalidate_crossfade();
                self.autoplay_generation = self.autoplay_generation.wrapping_add(1);
                self.queue.toggle_shuffle();
                self.sync_snapshot_from_queue();
                self.persist_queue_async();
                self.publish_queue_and_state();
            }
            AppCommand::PlayTracks {
                tracks,
                start_index,
            } => {
                self.invalidate_crossfade();
                self.invalidate_pending_radio_and_autoplay();
                if self.queue.replace_with(tracks, start_index).is_ok() {
                    self.queue.hydrate_ratings(&self.ratings_cache);
                    self.persist_queue_async();
                    self.start_loading_current_track();
                }
            }
            AppCommand::EnqueueNext(mut track) => {
                self.invalidate_crossfade();
                self.invalidate_pending_radio_and_autoplay();
                self.hydrate_track_rating(&mut track);
                self.queue.insert_next(track);
                self.sync_snapshot_from_queue();
                self.persist_queue_async();
                self.publish_queue_and_state();
            }
            AppCommand::EnqueueBack(mut track) => {
                self.invalidate_crossfade();
                self.invalidate_pending_radio_and_autoplay();
                self.hydrate_track_rating(&mut track);
                self.queue.push_back(track);
                self.sync_snapshot_from_queue();
                self.persist_queue_async();
                self.publish_queue_and_state();
            }
            AppCommand::JumpToQueueIndex(idx) => {
                self.invalidate_crossfade();
                self.invalidate_pending_radio_and_autoplay();
                if self.queue.jump_to(idx).is_ok() {
                    self.persist_queue_async();
                    self.start_loading_current_track();
                }
            }
            AppCommand::RemoveQueueIndex(idx) => {
                self.invalidate_crossfade();
                self.invalidate_pending_radio_and_autoplay();
                let removing_current = self.queue.current_index() == Some(idx);
                let was_playing = self.snapshot.is_playing();
                let was_buffering = matches!(self.snapshot.status, PlaybackStatus::Buffering);
                if self.queue.remove_at(idx).is_ok() {
                    if removing_current {
                        let _ = self.deps.audio.stop();
                        self.load_generation = self.load_generation.wrapping_add(1);
                        self.active_loaded_track = None;
                        self.pending_load_track = None;
                        self.snapshot.position_ms = 0;
                        self.snapshot.buffered.clear();
                        self.snapshot.sponsor_segments.clear();
                        self.snapshot.error_message = None;
                    }
                    self.persist_queue_async();
                    if self.queue.is_empty() || (removing_current && (was_playing || was_buffering))
                    {
                        self.start_loading_current_track();
                    } else {
                        self.sync_snapshot_from_queue();
                        if removing_current {
                            self.bus.publish_event(AppEvent::TrackChanged(
                                self.snapshot.current_track.clone(),
                            ));
                        }
                        self.publish_queue_and_state();
                    }
                }
            }
            AppCommand::MoveQueueEntry { from, to } => {
                self.invalidate_crossfade();
                self.invalidate_pending_radio_and_autoplay();
                if self.queue.move_entry(from, to).is_ok() {
                    self.sync_snapshot_from_queue();
                    self.persist_queue_async();
                    self.publish_queue_and_state();
                }
            }
            AppCommand::ClearQueue => {
                self.invalidate_crossfade();
                self.invalidate_pending_radio_and_autoplay();
                self.queue.clear();
                self.persist_queue_async();
                self.start_loading_current_track();
            }
            AppCommand::SetLikeStatus { track_id, status } => {
                match status {
                    LikeStatus::Indifferent => {
                        self.ratings_cache.remove(&track_id);
                    }
                    LikeStatus::Like | LikeStatus::Dislike => {
                        self.ratings_cache.insert(track_id.clone(), status);
                    }
                }

                let _ = self.queue.set_track_like_status(&track_id, status);
                if let Some(track) = &mut self.snapshot.current_track
                    && track.id == track_id
                {
                    track.like_status = status;
                }

                let persist_track = self
                    .snapshot
                    .current_track
                    .as_ref()
                    .filter(|t| t.id == track_id)
                    .cloned()
                    .or_else(|| {
                        self.queue
                            .entries()
                            .iter()
                            .find(|e| e.track.id == track_id)
                            .map(|e| e.track.clone())
                    })
                    .or_else(|| {
                        matches!(status, LikeStatus::Indifferent)
                            .then(|| Track::new(track_id.clone(), ""))
                    });
                if let Some(track) = persist_track
                    && let Some(tx) = &self.persist_tx
                {
                    let _ = tx.send(PersistOp::SetTrackRating {
                        track: Box::new(track),
                        status,
                    });
                }

                self.sync_live_position();
                self.publish_queue_and_state();

                let ytm_actions = Arc::clone(&self.deps.ytm_actions);
                let bus = self.bus.clone();
                self.handle.spawn(async move {
                    match ytm_actions.set_like_status(&track_id, status).await {
                        Ok(()) => {}
                        Err(YtmError::AuthRequired) => {
                            debug!(
                                %track_id,
                                ?status,
                                "skipping remote rating sync: YouTube Music auth not configured"
                            );
                        }
                        Err(err) => {
                            warn!(
                                %track_id,
                                ?status,
                                %err,
                                "failed to sync track rating to YouTube Music"
                            );
                            bus.publish_event(AppEvent::Toast {
                                level: ToastLevel::Warning,
                                message: format!(
                                    "Saved rating locally, but YouTube Music sync failed: {err}"
                                ),
                            });
                        }
                    }
                });
            }
            AppCommand::StartRadio(track_id) => {
                self.invalidate_pending_radio_and_autoplay();
                let generation = self.radio_generation;
                let provider = Arc::clone(&self.deps.provider);
                let tx = self.internal_tx.clone();
                self.handle.spawn(async move {
                    match provider.radio(&track_id).await {
                        Ok(tracks) => {
                            let _ = tx.send(InternalMessage::RadioLoaded { generation, tracks });
                        }
                        Err(err) => {
                            let _ = tx.send(InternalMessage::RadioFailed {
                                generation,
                                message: err.to_string(),
                            });
                        }
                    }
                });
            }
            AppCommand::SetPluginEnabled { plugin_id, enabled } => {
                match self
                    .plugin_manager
                    .set_enabled(&plugin_id, enabled, &self.plugin_ctx)
                {
                    Ok(_) => {
                        if plugin_id == "skip-silences" && !enabled {
                            self.reset_silence_skip();
                        }
                        if plugin_id == "crossfade" {
                            self.invalidate_crossfade();
                        }
                        self.config.plugins = self.plugin_manager.export_config();
                        self.persist_config_async();
                        self.bus
                            .publish_event(AppEvent::PluginToggled { plugin_id, enabled });
                        self.bus.publish_event(AppEvent::PluginsStateChanged(
                            self.config.plugins.clone(),
                        ));
                    }
                    Err(err) => {
                        warn!(%plugin_id, %err, "failed to toggle plugin");
                    }
                }
            }
            AppCommand::UpdatePluginSetting {
                plugin_id,
                key,
                value,
            } => {
                match self
                    .plugin_manager
                    .update_setting(&plugin_id, &key, value, &self.plugin_ctx)
                {
                    Ok(_) => {
                        if plugin_id == "skip-silences" && self.silence_skip_active {
                            self.apply_effective_playback_speed();
                        }
                        if plugin_id == "crossfade" {
                            self.invalidate_crossfade();
                        }
                        self.config.plugins = self.plugin_manager.export_config();
                        self.persist_config_async();
                        self.bus.publish_event(AppEvent::PluginsStateChanged(
                            self.config.plugins.clone(),
                        ));
                    }
                    Err(err) => {
                        warn!(%plugin_id, %key, %err, "failed to update plugin setting");
                    }
                }
            }
            AppCommand::QueryPluginSecretStatus { plugin_id, key } => {
                let generation = self.next_secret_gen(&plugin_id, &key);
                let secret_key = plugin_secret_key(&plugin_id, &key);
                if let Some(tx) = &self.secret_tx {
                    let _ = tx.send(SecretOp::Query {
                        plugin_id,
                        key,
                        secret_key,
                        generation,
                    });
                }
            }
            AppCommand::SavePluginSecret {
                plugin_id,
                key,
                value,
            } => {
                if value.is_empty() {
                    return;
                }
                let generation = self.next_secret_gen(&plugin_id, &key);
                let secret_key = plugin_secret_key(&plugin_id, &key);
                if let Some(tx) = &self.secret_tx {
                    let _ = tx.send(SecretOp::Save {
                        plugin_id,
                        key,
                        secret_key,
                        value,
                        generation,
                    });
                }
            }
            AppCommand::ClearPluginSecret { plugin_id, key } => {
                let generation = self.next_secret_gen(&plugin_id, &key);
                let secret_key = plugin_secret_key(&plugin_id, &key);
                if let Some(tx) = &self.secret_tx {
                    let _ = tx.send(SecretOp::Clear {
                        plugin_id,
                        key,
                        secret_key,
                        generation,
                    });
                }
            }
            AppCommand::RequestDownload(track) => {
                self.bus
                    .publish_event(AppEvent::DownloadTrackRequested(track));
            }
            AppCommand::SaveCookieHeader(raw) => {
                self.cancel_active_browser_sign_in(false);
                self.enqueue_auth_op(AuthOp::SaveCookieHeader(raw));
            }
            AppCommand::ImportCookiesTxt(raw) => {
                self.cancel_active_browser_sign_in(false);
                self.enqueue_auth_op(AuthOp::ImportCookiesTxt(raw));
            }
            AppCommand::StartBrowserSignIn => {
                self.start_browser_sign_in();
            }
            AppCommand::CancelBrowserSignIn => {
                self.cancel_active_browser_sign_in(true);
            }
            AppCommand::ImportFirefoxCookies { profile_path } => {
                self.cancel_active_browser_sign_in(false);
                self.enqueue_auth_op(AuthOp::ImportFirefoxCookies { profile_path });
            }
            AppCommand::SignOut => {
                self.cancel_active_browser_sign_in(false);
                self.enqueue_auth_op(AuthOp::SignOut);
            }
            AppCommand::RefreshAuth => {
                self.enqueue_auth_op(AuthOp::Refresh);
            }
            AppCommand::SyncLibrary => {
                self.spawn_library_sync(true);
            }
            AppCommand::CreatePlaylist {
                title,
                description,
                is_local,
                initial_tracks,
            } => {
                self.spawn_create_playlist(title, description, is_local, initial_tracks);
            }
            AppCommand::DeletePlaylist { playlist_id } => {
                self.spawn_delete_playlist(playlist_id);
            }
            AppCommand::AddTracksToPlaylist {
                playlist_id,
                tracks,
            } => {
                self.spawn_add_tracks_to_playlist(playlist_id, tracks);
            }
            AppCommand::RemoveTrackFromPlaylist {
                playlist_id,
                track_id,
                set_video_id,
            } => {
                self.spawn_remove_track_from_playlist(playlist_id, track_id, set_video_id);
            }
            AppCommand::EditPlaylist {
                playlist_id,
                title,
                description,
                privacy,
            } => {
                self.spawn_edit_playlist(playlist_id, title, description, privacy);
            }
            AppCommand::ReorderPlaylistTrack {
                playlist_id,
                from_index,
                to_index,
                set_video_id,
                successor_set_video_id,
            } => {
                self.spawn_reorder_playlist_track(
                    playlist_id,
                    from_index,
                    to_index,
                    set_video_id,
                    successor_set_video_id,
                );
            }
            AppCommand::SetArtistSubscribed {
                channel_id,
                subscribed,
            } => {
                self.spawn_set_artist_subscribed(channel_id, subscribed);
            }
            AppCommand::SetAlbumSaved {
                album_id,
                audio_playlist_id,
                saved,
            } => {
                self.spawn_set_album_saved(album_id, audio_playlist_id, saved);
            }
            AppCommand::SetPlaylistSaved { playlist_id, saved } => {
                self.spawn_set_playlist_saved(playlist_id, saved);
            }
            AppCommand::SetAudioQuality(quality) => {
                if self.config.audio.audio_quality != quality {
                    self.config.audio.audio_quality = quality;
                    self.stream_resolver.set_quality(quality);
                    self.persist_config_async();
                    self.bus
                        .publish_event(AppEvent::ConfigChanged(Box::new(self.config.clone())));
                }
            }
            AppCommand::UpdateConfig(mut new_config) => {
                if new_config.validate().is_err() {
                    return;
                }
                let device_changed =
                    new_config.audio.preferred_device != self.config.audio.preferred_device;
                // Plugin state is managed exclusively by SetPluginEnabled / UpdatePluginSetting
                // so stale wholesale UpdateConfig commands from UI cannot revert async plugin changes.
                new_config.plugins = self.config.plugins.clone();
                self.config = *new_config;
                self.snapshot.volume = self.config.audio.volume;
                self.snapshot.muted = self.config.audio.muted;
                self.snapshot.playback_speed = self.config.audio.playback_speed;
                self.stream_resolver
                    .set_quality(self.config.audio.audio_quality);
                let _ = self.deps.audio.set_volume(self.config.audio.volume);
                let _ = self.deps.audio.set_muted(self.config.audio.muted);
                self.apply_effective_playback_speed();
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
            AppCommand::SaveWindowBounds(mut window_cfg) => {
                window_cfg.normalize();
                if self.config.window != window_cfg {
                    self.config.window = window_cfg;
                    self.persist_config_async();
                }
            }
            AppCommand::Shutdown(_) => {}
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
                        let effective_duration_ms = duration_ms.or(resolved.duration_ms);
                        if let Some(ms) = effective_duration_ms
                            && ms > 0
                            && self.snapshot.duration_ms == 0
                        {
                            self.snapshot.duration_ms = ms;
                            self.publish_state();
                        }
                        let hint = DecodeHint::from_mime_type(resolved.mime_type.clone());
                        let source = AudioSource::HttpStream {
                            track_id: track_id.clone(),
                            resolved: resolved.into_audio_resolved(),
                            hint,
                            resolver: Some(Arc::clone(&self.stream_resolver) as Arc<dyn StreamUrlResolver>),
                        };
                        match self
                            .deps
                            .audio
                            .load_and_play(source, Some(track_id.clone()), effective_duration_ms)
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
            InternalMessage::CrossfadePrepared { generation, track } => {
                if generation != self.crossfade_generation {
                    debug!(
                        track_id = ?track.track_id(),
                        "ignoring stale prepared crossfade track"
                    );
                    return;
                }
                if let Err(err) = self.deps.audio.queue_prepared_crossfade(*track) {
                    warn!(%err, "failed to queue prepared crossfade track");
                }
            }
            InternalMessage::GaplessPrepared { generation, track } => {
                if generation != self.crossfade_generation {
                    debug!(
                        track_id = ?track.track_id(),
                        "ignoring stale prepared gapless track"
                    );
                    return;
                }
                if let Err(err) = self.deps.audio.queue_gapless_next(*track) {
                    warn!(%err, "failed to queue prepared gapless track");
                }
            }
            InternalMessage::InitialFeedLoaded(tracks) => {
                if self.queue.is_empty() && self.queue.replace_with(tracks, 0).is_ok() {
                    self.queue.hydrate_ratings(&self.ratings_cache);
                    self.snapshot.status = PlaybackStatus::Paused;
                    self.snapshot.position_ms = 0;
                    self.sync_snapshot_from_queue();
                    self.publish_queue_and_state();
                }
            }
            InternalMessage::RadioLoaded { generation, tracks } => {
                if generation != self.radio_generation {
                    debug!(generation, "ignoring stale manual radio result");
                    return;
                }
                if tracks.is_empty() {
                    self.bus.publish_event(AppEvent::Toast {
                        level: ToastLevel::Info,
                        message: "No radio tracks found for this song".to_owned(),
                    });
                    return;
                }
                if self.queue.replace_with(tracks, 0).is_ok() {
                    self.queue.hydrate_ratings(&self.ratings_cache);
                    self.persist_queue_async();
                    self.start_loading_current_track();
                }
            }
            InternalMessage::RadioFailed {
                generation,
                message,
            } => {
                if generation != self.radio_generation {
                    debug!(generation, "ignoring stale manual radio error");
                    return;
                }
                self.bus.publish_event(AppEvent::Toast {
                    level: ToastLevel::Error,
                    message: format!("Failed to start radio: {message}"),
                });
            }
            InternalMessage::AutoplayRadioLoaded {
                generation,
                seed_track_id,
                result,
            } => {
                if generation != self.autoplay_generation {
                    debug!(generation, "ignoring stale autoplay radio result");
                    return;
                }
                if self.plugin_manager.is_enabled("disable-autoplay") {
                    debug!("ignoring autoplay radio result because disable-autoplay is enabled");
                    return;
                }
                match result {
                    Ok(tracks) => {
                        let mut seen: std::collections::HashSet<TrackId> = self
                            .queue
                            .entries()
                            .iter()
                            .map(|entry| entry.track.id.clone())
                            .collect();
                        seen.insert(seed_track_id.clone());
                        let mut appended = 0usize;
                        for mut track in tracks {
                            if !seen.insert(track.id.clone()) {
                                continue;
                            }
                            self.hydrate_track_rating(&mut track);
                            self.queue.push_back(track);
                            appended += 1;
                        }
                        if appended > 0 && self.queue.advance_next(false).is_some() {
                            self.persist_queue_async();
                            self.start_loading_current_track();
                        }
                    }
                    Err(err) => {
                        warn!(%seed_track_id, %err, "end-of-queue autoplay radio fetch failed");
                    }
                }
            }
            InternalMessage::PluginSecretQueried {
                plugin_id,
                key,
                configured,
                generation,
            } => {
                if self.is_current_secret_gen(&plugin_id, &key, generation) {
                    self.bus.publish_event(AppEvent::PluginSecretStatusChanged {
                        plugin_id,
                        key,
                        configured,
                    });
                }
            }
            InternalMessage::PluginSecretUpdated {
                plugin_id,
                key,
                configured,
                action,
                generation,
                result,
            } => match result {
                Ok(()) => {
                    self.plugin_manager
                        .notify_settings_changed(&plugin_id, &self.plugin_ctx);
                    if self.is_current_secret_gen(&plugin_id, &key, generation) {
                        self.bus.publish_event(AppEvent::PluginSecretStatusChanged {
                            plugin_id,
                            key,
                            configured,
                        });
                    }
                }
                Err(err) => {
                    self.bus.publish_event(AppEvent::Toast {
                        level: ToastLevel::Error,
                        message: format!("Failed to {action} secret: {err}"),
                    });
                    if self.is_current_secret_gen(&plugin_id, &key, generation)
                        && let Some(tx) = self.secret_tx.clone()
                    {
                        let secret_key = pear_plugins::plugin_secret_key(&plugin_id, &key);
                        let refresh_gen = self.next_secret_gen(&plugin_id, &key);
                        let _ = tx.send(SecretOp::Query {
                            plugin_id,
                            key,
                            secret_key,
                            generation: refresh_gen,
                        });
                    }
                }
            },
            InternalMessage::AuthStateResolved { state, toast } => {
                if self.active_browser_auth.is_none() {
                    if let Some(next_state) = state {
                        if !next_state.is_signed_in() {
                            self.library_sync_gen = self.library_sync_gen.wrapping_add(1);
                        }
                        if !next_state.is_signing_in() {
                            self.auth_fallback_state = next_state.clone();
                        }
                        self.auth_state = next_state.clone();
                        self.bus
                            .publish_event(AppEvent::AuthStateChanged(next_state));
                    } else if self.auth_state.is_signing_in() {
                        // A subsequent auth op or browser-cookie save failed after
                        // active_browser_auth was cleared: restore pre-sign-in state
                        // so the UI cannot remain wedged in SigningIn.
                        let restored =
                            Self::restore_fallback_state(self.auth_fallback_state.clone());
                        self.auth_state = restored.clone();
                        self.bus
                            .publish_event(AppEvent::AuthStateChanged(restored));
                    }
                }
                if let Some((level, message)) = toast {
                    self.bus.publish_event(AppEvent::Toast { level, message });
                }
            }
            InternalMessage::BrowserSignInStarted {
                generation,
                browser_name,
            } => {
                if generation != self.auth_generation || self.active_browser_auth.is_none() {
                    debug!(generation, "ignoring stale browser sign-in start event");
                    return;
                }
                let next_state = AuthState::SigningIn { browser_name };
                self.auth_state = next_state.clone();
                self.bus
                    .publish_event(AppEvent::AuthStateChanged(next_state));
            }
            InternalMessage::BrowserSignInCompleted { generation, result } => {
                if generation != self.auth_generation {
                    debug!(generation, "ignoring stale browser sign-in completion");
                    return;
                }
                let fallback_state = self
                    .active_browser_auth
                    .take()
                    .map_or(AuthState::SignedOut, |active| active.fallback_state);
                let restored_state = Self::restore_fallback_state(fallback_state);
                self.auth_fallback_state = restored_state.clone();
                match result {
                    Ok(outcome) => {
                        self.enqueue_auth_op(AuthOp::SaveBrowserCookies {
                            cookie_header: outcome.cookie_header,
                            browser_name: outcome.browser_name,
                        });
                    }
                    Err(BrowserAuthError::WindowClosed | BrowserAuthError::Cancelled) => {
                        self.auth_state = restored_state.clone();
                        self.bus
                            .publish_event(AppEvent::AuthStateChanged(restored_state));
                    }
                    Err(BrowserAuthError::NoBrowserFound) => {
                        self.auth_state = restored_state.clone();
                        self.bus
                            .publish_event(AppEvent::AuthStateChanged(restored_state));
                        self.bus.publish_event(AppEvent::Toast {
                            level: ToastLevel::Warning,
                            message: "No supported Chromium browser found. Try Import from Firefox or manual cookie sign-in under Advanced."
                                .to_owned(),
                        });
                    }
                    Err(BrowserAuthError::Timeout) => {
                        self.auth_state = restored_state.clone();
                        self.bus
                            .publish_event(AppEvent::AuthStateChanged(restored_state));
                        self.bus.publish_event(AppEvent::Toast {
                            level: ToastLevel::Warning,
                            message: "Browser sign-in timed out. Please try again.".to_owned(),
                        });
                    }
                    Err(err) => {
                        warn!(%err, "browser sign-in failed");
                        self.auth_state = restored_state.clone();
                        self.bus
                            .publish_event(AppEvent::AuthStateChanged(restored_state));
                        self.bus.publish_event(AppEvent::Toast {
                            level: ToastLevel::Error,
                            message: format!("Browser sign-in failed: {err}"),
                        });
                    }
                }
            }
            InternalMessage::LibrarySynced {
                generation,
                notify_toast,
                snapshot,
            } => {
                if generation != self.library_sync_gen {
                    debug!(generation, "ignoring stale library sync snapshot");
                    return;
                }
                for track in &snapshot.liked_tracks {
                    self.ratings_cache
                        .insert(track.id.clone(), LikeStatus::Like);
                }
                self.queue.hydrate_ratings(&self.ratings_cache);
                self.sync_snapshot_from_queue();
                self.publish_queue_and_state();
                self.bus.publish_event(AppEvent::LibrarySynced {
                    playlists: snapshot.playlists,
                    liked_tracks: snapshot.liked_tracks,
                    history: snapshot.history,
                    albums: snapshot.albums,
                    artists: snapshot.artists,
                    subscriptions: snapshot.subscriptions,
                });
                if notify_toast {
                    self.bus.publish_event(AppEvent::Toast {
                        level: ToastLevel::Success,
                        message: "YouTube Music library synced".to_owned(),
                    });
                }
            }
            InternalMessage::LibraryMutationDone {
                changed,
                refresh_remote,
                toast,
            } => {
                if changed {
                    self.bus.publish_event(AppEvent::LibraryChanged);
                }
                if refresh_remote {
                    self.spawn_library_sync(false);
                }
                if let Some((level, message)) = toast {
                    self.bus.publish_event(AppEvent::Toast { level, message });
                }
            }
            InternalMessage::ArtistSubscriptionDone {
                channel_id,
                subscribed,
                refresh_remote,
                toast,
            } => {
                self.bus.publish_event(AppEvent::ArtistSubscriptionChanged {
                    channel_id,
                    subscribed,
                });
                if refresh_remote {
                    self.spawn_library_sync(false);
                }
                if let Some((level, message)) = toast {
                    self.bus.publish_event(AppEvent::Toast { level, message });
                }
            }
            InternalMessage::LibraryItemSavedDone {
                item_id,
                saved,
                refresh_remote,
                toast,
            } => {
                self.bus.publish_event(AppEvent::LibraryItemSavedChanged { item_id, saved });
                if refresh_remote {
                    self.spawn_library_sync(false);
                }
                if let Some((level, message)) = toast {
                    self.bus.publish_event(AppEvent::Toast { level, message });
                }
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
                if !matches!(status, PlaybackStatus::Playing) {
                    self.reset_silence_skip();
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
                self.reset_silence_skip();
                let finished = self.snapshot.current_track.clone();
                if let Some(track) = finished.clone() {
                    let played_ms = self.snapshot.duration_ms.max(self.snapshot.position_ms);
                    self.record_history_async(track, played_ms);
                }
                if self.queue.advance_next(false).is_some() {
                    self.persist_queue_async();
                    self.start_loading_current_track();
                } else {
                    self.active_loaded_track = None;
                    self.snapshot.status = PlaybackStatus::Paused;
                    self.snapshot.position_ms = self.snapshot.duration_ms;
                    self.publish_state();

                    if !self.plugin_manager.is_enabled("disable-autoplay")
                        && let Some(seed_track) = finished
                    {
                        self.autoplay_generation = self.autoplay_generation.wrapping_add(1);
                        let generation = self.autoplay_generation;
                        let seed_track_id = seed_track.id;
                        let provider = Arc::clone(&self.deps.provider);
                        let tx = self.internal_tx.clone();
                        self.handle.spawn(async move {
                            let result = provider
                                .radio(&seed_track_id)
                                .await
                                .map_err(|err| err.to_string());
                            let _ = tx.send(InternalMessage::AutoplayRadioLoaded {
                                generation,
                                seed_track_id,
                                result,
                            });
                        });
                    }
                }
            }
            AudioEngineEvent::Error(msg) => {
                self.pending_load_track = None;
                self.active_loaded_track = None;
                let lower = msg.to_ascii_lowercase();
                let is_403 = lower.contains("http 403") || lower.contains("403 forbidden");
                let final_msg = if is_403 && !self.deps.provider.is_botguard_active() {
                    debug!(
                        raw_error = %msg,
                        "enriching HTTP 403 playback error with BotGuard hint"
                    );
                    "YouTube blocked the stream (HTTP 403). Place rustypipe-botguard next to pear-app or in PATH to enable PO Tokens.".to_owned()
                } else {
                    msg
                };
                self.report_error(final_msg);
            }
            AudioEngineEvent::CrossfadePrepareNext { remaining_ms }
            | AudioEngineEvent::GaplessPrepareNext { remaining_ms } => {
                let is_gapless = matches!(event, AudioEngineEvent::GaplessPrepareNext { .. });
                debug!(remaining_ms, is_gapless, "prepare-next signal received");
                if self.queue.repeat_mode() == RepeatMode::One {
                    return;
                }
                let Some(next_entry) = self.queue.peek_next() else {
                    return;
                };
                let next_track = next_entry.track.clone();
                let generation = self.crossfade_generation;
                let provider = Arc::clone(&self.deps.provider);
                let audio = self.deps.audio.clone();
                let stream_resolver: Arc<dyn StreamUrlResolver> = Arc::clone(&self.stream_resolver) as Arc<dyn StreamUrlResolver>;
                let tx = self.internal_tx.clone();
                let audio_quality = self.config.audio.audio_quality;

                self.handle.spawn(async move {
                    let resolved = match provider
                        .resolve_audio_stream(&next_track.id, audio_quality)
                        .await
                    {
                        Ok(r) => r,
                        Err(err) => {
                            warn!(
                                track_id = %next_track.id,
                                %err,
                                is_gapless,
                                "failed to resolve next track for preload"
                            );
                            return;
                        }
                    };
                    let effective_duration_ms = next_track.duration_ms.or(resolved.duration_ms);
                    let hint = DecodeHint::from_mime_type(resolved.mime_type.clone());
                    let source = AudioSource::HttpStream {
                        track_id: next_track.id.clone(),
                        resolved: resolved.into_audio_resolved(),
                        hint,
                        resolver: Some(stream_resolver),
                    };
                    match audio
                        .prepare_track(
                            source,
                            Some(next_track.id.clone()),
                            effective_duration_ms,
                        )
                        .await
                    {
                        Ok(prepared) => {
                            let msg = if is_gapless {
                                InternalMessage::GaplessPrepared {
                                    generation,
                                    track: Box::new(prepared),
                                }
                            } else {
                                InternalMessage::CrossfadePrepared {
                                    generation,
                                    track: Box::new(prepared),
                                }
                            };
                            let _ = tx.send(msg);
                        }
                        Err(AudioError::Cancelled) => {
                            debug!(
                                track_id = %next_track.id,
                                is_gapless,
                                "next track preparation cancelled"
                            );
                        }
                        Err(err) => {
                            warn!(
                                track_id = %next_track.id,
                                %err,
                                is_gapless,
                                "failed to prepare next track"
                            );
                        }
                    }
                });
            }
            AudioEngineEvent::CrossfadeCompleted {
                track_id,
                duration_ms,
            }
            | AudioEngineEvent::GaplessTransitioned {
                track_id,
                duration_ms,
            } => {
                self.reset_silence_skip();
                debug!(?track_id, duration_ms, "crossfade completed");
                if let (Some(completed_id), Some(next)) =
                    (track_id.as_ref(), self.queue.peek_next())
                    && completed_id == &next.track.id
                {
                    if let Some(finished) = self.snapshot.current_track.clone() {
                        let played_ms = self.snapshot.duration_ms.max(self.snapshot.position_ms);
                        self.record_history_async(finished, played_ms);
                    }
                    let Some(next_track) = self.queue.advance_next(false).map(|e| e.track.clone())
                    else {
                        self.start_loading_current_track();
                        return;
                    };
                    self.active_loaded_track = Some(next_track.id.clone());
                    self.pending_load_track = None;
                    self.snapshot.status = PlaybackStatus::Playing;
                    self.snapshot.position_ms = self.deps.audio.position_ms();
                    self.snapshot.duration_ms = if duration_ms > 0 {
                        duration_ms
                    } else {
                        next_track.duration_ms.unwrap_or(0)
                    };
                    self.snapshot.buffered.clear();
                    self.snapshot.sponsor_segments.clear();
                    self.snapshot.error_message = None;
                    self.sync_snapshot_from_queue();
                    self.persist_queue_async();
                    self.cache_track_metadata_and_cover(&next_track);
                    self.bus
                        .publish_event(AppEvent::TrackChanged(Some(next_track)));
                    self.publish_queue_and_state();
                } else {
                    self.start_loading_current_track();
                }
            }
            AudioEngineEvent::SilenceChanged(is_silent) => {
                let should_skip = is_silent
                    && self.plugin_manager.is_enabled("skip-silences")
                    && matches!(self.snapshot.status, PlaybackStatus::Playing);
                if should_skip {
                    if !self.silence_skip_active {
                        self.silence_skip_active = true;
                        self.apply_effective_playback_speed();
                        debug!(
                            effective_speed = self.effective_playback_speed(),
                            base_speed = self.snapshot.playback_speed,
                            "skip-silences accelerated playback during silence"
                        );
                    }
                } else if self.silence_skip_active {
                    self.reset_silence_skip();
                    debug!(
                        base_speed = self.snapshot.playback_speed,
                        "skip-silences restored base playback speed"
                    );
                }
            }
            AudioEngineEvent::OutputDeviceChanged { device_id, format } => {
                info!(?device_id, ?format, "audio output device changed");
            }
        }
    }

    fn report_error(&mut self, message: String) {
        self.reset_silence_skip();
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

const MAX_COOKIES_FILE_BYTES: u64 = 2 * 1024 * 1024;

fn looks_like_file_path(trimmed: &str) -> bool {
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.contains('\t') {
        return false;
    }
    if Path::new(trimmed).exists() {
        return true;
    }
    let has_path_sep = trimmed.contains('/') || trimmed.contains('\\');
    let has_txt_ext = trimmed.to_ascii_lowercase().ends_with(".txt");
    (has_path_sep || has_txt_ext) && !trimmed.contains('=')
}

fn strip_matching_quotes(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    }
}

fn read_cookies_file_bounded(path: &Path) -> Result<String, String> {
    use std::io::Read as _;

    let file = std::fs::File::open(path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            format!("cookies file not found: {}", path.display())
        } else {
            format!("failed to open cookies file: {err}")
        }
    })?;
    let meta = file
        .metadata()
        .map_err(|err| format!("failed to inspect cookies file: {err}"))?;
    if !meta.is_file() {
        return Err(format!("not a regular file: {}", path.display()));
    }
    if meta.len() > MAX_COOKIES_FILE_BYTES {
        return Err("cookies file exceeds 2 MiB limit".to_owned());
    }

    let mut buf = Vec::new();
    file.take(MAX_COOKIES_FILE_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|err| format!("failed to read cookies file: {err}"))?;
    if (buf.len() as u64) > MAX_COOKIES_FILE_BYTES {
        return Err("cookies file exceeds 2 MiB limit".to_owned());
    }
    String::from_utf8(buf).map_err(|_| "cookies file is not valid UTF-8".to_owned())
}

async fn run_auth_op(
    op: AuthOp,
    auth: &YtmAuthManager,
    rp: Option<&Arc<RustyPipeYtmProvider>>,
    actions: &Arc<dyn YtmActions>,
    external_auth: &Arc<dyn ExternalAuthDriver>,
    internal_tx: &flume::Sender<InternalMessage>,
) {
    let is_initialize = matches!(op, AuthOp::Initialize);
    let is_mutation = matches!(
        op,
        AuthOp::SaveCookieHeader(_)
            | AuthOp::ImportCookiesTxt(_)
            | AuthOp::SaveBrowserCookies { .. }
            | AuthOp::ImportFirefoxCookies { .. }
            | AuthOp::SignOut
    );
    let user_initiated = !is_initialize;
    type AuthOpOutcome = (Option<bool>, Option<(ToastLevel, String)>);
    let op_result: Result<AuthOpOutcome, String> = match op {
        AuthOp::Initialize | AuthOp::Refresh => Ok((None, None)),
        AuthOp::SaveCookieHeader(raw) => {
            let auth_c = auth.clone();
            tokio::task::spawn_blocking(move || auth_c.save_cookie_header(&raw))
                .await
                .map_err(|err| format!("auth worker failed: {err}"))
                .and_then(|res| res.map_err(|err| err.to_string()))
                .map(|_| {
                    (
                        Some(true),
                        Some((ToastLevel::Success, "Saved YouTube Music cookies".to_owned())),
                    )
                })
        }
        AuthOp::ImportCookiesTxt(raw) => {
            let auth_c = auth.clone();
            tokio::task::spawn_blocking(move || {
                let candidate = strip_matching_quotes(&raw);
                let content = if looks_like_file_path(candidate) {
                    read_cookies_file_bounded(Path::new(candidate))?
                } else {
                    raw
                };
                auth_c
                    .save_cookie_txt(&content)
                    .map_err(|err| err.to_string())
            })
            .await
            .map_err(|err| format!("auth worker failed: {err}"))
            .and_then(|res| res)
            .map(|_| {
                (
                    Some(true),
                    Some((ToastLevel::Success, "Imported cookies.txt".to_owned())),
                )
            })
        }
        AuthOp::SaveBrowserCookies {
            cookie_header,
            browser_name,
        } => {
            let auth_c = auth.clone();
            tokio::task::spawn_blocking(move || auth_c.save_cookie_header(&cookie_header))
                .await
                .map_err(|err| format!("auth worker failed: {err}"))
                .and_then(|res| res.map_err(|err| err.to_string()))
                .map(|_| {
                    (
                        Some(true),
                        Some((
                            ToastLevel::Success,
                            format!("Signed in to YouTube Music via {browser_name}"),
                        )),
                    )
                })
        }
        AuthOp::ImportFirefoxCookies { profile_path } => {
            enum FirefoxOpError {
                Warning(String),
                Error(String),
            }

            let driver = Arc::clone(external_auth);
            let auth_c = auth.clone();
            let import_res = tokio::task::spawn_blocking(move || {
                let outcome = driver.import_firefox_cookies(profile_path).map_err(|err| {
                    match err {
                        FirefoxCookiesError::NoProfileFound | FirefoxCookiesError::NotSignedIn => {
                            FirefoxOpError::Warning(err.to_string())
                        }
                        other => FirefoxOpError::Error(other.to_string()),
                    }
                })?;
                auth_c
                    .save_cookie_header(&outcome.cookie_header)
                    .map_err(|err| FirefoxOpError::Error(err.to_string()))?;
                Ok::<(String, String), FirefoxOpError>((outcome.browser, outcome.profile_name))
            })
            .await;

            match import_res {
                Ok(Ok((browser, profile_name))) => Ok((
                    Some(true),
                    Some((
                        ToastLevel::Success,
                        format!("Imported YouTube Music session from {browser} ({profile_name})"),
                    )),
                )),
                Ok(Err(FirefoxOpError::Warning(msg))) => {
                    let _ = internal_tx.send(InternalMessage::AuthStateResolved {
                        state: None,
                        toast: Some((ToastLevel::Warning, msg)),
                    });
                    return;
                }
                Ok(Err(FirefoxOpError::Error(msg))) => Err(msg),
                Err(err) => Err(format!("auth worker failed: {err}")),
            }
        }
        AuthOp::SignOut => {
            let auth_c = auth.clone();
            tokio::task::spawn_blocking(move || auth_c.sign_out())
                .await
                .map_err(|err| format!("auth worker failed: {err}"))
                .and_then(|res| res.map_err(|err| err.to_string()))
                .map(|()| {
                    (
                        Some(false),
                        Some((ToastLevel::Info, "Signed out of YouTube Music".to_owned())),
                    )
                })
        }
    };

    let (known_signed_in, mut toast) = match op_result {
        Ok(res) => res,
        Err(err) => {
            warn!(%err, "authentication operation failed");
            let _ = internal_tx.send(InternalMessage::AuthStateResolved {
                state: None,
                toast: Some((ToastLevel::Error, format!("Authentication failed: {err}"))),
            });
            return;
        }
    };

    let mut sync_failed = false;
    if !is_initialize
        && let Some(rp_provider) = rp
        && let Err(err) = auth.sync_rustypipe_session(rp_provider.inner_client()).await
    {
        warn!(%err, "failed to sync RustyPipe session with stored cookies");
        sync_failed = true;
    }

    let is_signed_in = match known_signed_in {
        Some(flag) => flag,
        None => {
            let auth_c = auth.clone();
            match tokio::task::spawn_blocking(move || auth_c.status()).await {
                Ok(Ok(status)) => status.is_signed_in(),
                Ok(Err(err)) => {
                    warn!(%err, "failed to read auth status from system keyring");
                    if user_initiated {
                        toast = Some((
                            ToastLevel::Error,
                            format!("Failed to read authentication status: {err}"),
                        ));
                    }
                    let _ = internal_tx.send(InternalMessage::AuthStateResolved {
                        state: None,
                        toast,
                    });
                    return;
                }
                Err(err) => {
                    warn!(%err, "auth status worker task failed");
                    if user_initiated {
                        toast = Some((
                            ToastLevel::Error,
                            format!("Failed to check authentication status: {err}"),
                        ));
                    }
                    let _ = internal_tx.send(InternalMessage::AuthStateResolved {
                        state: None,
                        toast,
                    });
                    return;
                }
            }
        }
    };

    let next_state = if is_signed_in {
        match actions.fetch_account_profile().await {
            Ok(profile) => {
                if sync_failed && user_initiated {
                    toast = Some((
                        ToastLevel::Warning,
                        if is_mutation {
                            "Cookies saved, but session sync with YouTube client failed".to_owned()
                        } else {
                            "Session sync with YouTube client failed".to_owned()
                        },
                    ));
                }
                AuthState::SignedIn(profile)
            }
            Err(YtmError::AuthRequired) => {
                warn!("stored YouTube Music session was rejected (HTTP 401/403)");
                if user_initiated {
                    toast = Some((
                        ToastLevel::Warning,
                        if is_mutation {
                            "Cookies saved, but YouTube Music rejected the session (expired or invalid)"
                                .to_owned()
                        } else {
                            "YouTube Music rejected the stored session (expired or invalid)"
                                .to_owned()
                        },
                    ));
                }
                AuthState::Expired
            }
            Err(err) => {
                debug!(%err, "unable to fetch YouTube Music account profile");
                if sync_failed && user_initiated {
                    toast = Some((
                        ToastLevel::Warning,
                        if is_mutation {
                            "Cookies saved, but session sync with YouTube client failed".to_owned()
                        } else {
                            "Session sync with YouTube client failed".to_owned()
                        },
                    ));
                }
                AuthState::SignedIn(None)
            }
        }
    } else {
        if sync_failed && user_initiated {
            toast = Some((
                ToastLevel::Warning,
                if is_mutation {
                    "Local credentials cleared, but active YouTube client session could not be cleared"
                        .to_owned()
                } else {
                    "Session sync with YouTube client failed".to_owned()
                },
            ));
        }
        AuthState::SignedOut
    };

    let _ = internal_tx.send(InternalMessage::AuthStateResolved {
        state: Some(next_state),
        toast,
    });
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
    let plugin_event_rx = bus.subscribe_events();
    let (internal_tx, internal_rx) = flume::unbounded();
    let bg_handle = handle.clone();

    handle.spawn(async move {
        let mut controller =
            AppController::new(bg_handle, bus, initial_config, deps, internal_tx);
        info!("app controller started");
        controller.initialize().await;

        let mut shutdown_done = false;
        loop {
            tokio::select! {
                res = cmd_rx.recv_async() => {
                    let Ok(command) = res else {
                        break;
                    };
                    if let AppCommand::Shutdown(ack) = command {
                        controller.sync_live_position();
                        controller.persist_queue_async();
                        controller
                            .plugin_manager
                            .disable_all(&controller.plugin_ctx);
                        let audio = controller.deps.audio.clone();
                        let _ = tokio::task::spawn_blocking(move || audio.shutdown()).await;
                        drop(controller.persist_tx.take());
                        if let Some(h) = controller.persist_handle.take() {
                            let _ = h.await;
                        }
                        drop(controller.secret_tx.take());
                        if let Some(h) = controller.secret_handle.take() {
                            let _ = h.await;
                        }
                        controller.auth_generation =
                            controller.auth_generation.wrapping_add(1);
                        if let Some(mut active) = controller.active_browser_auth.take() {
                            let _ = active.cancel_tx.send(true);
                            if tokio::time::timeout(
                                Duration::from_millis(1500),
                                &mut active.join_handle,
                            )
                            .await
                            .is_err()
                            {
                                active.join_handle.abort();
                            }
                        }
                        drop(controller.auth_tx.take());
                        if let Some(mut h) = controller.auth_handle.take()
                            && tokio::time::timeout(Duration::from_millis(800), &mut h)
                                .await
                                .is_err()
                        {
                            h.abort();
                        }
                        let _ = ack.send(());
                        shutdown_done = true;
                        break;
                    }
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
                res = plugin_event_rx.recv_async() => {
                    match res {
                        Ok(event) => {
                            controller
                                .plugin_manager
                                .dispatch_event(&event, &controller.plugin_ctx);
                        }
                        Err(err) => {
                            warn!(%err, "plugin event subscriber closed");
                            break;
                        }
                    }
                }
            }
        }

        if !shutdown_done {
            controller
                .plugin_manager
                .disable_all(&controller.plugin_ctx);
            let audio = controller.deps.audio.clone();
            let _ = tokio::task::spawn_blocking(move || audio.shutdown()).await;
            drop(controller.persist_tx.take());
            if let Some(h) = controller.persist_handle.take() {
                let _ = h.await;
            }
            drop(controller.secret_tx.take());
            if let Some(h) = controller.secret_handle.take() {
                let _ = h.await;
            }
            drop(controller.auth_tx.take());
            if let Some(h) = controller.auth_handle.take() {
                let _ = h.await;
            }
        }
        info!("app controller stopped");
    });
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    use std::sync::Mutex;

    use pear_core::{
        Album, AlbumId, AlbumSummary, Artist, ArtistId, ArtistSummary, BrowseSection,
        BufferedRange, Playlist, PlaylistId, PlaylistSummary, SearchFilter, SearchResults,
        SponsorCategory, SponsorSegment,
    };
    use pear_ytm::{AudioQuality, LibrarySnapshot, LyricsResult, MoodCategory, PlaylistPrivacy, YtmFuture};

    use super::*;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_test_dir(prefix: &str) -> PathBuf {
        let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("pear-app-{prefix}-{}-{seq}", std::process::id()))
    }

    #[derive(Clone)]
    enum MockLikeOutcome {
        Ok,
        AuthRequired,
        ClientError(String),
    }

    type ReportedPlaybacks = Arc<Mutex<Vec<(TrackId, String, f64, f64)>>>;

    struct MockYtmActions {
        outcome: MockLikeOutcome,
        calls: Arc<Mutex<Vec<(TrackId, LikeStatus)>>>,
        reported_playbacks: ReportedPlaybacks,
        report_notify: Arc<tokio::sync::Notify>,
        profile: Option<pear_core::UserProfile>,
    }

    impl MockYtmActions {
        fn new(outcome: MockLikeOutcome) -> Self {
            Self {
                outcome,
                calls: Arc::new(Mutex::new(Vec::new())),
                reported_playbacks: Arc::new(Mutex::new(Vec::new())),
                report_notify: Arc::new(tokio::sync::Notify::new()),
                profile: None,
            }
        }

        fn with_profile(mut self, profile: pear_core::UserProfile) -> Self {
            self.profile = Some(profile);
            self
        }
    }

    impl YtmActions for MockYtmActions {
        fn set_like_status<'a>(
            &'a self,
            track_id: &'a TrackId,
            status: LikeStatus,
        ) -> YtmFuture<'a, ()> {
            let track_id = track_id.clone();
            let outcome = self.outcome.clone();
            let calls = Arc::clone(&self.calls);
            Box::pin(async move {
                if let Ok(mut guard) = calls.lock() {
                    guard.push((track_id, status));
                }
                match outcome {
                    MockLikeOutcome::Ok => Ok(()),
                    MockLikeOutcome::AuthRequired => Err(YtmError::AuthRequired),
                    MockLikeOutcome::ClientError(msg) => Err(YtmError::Client(msg)),
                }
            })
        }

        fn create_playlist<'a>(
            &'a self,
            _title: &'a str,
            _description: &'a str,
            _privacy: PlaylistPrivacy,
            _track_ids: &'a [TrackId],
        ) -> YtmFuture<'a, PlaylistId> {
            Box::pin(async { Err(YtmError::AuthRequired) })
        }

        fn add_tracks_to_playlist<'a>(
            &'a self,
            _playlist_id: &'a PlaylistId,
            _track_ids: &'a [TrackId],
        ) -> YtmFuture<'a, ()> {
            Box::pin(async { Err(YtmError::AuthRequired) })
        }

        fn remove_track_from_playlist<'a>(
            &'a self,
            _playlist_id: &'a PlaylistId,
            _track_id: &'a TrackId,
            _set_video_id: &'a str,
        ) -> YtmFuture<'a, ()> {
            Box::pin(async { Err(YtmError::AuthRequired) })
        }

        fn delete_playlist<'a>(&'a self, _playlist_id: &'a PlaylistId) -> YtmFuture<'a, ()> {
            Box::pin(async { Err(YtmError::AuthRequired) })
        }

        fn edit_playlist<'a>(
            &'a self,
            _playlist_id: &'a PlaylistId,
            _title: &'a str,
            _description: Option<&'a str>,
            _privacy: Option<PlaylistPrivacy>,
        ) -> YtmFuture<'a, ()> {
            let outcome = self.outcome.clone();
            Box::pin(async move {
                match outcome {
                    MockLikeOutcome::Ok => Ok(()),
                    MockLikeOutcome::AuthRequired => Err(YtmError::AuthRequired),
                    MockLikeOutcome::ClientError(msg) => Err(YtmError::Client(msg)),
                }
            })
        }

        fn move_playlist_track<'a>(
            &'a self,
            _playlist_id: &'a PlaylistId,
            _set_video_id: &'a str,
            _successor_set_video_id: Option<&'a str>,
        ) -> YtmFuture<'a, ()> {
            let outcome = self.outcome.clone();
            Box::pin(async move {
                match outcome {
                    MockLikeOutcome::Ok => Ok(()),
                    MockLikeOutcome::AuthRequired => Err(YtmError::AuthRequired),
                    MockLikeOutcome::ClientError(msg) => Err(YtmError::Client(msg)),
                }
            })
        }

        fn set_subscription<'a>(
            &'a self,
            _channel_id: &'a ArtistId,
            _subscribed: bool,
        ) -> YtmFuture<'a, ()> {
            let outcome = self.outcome.clone();
            Box::pin(async move {
                match outcome {
                    MockLikeOutcome::Ok => Ok(()),
                    MockLikeOutcome::AuthRequired => Err(YtmError::AuthRequired),
                    MockLikeOutcome::ClientError(msg) => Err(YtmError::Client(msg)),
                }
            })
        }

        fn set_library_item_saved<'a>(
            &'a self,
            _playlist_id: &'a PlaylistId,
            _saved: bool,
        ) -> YtmFuture<'a, ()> {
            let outcome = self.outcome.clone();
            Box::pin(async move {
                match outcome {
                    MockLikeOutcome::Ok => Ok(()),
                    MockLikeOutcome::AuthRequired => Err(YtmError::AuthRequired),
                    MockLikeOutcome::ClientError(msg) => Err(YtmError::Client(msg)),
                }
            })
        }

        fn sync_liked_songs(&self) -> YtmFuture<'_, Vec<Track>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn sync_library_playlists(&self) -> YtmFuture<'_, Vec<PlaylistSummary>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn sync_history(&self) -> YtmFuture<'_, Vec<Track>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn sync_library_albums(&self) -> YtmFuture<'_, Vec<AlbumSummary>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn sync_library_artists(&self) -> YtmFuture<'_, Vec<ArtistSummary>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn sync_subscriptions(&self) -> YtmFuture<'_, Vec<ArtistSummary>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn sync_library(&self) -> YtmFuture<'_, LibrarySnapshot> {
            Box::pin(async { Ok(LibrarySnapshot::default()) })
        }

        fn fetch_account_profile(&self) -> YtmFuture<'_, Option<pear_core::UserProfile>> {
            let profile = self.profile.clone();
            let outcome = self.outcome.clone();
            Box::pin(async move {
                if matches!(outcome, MockLikeOutcome::AuthRequired) {
                    return Err(YtmError::AuthRequired);
                }
                Ok(profile)
            })
        }

        fn report_playback<'a>(
            &'a self,
            track_id: &'a TrackId,
            cpn: &'a str,
            duration_secs: f64,
            played_secs: f64,
        ) -> YtmFuture<'a, ()> {
            let track_id = track_id.clone();
            let cpn = cpn.to_owned();
            let reported = Arc::clone(&self.reported_playbacks);
            let notify = Arc::clone(&self.report_notify);
            Box::pin(async move {
                if let Ok(mut guard) = reported.lock() {
                    guard.push((track_id, cpn, duration_secs, played_secs));
                }
                notify.notify_one();
                Ok(())
            })
        }
    }

    struct StubYtmProvider {
        radio_tracks: Vec<Track>,
        resolve_calls: Arc<AtomicUsize>,
        resolved_qualities: Arc<Mutex<Vec<AudioQuality>>>,
        resolve_delay: Option<Duration>,
        botguard_active: bool,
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
            quality: AudioQuality,
        ) -> YtmFuture<'a, ResolvedAudioStream> {
            let calls = Arc::clone(&self.resolve_calls);
            let qualities = Arc::clone(&self.resolved_qualities);
            let delay = self.resolve_delay;
            Box::pin(async move {
                calls.fetch_add(1, Ordering::AcqRel);
                if let Ok(mut guard) = qualities.lock() {
                    guard.push(quality);
                }
                if let Some(d) = delay {
                    tokio::time::sleep(d).await;
                }
                Err(YtmError::NoAudioStream)
            })
        }
        fn is_botguard_active(&self) -> bool {
            self.botguard_active
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn make_test_deps_full(
        bus: &EventBus,
        handle: &Handle,
        root: &Path,
        radio_tracks: Vec<Track>,
        resolve_calls: Arc<AtomicUsize>,
        resolve_delay: Option<Duration>,
        ytm_actions: Arc<dyn YtmActions>,
        db: StorageDb,
    ) -> anyhow::Result<(ControllerDeps, StorageDb, ConfigStore)> {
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
        let secrets = SecretVault::in_memory();
        let auth = YtmAuthManager::new(secrets.clone(), http_client.clone());
        let deps = ControllerDeps {
            provider: Arc::new(StubYtmProvider {
                radio_tracks,
                resolve_calls,
                resolved_qualities: Arc::new(Mutex::new(Vec::new())),
                resolve_delay,
                botguard_active: false,
            }),
            rustypipe_provider: None,
            auth,
            ytm_actions,
            external_auth: Arc::new(SystemExternalAuthDriver),
            db: db.clone(),
            config_store: config_store.clone(),
            cover_cache,
            secrets,
            http_client,
            audio,
            lyrics_store: new_shared_lyrics_store(),
        };
        Ok((deps, db, config_store))
    }

    fn make_test_deps_with(
        bus: &EventBus,
        handle: &Handle,
        root: &Path,
        radio_tracks: Vec<Track>,
        resolve_delay: Option<Duration>,
        ytm_actions: Arc<dyn YtmActions>,
        db: StorageDb,
    ) -> anyhow::Result<(ControllerDeps, StorageDb, ConfigStore)> {
        make_test_deps_full(
            bus,
            handle,
            root,
            radio_tracks,
            Arc::new(AtomicUsize::new(0)),
            resolve_delay,
            ytm_actions,
            db,
        )
    }

    fn make_test_deps_with_counter(
        bus: &EventBus,
        handle: &Handle,
        root: &Path,
        radio_tracks: Vec<Track>,
        resolve_calls: Arc<AtomicUsize>,
    ) -> anyhow::Result<(ControllerDeps, StorageDb, ConfigStore)> {
        let db = StorageDb::open_in_memory()?;
        make_test_deps_full(
            bus,
            handle,
            root,
            radio_tracks,
            resolve_calls,
            None,
            Arc::new(MockYtmActions::new(MockLikeOutcome::Ok)),
            db,
        )
    }

    fn make_test_deps(
        bus: &EventBus,
        handle: &Handle,
        root: &Path,
        radio_tracks: Vec<Track>,
    ) -> anyhow::Result<(ControllerDeps, StorageDb, ConfigStore)> {
        let db = StorageDb::open_in_memory()?;
        make_test_deps_full(
            bus,
            handle,
            root,
            radio_tracks,
            Arc::new(AtomicUsize::new(0)),
            None,
            Arc::new(MockYtmActions::new(MockLikeOutcome::Ok)),
            db,
        )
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

    struct FailingSecretStore;

    impl pear_storage::SecretStore for FailingSecretStore {
        fn set_secret(&self, _key: &str, _value: &str) -> pear_storage::StorageResult<()> {
            Err(pear_storage::StorageError::Keyring("keyring unavailable".to_owned()))
        }

        fn get_secret(&self, _key: &str) -> pear_storage::StorageResult<Option<String>> {
            Ok(None)
        }

        fn delete_secret(&self, _key: &str) -> pear_storage::StorageResult<()> {
            Ok(())
        }
    }

    #[test]
    fn migrate_plaintext_plugin_secrets_moves_secret_and_preserves_on_keyring_error() -> anyhow::Result<()> {
        let root = temp_test_dir("secret-migration");
        let config_store = ConfigStore::new(root.join("config.toml"));

        let mut cfg = AppConfig::default();
        cfg.plugins.settings.insert(
            "scrobbler".to_owned(),
            serde_json::json!({
                "lastfm_api_key": "pub-key",
                "lastfm_api_secret": "keep-me-safe"
            }),
        );
        config_store.save(&cfg)?;

        // When the keyring fails, the plaintext key must remain in config and on disk.
        let failing_vault = SecretVault::with_store(Arc::new(FailingSecretStore));
        migrate_plaintext_plugin_secrets(&mut cfg, &failing_vault, &config_store);
        let persisted_after_err = config_store.load_or_default()?;
        assert_eq!(
            persisted_after_err.plugins.settings["scrobbler"]["lastfm_api_secret"],
            serde_json::json!("keep-me-safe")
        );

        // When the keyring succeeds, the secret moves to SecretVault and is removed from config.toml.
        let ok_vault = SecretVault::in_memory();
        migrate_plaintext_plugin_secrets(&mut cfg, &ok_vault, &config_store);
        assert_eq!(
            ok_vault.get(&plugin_secret_key("scrobbler", "lastfm_api_secret"))?.as_deref(),
            Some("keep-me-safe")
        );
        let persisted_after_ok = config_store.load_or_default()?;
        let scrobbler_obj = persisted_after_ok
            .plugins
            .settings
            .get("scrobbler")
            .and_then(serde_json::Value::as_object);
        assert!(scrobbler_obj.is_some());
        if let Some(obj) = scrobbler_obj {
            assert_eq!(obj.get("lastfm_api_key"), Some(&serde_json::json!("pub-key")));
            assert!(!obj.contains_key("lastfm_api_secret"));
        }

        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn controller_hydrates_ratings_cache_on_startup_and_enqueue() -> anyhow::Result<()> {
        let root = temp_test_dir("ratings-hydrate");
        let (bus, cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let handle = Handle::current();

        let db = StorageDb::open_in_memory()?;
        let t1 = Track::new(TrackId::new("liked_1"), "Liked One");
        let t2 = Track::new(TrackId::new("disliked_2"), "Disliked Two");
        db.set_track_rating(&t1, LikeStatus::Like)?;
        db.set_track_rating(&t2, LikeStatus::Dislike)?;

        // Save queue with Indifferent ratings to confirm initialize() hydrates from ratings_cache.
        let mut saved_q = PlaybackQueue::new();
        saved_q.replace_with(vec![t1.clone()], 0)?;
        db.save_queue(&saved_q, 12_000)?;

        let (deps, _db, _cfg) = make_test_deps_with(
            &bus,
            &handle,
            &root,
            Vec::new(),
            None,
            Arc::new(MockYtmActions::new(MockLikeOutcome::Ok)),
            db,
        )?;
        spawn_app_controller(&handle, bus.clone(), cmd_rx, AppConfig::default(), deps);

        let mut saw_hydrated_startup = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(AppEvent::QueueChanged { entries, .. })) =
                tokio::time::timeout(Duration::from_millis(200), events.recv_async()).await
                && entries.len() == 1
                && entries[0].track.like_status == LikeStatus::Like
            {
                saw_hydrated_startup = true;
                break;
            }
        }
        assert!(saw_hydrated_startup);

        // EnqueueBack hydrates newly added tracks from ratings_cache in O(1).
        bus.send_command(AppCommand::EnqueueBack(t2))?;
        let mut saw_hydrated_enqueue = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(AppEvent::QueueChanged { entries, .. })) =
                tokio::time::timeout(Duration::from_millis(200), events.recv_async()).await
                && entries.len() == 2
                && entries[1].track.like_status == LikeStatus::Dislike
            {
                saw_hydrated_enqueue = true;
                break;
            }
        }
        assert!(saw_hydrated_enqueue);

        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn controller_set_like_status_persists_and_handles_auth_required_silently()
    -> anyhow::Result<()> {
        let root = temp_test_dir("set-like-auth");
        let (bus, cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let handle = Handle::current();

        let db = StorageDb::open_in_memory()?;
        let t1 = Track::new(TrackId::new("sync_1"), "Sync Song");
        let mut saved_q = PlaybackQueue::new();
        saved_q.replace_with(vec![t1.clone()], 0)?;
        db.save_queue(&saved_q, 0)?;

        let mock_actions = Arc::new(MockYtmActions::new(MockLikeOutcome::AuthRequired));
        let recorded_calls = Arc::clone(&mock_actions.calls);

        let (deps, db, _cfg) = make_test_deps_with(
            &bus,
            &handle,
            &root,
            Vec::new(),
            None,
            mock_actions,
            db,
        )?;
        spawn_app_controller(&handle, bus.clone(), cmd_rx, AppConfig::default(), deps);

        // Wait for initial queue restore before issuing SetLikeStatus.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(AppEvent::PlayerStateChanged(snap))) =
                tokio::time::timeout(Duration::from_millis(200), events.recv_async()).await
                && snap.current_track.as_ref().is_some_and(|t| t.id == t1.id)
            {
                break;
            }
        }

        bus.send_command(AppCommand::SetLikeStatus {
            track_id: t1.id.clone(),
            status: LikeStatus::Like,
        })?;

        let mut saw_liked_state = false;
        let mut saw_error_or_warn_toast = false;
        let deadline = tokio::time::Instant::now() + Duration::from_millis(400);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(80), events.recv_async()).await {
                Ok(Ok(AppEvent::PlayerStateChanged(snap))) => {
                    if snap
                        .current_track
                        .as_ref()
                        .is_some_and(|t| t.id == t1.id && t.like_status == LikeStatus::Like)
                    {
                        saw_liked_state = true;
                    }
                }
                Ok(Ok(AppEvent::Toast { level, .. })) => {
                    if matches!(level, ToastLevel::Error | ToastLevel::Warning) {
                        saw_error_or_warn_toast = true;
                    }
                }
                _ => {}
            }
        }

        assert!(saw_liked_state);
        assert!(
            !saw_error_or_warn_toast,
            "AuthRequired must not emit an Error or Warning toast"
        );

        let calls = recorded_calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(calls.as_slice(), &[(t1.id.clone(), LikeStatus::Like)]);

        let liked = db.list_tracks_by_rating(LikeStatus::Like)?;
        assert_eq!(liked.len(), 1);
        assert_eq!(liked[0].id, t1.id);

        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn controller_invalidate_crossfade_and_prepare_next_guards() -> anyhow::Result<()> {
        let root = temp_test_dir("cf-guards");
        let (bus, _cmd_rx) = EventBus::new();
        let handle = Handle::current();
        let resolve_calls = Arc::new(AtomicUsize::new(0));
        let (deps, _db, _store) = make_test_deps_with_counter(
            &bus,
            &handle,
            &root,
            Vec::new(),
            Arc::clone(&resolve_calls),
        )?;
        let (internal_tx, _internal_rx) = flume::unbounded();
        let mut ctrl = AppController::new(handle, bus, AppConfig::default(), deps, internal_tx);

        let t1 = Track::new(TrackId::new("t1"), "Track 1");
        let t2 = Track::new(TrackId::new("t2"), "Track 2");
        ctrl.queue.replace_with(vec![t1.clone()], 0)?;
        ctrl.sync_snapshot_from_queue();

        // Single-track queue with RepeatMode::Off -> peek_next() is None, must not resolve.
        ctrl.handle_audio_event(AudioEngineEvent::CrossfadePrepareNext { remaining_ms: 4_000 });
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(resolve_calls.load(Ordering::Acquire), 0);

        // Two-track queue with RepeatMode::One -> must not resolve for crossfade.
        ctrl.queue.replace_with(vec![t1, t2], 0)?;
        let gen_before = ctrl.crossfade_generation;
        ctrl.handle_command(AppCommand::SetRepeatMode(RepeatMode::One));
        assert!(ctrl.crossfade_generation > gen_before);
        ctrl.handle_audio_event(AudioEngineEvent::CrossfadePrepareNext { remaining_ms: 4_000 });
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(resolve_calls.load(Ordering::Acquire), 0);

        // Queue/mode/position mutations must increment crossfade_generation.
        let before_mutations = ctrl.crossfade_generation;
        ctrl.handle_command(AppCommand::ToggleShuffle);
        ctrl.handle_command(AppCommand::CycleRepeatMode);
        ctrl.handle_command(AppCommand::EnqueueBack(Track::new(TrackId::new("t3"), "Track 3")));
        ctrl.handle_command(AppCommand::EnqueueNext(Track::new(TrackId::new("t4"), "Track 4")));
        ctrl.handle_command(AppCommand::MoveQueueEntry { from: 1, to: 2 });
        ctrl.handle_command(AppCommand::SeekTo { position_ms: 1_000 });
        assert_eq!(ctrl.crossfade_generation, before_mutations + 6);

        ctrl.deps.audio.shutdown();
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn controller_set_like_status_emits_warning_toast_on_remote_error() -> anyhow::Result<()>
    {
        let root = temp_test_dir("set-like-warn");
        let (bus, cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let handle = Handle::current();

        let db = StorageDb::open_in_memory()?;
        let t1 = Track::new(TrackId::new("sync_err_1"), "Sync Error Song");
        let mut saved_q = PlaybackQueue::new();
        saved_q.replace_with(vec![t1.clone()], 0)?;
        db.save_queue(&saved_q, 0)?;

        let mock_actions = Arc::new(MockYtmActions::new(MockLikeOutcome::ClientError(
            "network down".to_owned(),
        )));
        let (deps, _db, _cfg) = make_test_deps_with(
            &bus,
            &handle,
            &root,
            Vec::new(),
            None,
            mock_actions,
            db,
        )?;
        spawn_app_controller(&handle, bus.clone(), cmd_rx, AppConfig::default(), deps);

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(AppEvent::PlayerStateChanged(snap))) =
                tokio::time::timeout(Duration::from_millis(200), events.recv_async()).await
                && snap.current_track.as_ref().is_some_and(|t| t.id == t1.id)
            {
                break;
            }
        }

        bus.send_command(AppCommand::SetLikeStatus {
            track_id: t1.id.clone(),
            status: LikeStatus::Like,
        })?;

        let mut saw_warning_toast = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(AppEvent::Toast { level, .. })) =
                tokio::time::timeout(Duration::from_millis(200), events.recv_async()).await
                && level == ToastLevel::Warning
            {
                saw_warning_toast = true;
                break;
            }
        }
        assert!(saw_warning_toast);

        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn controller_crossfade_completed_matching_and_mismatched_track_id() -> anyhow::Result<()> {
        let root = temp_test_dir("cf-completed");
        let (bus, _cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let handle = Handle::current();
        let (deps, db, _store) = make_test_deps(&bus, &handle, &root, Vec::new())?;
        let (internal_tx, _internal_rx) = flume::unbounded();
        let mut ctrl = AppController::new(handle, bus, AppConfig::default(), deps, internal_tx);

        let mut t1 = Track::new(TrackId::new("t1"), "Track 1");
        t1.duration_ms = Some(120_000);
        let mut t2 = Track::new(TrackId::new("t2"), "Track 2");
        t2.duration_ms = Some(150_000);
        let mut t3 = Track::new(TrackId::new("t3"), "Track 3");
        t3.duration_ms = Some(180_000);

        ctrl.queue.replace_with(vec![t1.clone(), t2.clone(), t3], 0)?;
        ctrl.active_loaded_track = Some(t1.id.clone());
        ctrl.snapshot.status = PlaybackStatus::Playing;
        ctrl.snapshot.position_ms = 115_000;
        ctrl.snapshot.duration_ms = 120_000;
        ctrl.snapshot.buffered.push(BufferedRange {
            start_ms: 0,
            end_ms: 120_000,
        });
        ctrl.snapshot.sponsor_segments.push(SponsorSegment {
            start_ms: 0,
            end_ms: 5_000,
            category: SponsorCategory::Intro,
        });
        ctrl.sync_snapshot_from_queue();

        let load_gen_before = ctrl.load_generation;

        // Matching track_id ("t2") advances queue in place without calling start_loading_current_track.
        ctrl.handle_audio_event(AudioEngineEvent::CrossfadeCompleted {
            track_id: Some(t2.id.clone()),
            duration_ms: 150_000,
        });

        assert_eq!(ctrl.load_generation, load_gen_before);
        assert_eq!(ctrl.queue.current_index(), Some(1));
        assert_eq!(ctrl.active_loaded_track, Some(t2.id.clone()));
        assert_eq!(ctrl.snapshot.status, PlaybackStatus::Playing);
        assert!(ctrl.snapshot.buffered.is_empty());
        assert!(ctrl.snapshot.sponsor_segments.is_empty());

        let mut saw_track_changed = false;
        let mut saw_queue_changed = false;
        while let Ok(ev) = events.try_recv() {
            match ev {
                AppEvent::TrackChanged(Some(tr)) if tr.id == t2.id => saw_track_changed = true,
                AppEvent::QueueChanged {
                    current_index: Some(1),
                    ..
                } => saw_queue_changed = true,
                _ => {}
            }
        }
        assert!(saw_track_changed, "expected TrackChanged(Some(t2))");
        assert!(saw_queue_changed, "expected QueueChanged at index 1");

        // History for previous track and updated queue should be persisted.
        tokio::time::sleep(Duration::from_millis(80)).await;
        let history = db.recent_history(10)?;
        assert!(history.iter().any(|h| h.track.id == t1.id));

        // Mismatched track_id must fall back to start_loading_current_track().
        let load_gen_before_mismatch = ctrl.load_generation;
        ctrl.handle_audio_event(AudioEngineEvent::CrossfadeCompleted {
            track_id: Some(TrackId::new("wrong-id")),
            duration_ms: 99_000,
        });
        assert_eq!(ctrl.load_generation, load_gen_before_mismatch + 1);
        assert_eq!(ctrl.snapshot.status, PlaybackStatus::Buffering);

        ctrl.deps.audio.shutdown();
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn controller_remove_queue_index_resets_paused_and_advances_buffering()
    -> anyhow::Result<()> {
        let root = temp_test_dir("remove-queue-idx");
        let (bus, cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let handle = Handle::current();

        let db = StorageDb::open_in_memory()?;
        let t1 = Track::new(TrackId::new("rm_1"), "Track One");
        let t2 = Track::new(TrackId::new("rm_2"), "Track Two");
        let t3 = Track::new(TrackId::new("rm_3"), "Track Three");
        let mut saved_q = PlaybackQueue::new();
        saved_q.replace_with(vec![t1.clone(), t2.clone(), t3.clone()], 0)?;
        db.save_queue(&saved_q, 42_000)?;

        let (deps, _db, _cfg) = make_test_deps_with(
            &bus,
            &handle,
            &root,
            Vec::new(),
            Some(Duration::from_millis(200)),
            Arc::new(MockYtmActions::new(MockLikeOutcome::Ok)),
            db,
        )?;
        spawn_app_controller(&handle, bus.clone(), cmd_rx, AppConfig::default(), deps);

        // Wait for initial Paused state at position 42_000 on rm_1.
        let mut saw_initial_paused = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(AppEvent::PlayerStateChanged(snap))) =
                tokio::time::timeout(Duration::from_millis(200), events.recv_async()).await
                && snap.status == PlaybackStatus::Paused
                && snap.position_ms == 42_000
            {
                saw_initial_paused = true;
                break;
            }
        }
        assert!(saw_initial_paused);

        // Remove current track while Paused: resets position_ms to 0 and shifts to rm_2 without playing.
        bus.send_command(AppCommand::RemoveQueueIndex(0))?;
        let mut saw_paused_reset = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(AppEvent::PlayerStateChanged(snap))) =
                tokio::time::timeout(Duration::from_millis(200), events.recv_async()).await
                && snap.current_track.as_ref().is_some_and(|t| t.id == t2.id)
                && snap.position_ms == 0
                && !matches!(snap.status, PlaybackStatus::Playing | PlaybackStatus::Buffering)
            {
                saw_paused_reset = true;
                break;
            }
        }
        assert!(saw_paused_reset);

        // Start loading rm_2 (enters Buffering for 200ms), then remove index 0 while Buffering.
        bus.send_command(AppCommand::Play)?;
        let mut saw_buffering_t2 = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(AppEvent::PlayerStateChanged(snap))) =
                tokio::time::timeout(Duration::from_millis(200), events.recv_async()).await
                && snap.status == PlaybackStatus::Buffering
                && snap.current_track.as_ref().is_some_and(|t| t.id == t2.id)
            {
                saw_buffering_t2 = true;
                break;
            }
        }
        assert!(saw_buffering_t2);

        bus.send_command(AppCommand::RemoveQueueIndex(0))?;
        let mut saw_buffering_t3 = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(AppEvent::PlayerStateChanged(snap))) =
                tokio::time::timeout(Duration::from_millis(200), events.recv_async()).await
                && snap.status == PlaybackStatus::Buffering
                && snap.current_track.as_ref().is_some_and(|t| t.id == t3.id)
            {
                saw_buffering_t3 = true;
                break;
            }
        }
        assert!(saw_buffering_t3);

        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn controller_shutdown_flushes_queue_and_acknowledges() -> anyhow::Result<()> {
        let root = temp_test_dir("shutdown");
        let (bus, cmd_rx) = EventBus::new();
        let handle = Handle::current();
        let (deps, db, _config_store) = make_test_deps(&bus, &handle, &root, Vec::new())?;

        spawn_app_controller(&handle, bus.clone(), cmd_rx, AppConfig::default(), deps);

        let mut track = Track::new(TrackId::new("shut_01"), "Shutdown Track");
        track.duration_ms = Some(210_000);
        bus.send_command(AppCommand::EnqueueBack(track.clone()))?;
        bus.send_command(AppCommand::SeekTo {
            position_ms: 42_000,
        })?;

        let (ack_tx, ack_rx) = flume::bounded(1);
        bus.send_command(AppCommand::Shutdown(ack_tx))?;

        let ack = tokio::time::timeout(Duration::from_secs(3), ack_rx.recv_async()).await?;
        assert!(ack.is_ok(), "shutdown should send acknowledgement");

        let saved = db.load_queue()?;
        assert!(
            saved.is_some_and(|s| s.queue.len() == 1 && s.position_ms == 42_000),
            "shutdown must drain persist_rx and persist queue with latest position"
        );

        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn controller_enriches_http_403_only_when_botguard_inactive() -> anyhow::Result<()> {
        let root_inactive = temp_test_dir("http-403-inactive");
        let (bus_inactive, _cmd_rx_a) = EventBus::new();
        let events_inactive = bus_inactive.subscribe_events();
        let handle = Handle::current();
        let (deps_inactive, _db_a, _store_a) =
            make_test_deps(&bus_inactive, &handle, &root_inactive, Vec::new())?;
        let (tx_a, _rx_a) = flume::unbounded();
        let mut ctrl_inactive = AppController::new(
            handle.clone(),
            bus_inactive,
            AppConfig::default(),
            deps_inactive,
            tx_a,
        );

        let raw_403 = "network error: HTTP 403 Forbidden from googlevideo".to_owned();
        ctrl_inactive.handle_audio_event(AudioEngineEvent::Error(raw_403.clone()));

        let mut inactive_toasts = Vec::new();
        while let Ok(ev) = events_inactive.try_recv() {
            if let AppEvent::Toast { level, message } = ev {
                inactive_toasts.push((level, message));
            }
        }
        assert_eq!(inactive_toasts.len(), 1);
        assert_eq!(inactive_toasts[0].0, ToastLevel::Error);
        assert_eq!(
            inactive_toasts[0].1,
            "YouTube blocked the stream (HTTP 403). Place rustypipe-botguard next to pear-app or in PATH to enable PO Tokens."
        );
        ctrl_inactive.deps.audio.shutdown();
        let _ = std::fs::remove_dir_all(&root_inactive);

        let root_active = temp_test_dir("http-403-active");
        let (bus_active, _cmd_rx_b) = EventBus::new();
        let events_active = bus_active.subscribe_events();
        let (mut deps_active, _db_b, _store_b) =
            make_test_deps(&bus_active, &handle, &root_active, Vec::new())?;
        deps_active.provider = Arc::new(StubYtmProvider {
            radio_tracks: Vec::new(),
            resolve_calls: Arc::new(AtomicUsize::new(0)),
            resolved_qualities: Arc::new(Mutex::new(Vec::new())),
            resolve_delay: None,
            botguard_active: true,
        });
        let (tx_b, _rx_b) = flume::unbounded();
        let mut ctrl_active =
            AppController::new(handle, bus_active, AppConfig::default(), deps_active, tx_b);

        ctrl_active.handle_audio_event(AudioEngineEvent::Error(raw_403.clone()));

        let mut active_toasts = Vec::new();
        while let Ok(ev) = events_active.try_recv() {
            if let AppEvent::Toast { level, message } = ev {
                active_toasts.push((level, message));
            }
        }
        assert_eq!(active_toasts.len(), 1);
        assert_eq!(active_toasts[0].0, ToastLevel::Error);
        assert_eq!(active_toasts[0].1, raw_403);
        ctrl_active.deps.audio.shutdown();
        let _ = std::fs::remove_dir_all(&root_active);

        Ok(())
    }

    #[tokio::test]
    async fn update_plugin_setting_syncs_equalizer_and_emits_plugins_state_changed()
    -> anyhow::Result<()> {
        let root = temp_test_dir("eq-setting");
        let (bus, _cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let handle = Handle::current();
        let (deps, _db, _store) = make_test_deps(&bus, &handle, &root, Vec::new())?;
        let (tx, _rx) = flume::unbounded();
        let mut ctrl = AppController::new(handle, bus, AppConfig::default(), deps, tx);

        ctrl.handle_command(AppCommand::UpdatePluginSetting {
            plugin_id: "equalizer".to_owned(),
            key: "preset".to_owned(),
            value: serde_json::json!("BassBoost"),
        });

        let mut emitted_plugins = None;
        while let Ok(ev) = events.try_recv() {
            if let AppEvent::PluginsStateChanged(cfg) = ev {
                emitted_plugins = Some(cfg);
            }
        }
        let plugins_cfg = emitted_plugins.ok_or_else(|| anyhow::anyhow!("missing PluginsStateChanged"))?;
        let eq_settings = plugins_cfg
            .settings
            .get("equalizer")
            .ok_or_else(|| anyhow::anyhow!("missing equalizer settings"))?;
        assert_eq!(
            eq_settings.get("preset"),
            Some(&serde_json::json!("BassBoost"))
        );
        let expected_b0 = f64::from(pear_audio::EqualizerPreset::BassBoost.gains_db()[0]);
        assert_eq!(
            eq_settings.get("band_0"),
            Some(&serde_json::json!(expected_b0))
        );

        ctrl.deps.audio.shutdown();
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn request_download_emits_download_event() -> anyhow::Result<()> {
        let root = temp_test_dir("req-download");
        let (bus, _cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let handle = Handle::current();
        let (deps, _db, _store) = make_test_deps(&bus, &handle, &root, Vec::new())?;
        let (tx, _rx) = flume::unbounded();
        let mut ctrl = AppController::new(handle, bus, AppConfig::default(), deps, tx);

        let track = Track::new(TrackId::new("dl-1"), "Download Me");
        ctrl.handle_command(AppCommand::RequestDownload(track));

        let mut saw_download = false;
        while let Ok(ev) = events.try_recv() {
            if let AppEvent::DownloadTrackRequested(t) = ev
                && t.id.as_str() == "dl-1"
            {
                saw_download = true;
            }
        }
        assert!(saw_download, "RequestDownload must emit DownloadTrackRequested");

        ctrl.deps.audio.shutdown();
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn secret_commands_serialize_save_query_clear_and_ignore_empty() -> anyhow::Result<()> {
        let root = temp_test_dir("secret-cmds");
        let (bus, _cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let handle = Handle::current();
        let (deps, _db, _store) = make_test_deps(&bus, &handle, &root, Vec::new())?;
        let secrets = deps.secrets.clone();
        let (tx, rx) = flume::unbounded();
        let mut ctrl = AppController::new(handle, bus, AppConfig::default(), deps, tx);

        // Empty save must be a no-op.
        ctrl.handle_command(AppCommand::SavePluginSecret {
            plugin_id: "scrobbler".to_owned(),
            key: "listenbrainz_token".to_owned(),
            value: String::new(),
        });
        assert!(rx.try_recv().is_err(), "empty secret save must be ignored");

        // Save -> Query -> Clear in strict FIFO order on the blocking worker.
        ctrl.handle_command(AppCommand::SavePluginSecret {
            plugin_id: "scrobbler".to_owned(),
            key: "listenbrainz_token".to_owned(),
            value: "lb-secret-123".to_owned(),
        });
        let msg1 = rx.recv_async().await?;
        ctrl.handle_internal(msg1);
        assert_eq!(
            secrets.get(&plugin_secret_key("scrobbler", "listenbrainz_token"))?.as_deref(),
            Some("lb-secret-123")
        );

        ctrl.handle_command(AppCommand::QueryPluginSecretStatus {
            plugin_id: "scrobbler".to_owned(),
            key: "listenbrainz_token".to_owned(),
        });
        let msg2 = rx.recv_async().await?;
        ctrl.handle_internal(msg2);

        ctrl.handle_command(AppCommand::ClearPluginSecret {
            plugin_id: "scrobbler".to_owned(),
            key: "listenbrainz_token".to_owned(),
        });
        let msg3 = rx.recv_async().await?;
        ctrl.handle_internal(msg3);
        assert_eq!(secrets.get(&plugin_secret_key("scrobbler", "listenbrainz_token"))?, None);

        // Simulated keyring error must emit Error Toast.
        ctrl.handle_internal(InternalMessage::PluginSecretUpdated {
            plugin_id: "scrobbler".to_owned(),
            key: "listenbrainz_token".to_owned(),
            configured: true,
            action: "save",
            generation: 999,
            result: Err("keyring locked".to_owned()),
        });

        let mut statuses = Vec::new();
        let mut saw_err_toast = false;
        while let Ok(ev) = events.try_recv() {
            match ev {
                AppEvent::PluginSecretStatusChanged {
                    plugin_id,
                    key,
                    configured,
                } if plugin_id == "scrobbler" && key == "listenbrainz_token" => {
                    statuses.push(configured);
                }
                AppEvent::Toast {
                    level: ToastLevel::Error,
                    message,
                } if message.contains("keyring locked") => {
                    saw_err_toast = true;
                }
                _ => {}
            }
        }
        assert_eq!(statuses, vec![true, true, false]);
        assert!(saw_err_toast, "secret error must emit Error toast");

        ctrl.deps.audio.shutdown();
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn initialize_migrates_plaintext_plugin_secret_before_applying_plugins() -> anyhow::Result<()> {
        let root = temp_test_dir("init-migrate-secret");
        let (bus, cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let handle = Handle::current();
        let (deps, _db, config_store) = make_test_deps(&bus, &handle, &root, Vec::new())?;
        let secrets = deps.secrets.clone();

        let mut cfg = AppConfig::default();
        cfg.plugins.enabled.insert("scrobbler".to_owned(), true);
        cfg.plugins.settings.insert(
            "scrobbler".to_owned(),
            serde_json::json!({
                "lastfm_api_key": "pub-key",
                "lastfm_api_secret": "legacy-plaintext-secret"
            }),
        );
        config_store.save(&cfg)?;

        spawn_app_controller(&handle, bus.clone(), cmd_rx, cfg, deps);

        let plugins_event = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::PluginsStateChanged(plugins)) = events.recv_async().await {
                    break plugins;
                }
            }
        })
        .await?;

        let scrobbler = plugins_event
            .settings
            .get("scrobbler")
            .and_then(|v| v.as_object());
        assert!(scrobbler.and_then(|m| m.get("lastfm_api_secret")).is_none());
        assert_eq!(
            secrets.get("plugin:scrobbler:lastfm_api_secret")?,
            Some("legacy-plaintext-secret".to_owned())
        );

        let persisted = config_store.load_or_default()?;
        assert!(
            persisted
                .plugins
                .settings
                .get("scrobbler")
                .and_then(|v| v.get("lastfm_api_secret"))
                .is_none()
        );

        bus.send_command(AppCommand::QueryPluginSecretStatus {
            plugin_id: "scrobbler".to_owned(),
            key: "lastfm_api_secret".to_owned(),
        })?;
        let configured = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::PluginSecretStatusChanged {
                    plugin_id,
                    key,
                    configured,
                }) = events.recv_async().await
                    && plugin_id == "scrobbler"
                    && key == "lastfm_api_secret"
                {
                    break configured;
                }
            }
        })
        .await?;
        assert!(configured);

        let (done_tx, done_rx) = flume::bounded(1);
        bus.send_command(AppCommand::Shutdown(done_tx))?;
        let _ = tokio::time::timeout(Duration::from_secs(2), done_rx.recv_async()).await;
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn update_config_preserves_controller_plugin_state() -> anyhow::Result<()> {
        let root = temp_test_dir("update-cfg-plugins");
        let (bus, _cmd_rx) = EventBus::new();
        let handle = Handle::current();
        let (deps, _db, _store) = make_test_deps(&bus, &handle, &root, Vec::new())?;
        let (tx, _rx) = flume::unbounded();
        let mut ctrl = AppController::new(handle, bus, AppConfig::default(), deps, tx);

        ctrl.handle_command(AppCommand::SetPluginEnabled {
            plugin_id: "equalizer".to_owned(),
            enabled: true,
        });
        assert!(ctrl.plugin_manager.is_enabled("equalizer"));

        // Send a stale AppConfig where equalizer is disabled.
        let mut stale_cfg = AppConfig::default();
        stale_cfg.theme.compact_sidebar = true;
        stale_cfg.set_plugin_enabled("equalizer", false);
        ctrl.handle_command(AppCommand::UpdateConfig(Box::new(stale_cfg)));

        assert!(ctrl.config.theme.compact_sidebar);
        assert!(
            ctrl.plugin_manager.is_enabled("equalizer"),
            "UpdateConfig must not revert plugin state"
        );
        assert_eq!(ctrl.config.plugins.enabled.get("equalizer"), Some(&true));

        ctrl.deps.audio.shutdown();
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn auth_commands_save_cookies_fetch_profile_and_sign_out() -> anyhow::Result<()> {
        let root = temp_test_dir("auth-commands");
        let (bus, cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let handle = Handle::current();
        let profile = pear_core::UserProfile {
            name: "Grace Hopper".to_owned(),
            handle: Some("@grace".to_owned()),
            email: Some("grace@example.com".to_owned()),
            avatar_url: Some("https://example.com/grace.png".to_owned()),
        };
        let actions: Arc<dyn YtmActions> =
            Arc::new(MockYtmActions::new(MockLikeOutcome::Ok).with_profile(profile.clone()));
        let db = StorageDb::open_in_memory()?;
        let (deps, _db, _store) = make_test_deps_with(&bus, &handle, &root, Vec::new(), None, actions, db)?;
        spawn_app_controller(&handle, bus.clone(), cmd_rx, AppConfig::default(), deps);

        // Initial startup emits SignedOut.
        let initial = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::AuthStateChanged(state)) = events.recv_async().await {
                    break state;
                }
            }
        })
        .await?;
        assert_eq!(initial, AuthState::SignedOut);

        // Save valid Cookie header -> SignedIn(Some(profile)).
        bus.send_command(AppCommand::SaveCookieHeader("SAPISID=valid_123; SID=ok".to_owned()))?;
        let signed_in = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::AuthStateChanged(state)) = events.recv_async().await {
                    break state;
                }
            }
        })
        .await?;
        assert_eq!(signed_in, AuthState::SignedIn(Some(profile.clone())));

        // Invalid cookie header emits error toast without signing out.
        bus.send_command(AppCommand::SaveCookieHeader("SID=missing_sapisid".to_owned()))?;
        let toast_lvl = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::Toast { level, message }) = events.recv_async().await
                    && message.contains("Authentication failed")
                {
                    break level;
                }
            }
        })
        .await?;
        assert_eq!(toast_lvl, ToastLevel::Error);

        // SignOut clears session and emits SignedOut.
        bus.send_command(AppCommand::SignOut)?;
        let signed_out = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::AuthStateChanged(state)) = events.recv_async().await {
                    break state;
                }
            }
        })
        .await?;
        assert_eq!(signed_out, AuthState::SignedOut);

        // Import Netscape cookies.txt -> SignedIn(Some(profile)).
        let netscape = "# Netscape HTTP Cookie File
.youtube.com	TRUE	/	TRUE	0	SAPISID	netscape_456
";
        bus.send_command(AppCommand::ImportCookiesTxt(netscape.to_owned()))?;
        let imported = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::AuthStateChanged(state)) = events.recv_async().await {
                    break state;
                }
            }
        })
        .await?;
        assert_eq!(imported, AuthState::SignedIn(Some(profile)));

        let (done_tx, done_rx) = flume::bounded(1);
        bus.send_command(AppCommand::Shutdown(done_tx))?;
        let _ = tokio::time::timeout(Duration::from_secs(2), done_rx.recv_async()).await;
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn auth_import_file_path_expired_warning_and_fifo_ordering() -> anyhow::Result<()> {
        let root = temp_test_dir("auth-edge-cases");
        let (bus, cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let handle = Handle::current();
        let actions: Arc<dyn YtmActions> =
            Arc::new(MockYtmActions::new(MockLikeOutcome::AuthRequired));
        let db = StorageDb::open_in_memory()?;
        let (deps, _db, _store) =
            make_test_deps_with(&bus, &handle, &root, Vec::new(), None, actions, db)?;
        let secrets = deps.secrets.clone();
        spawn_app_controller(&handle, bus.clone(), cmd_rx, AppConfig::default(), deps);

        // Drain initial SignedOut.
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::AuthStateChanged(_)) = events.recv_async().await {
                    break;
                }
            }
        })
        .await?;

        // 1. Valid quoted file path import + AuthRequired from profile -> Warning toast.
        let cookies_path = root.join("cookies.txt");
        std::fs::write(
            &cookies_path,
            "# Netscape HTTP Cookie File
.youtube.com	TRUE	/	TRUE	0	SAPISID	file_secret
",
        )?;
        let quoted = format!("\"{}\"", cookies_path.display());
        bus.send_command(AppCommand::ImportCookiesTxt(quoted))?;
        let warn_msg = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::Toast {
                    level: ToastLevel::Warning,
                    message,
                }) = events.recv_async().await
                {
                    break message;
                }
            }
        })
        .await?;
        assert!(warn_msg.contains("rejected"));

        // 2. Missing file path -> explicit "cookies file not found" error toast.
        let missing = root.join("does_not_exist.txt");
        bus.send_command(AppCommand::ImportCookiesTxt(missing.display().to_string()))?;
        let not_found_msg = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::Toast {
                    level: ToastLevel::Error,
                    message,
                }) = events.recv_async().await
                {
                    break message;
                }
            }
        })
        .await?;
        assert!(not_found_msg.contains("cookies file not found"));

        // 3. Back-to-back SaveCookieHeader then SignOut executes in strict FIFO order.
        bus.send_command(AppCommand::SaveCookieHeader(
            "SAPISID=fifo_1; SID=ok".to_owned(),
        ))?;
        bus.send_command(AppCommand::SignOut)?;
        let final_state = tokio::time::timeout(Duration::from_secs(2), async {
            let mut saw_expired = false;
            loop {
                if let Ok(AppEvent::AuthStateChanged(state)) = events.recv_async().await {
                    if state.is_expired() {
                        saw_expired = true;
                    } else if saw_expired {
                        break state;
                    }
                }
            }
        })
        .await?;
        assert_eq!(final_state, AuthState::SignedOut);
        assert!(secrets.get_ytm_cookies()?.is_none());

        let (done_tx, done_rx) = flume::bounded(1);
        bus.send_command(AppCommand::Shutdown(done_tx))?;
        let _ = tokio::time::timeout(Duration::from_secs(2), done_rx.recv_async()).await;
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn set_audio_quality_updates_config_and_dynamic_stream_resolver() -> anyhow::Result<()> {
        let root = temp_test_dir("audio-quality");
        let (bus, _cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let handle = Handle::current();
        let (deps, _db, _store) = make_test_deps(&bus, &handle, &root, Vec::new())?;
        let (tx, _rx) = flume::unbounded();
        let mut ctrl = AppController::new(handle, bus, AppConfig::default(), deps, tx);

        assert_eq!(ctrl.config.audio.audio_quality, AudioQuality::High);
        assert_eq!(ctrl.stream_resolver.quality(), AudioQuality::High);

        ctrl.handle_command(AppCommand::SetAudioQuality(AudioQuality::Best));
        assert_eq!(ctrl.config.audio.audio_quality, AudioQuality::Best);
        assert_eq!(ctrl.stream_resolver.quality(), AudioQuality::Best);

        let evt = tokio::time::timeout(Duration::from_secs(1), events.recv_async()).await??;
        assert!(matches!(
            evt,
            AppEvent::ConfigChanged(cfg) if cfg.audio.audio_quality == AudioQuality::Best
        ));

        ctrl.deps.audio.shutdown();
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn sync_library_and_local_playlist_crud_emit_expected_events() -> anyhow::Result<()> {
        let root = temp_test_dir("library-crud");
        let (bus, cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let handle = Handle::current();
        let actions: Arc<dyn YtmActions> = Arc::new(MockYtmActions::new(MockLikeOutcome::Ok));
        let db = StorageDb::open_in_memory()?;
        let (deps, db_ref, _store) =
            make_test_deps_with(&bus, &handle, &root, Vec::new(), None, actions, db)?;
        spawn_app_controller(&handle, bus.clone(), cmd_rx, AppConfig::default(), deps);

        // Wait for startup AuthStateChanged(SignedOut).
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::AuthStateChanged(_)) = events.recv_async().await {
                    break;
                }
            }
        })
        .await?;

        // SyncLibrary while signed out emits warning toast.
        bus.send_command(AppCommand::SyncLibrary)?;
        let warn_msg = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::Toast {
                    level: ToastLevel::Warning,
                    message,
                }) = events.recv_async().await
                {
                    break message;
                }
            }
        })
        .await?;
        assert!(warn_msg.contains("Sign in"));

        // Create a local playlist, add a track, remove it, and delete the playlist.
        bus.send_command(AppCommand::CreatePlaylist {
            title: "Road Trip".to_owned(),
            description: Some("Long drive".to_owned()),
            is_local: true,
            initial_tracks: Vec::new(),
        })?;
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::LibraryChanged) = events.recv_async().await {
                    break;
                }
            }
        })
        .await?;

        let lists = db_ref.list_local_playlists()?;
        assert_eq!(lists.len(), 1);
        let pl_id = lists[0].id.clone();
        assert_eq!(lists[0].title, "Road Trip");

        let sample_track = Track::new(TrackId::new("trk_1"), "Highway Song");
        bus.send_command(AppCommand::AddTracksToPlaylist {
            playlist_id: pl_id.clone(),
            tracks: vec![sample_track.clone()],
        })?;
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::LibraryChanged) = events.recv_async().await {
                    break;
                }
            }
        })
        .await?;
        let loaded = db_ref.get_local_playlist(&pl_id)?;
        assert_eq!(loaded.as_ref().map(|p| p.tracks.len()), Some(1));

        bus.send_command(AppCommand::RemoveTrackFromPlaylist {
            playlist_id: pl_id.clone(),
            track_id: sample_track.id.clone(),
            set_video_id: None,
        })?;
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::LibraryChanged) = events.recv_async().await {
                    break;
                }
            }
        })
        .await?;
        let after_rm = db_ref.get_local_playlist(&pl_id)?;
        assert_eq!(after_rm.as_ref().map(|p| p.tracks.len()), Some(0));

        bus.send_command(AppCommand::DeletePlaylist {
            playlist_id: pl_id.clone(),
        })?;
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::LibraryChanged) = events.recv_async().await {
                    break;
                }
            }
        })
        .await?;
        assert!(db_ref.list_local_playlists()?.is_empty());

        // Remote remove without set_video_id warns cleanly.
        bus.send_command(AppCommand::RemoveTrackFromPlaylist {
            playlist_id: pear_core::PlaylistId::new("PLremote123"),
            track_id: sample_track.id.clone(),
            set_video_id: None,
        })?;
        let missing_id_msg = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::Toast {
                    level: ToastLevel::Warning,
                    message,
                }) = events.recv_async().await
                {
                    break message;
                }
            }
        })
        .await?;
        assert!(missing_id_msg.contains("missing playlist item ID"));

        let (done_tx, done_rx) = flume::bounded(1);
        bus.send_command(AppCommand::Shutdown(done_tx))?;
        let _ = tokio::time::timeout(Duration::from_secs(2), done_rx.recv_async()).await;
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn set_audio_quality_is_passed_to_resolve_audio_stream() -> anyhow::Result<()> {
        let root = temp_test_dir("audio-quality-resolve");
        std::fs::create_dir_all(&root)?;
        let (bus, cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let db = StorageDb::open(root.join("pear.db"))?;
        let resolve_calls = Arc::new(AtomicUsize::new(0));
        let resolved_qualities = Arc::new(Mutex::new(Vec::new()));
        let (mut deps, _db, _cfg) = make_test_deps_full(
            &bus,
            &Handle::current(),
            &root,
            Vec::new(),
            Arc::clone(&resolve_calls),
            None,
            Arc::new(MockYtmActions::new(MockLikeOutcome::Ok)),
            db,
        )?;
        deps.provider = Arc::new(StubYtmProvider {
            radio_tracks: Vec::new(),
            resolve_calls: Arc::clone(&resolve_calls),
            resolved_qualities: Arc::clone(&resolved_qualities),
            resolve_delay: None,
            botguard_active: false,
        });

        spawn_app_controller(&Handle::current(), bus.clone(), cmd_rx, AppConfig::default(), deps);

        bus.send_command(AppCommand::SetAudioQuality(AudioQuality::Best))?;
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::ConfigChanged(cfg)) = events.recv_async().await
                    && cfg.audio.audio_quality == AudioQuality::Best
                {
                    break;
                }
            }
        })
        .await?;

        bus.send_command(AppCommand::PlayTracks {
            tracks: vec![Track::new(TrackId::new("qual-track"), "Quality Check")],
            start_index: 0,
        })?;
        tokio::time::timeout(Duration::from_secs(2), async {
            while resolve_calls.load(Ordering::Acquire) == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;

        let seen = resolved_qualities
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        assert_eq!(seen, vec![AudioQuality::Best]);

        let (done_tx, done_rx) = flume::bounded(1);
        bus.send_command(AppCommand::Shutdown(done_tx))?;
        let _ = tokio::time::timeout(Duration::from_secs(2), done_rx.recv_async()).await;
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn track_ended_triggers_autoplay_radio_and_respects_disable_autoplay() -> anyhow::Result<()> {
        let root = temp_test_dir("autoplay-radio");
        std::fs::create_dir_all(&root)?;
        let (bus, _cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let db = StorageDb::open(root.join("pear.db"))?;
        let radio_tracks = vec![
            Track::new(TrackId::new("seed_1"), "Seed Duplicate"),
            Track::new(TrackId::new("auto_2"), "Autoplay Next"),
            Track::new(TrackId::new("auto_3"), "Autoplay Third"),
        ];
        let (deps, _db, _cfg) = make_test_deps_full(
            &bus,
            &Handle::current(),
            &root,
            radio_tracks,
            Arc::new(AtomicUsize::new(0)),
            None,
            Arc::new(MockYtmActions::new(MockLikeOutcome::Ok)),
            db,
        )?;
        let (internal_tx, internal_rx) = flume::unbounded();
        let mut controller = AppController::new(
            Handle::current(),
            bus.clone(),
            AppConfig::default(),
            deps,
            internal_tx,
        );

        let seed = Track::new(TrackId::new("seed_1"), "Seed Song");
        controller.handle_command(AppCommand::PlayTracks {
            tracks: vec![seed],
            start_index: 0,
        });
        assert_eq!(controller.queue.len(), 1);
        assert_eq!(controller.queue.current_index(), Some(0));

        // End of queue with disable-autoplay OFF -> triggers radio fetch and appends deduplicated tracks.
        controller.handle_audio_event(AudioEngineEvent::TrackEnded);
        let msg = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(m) = internal_rx.recv_async().await
                    && matches!(m, InternalMessage::AutoplayRadioLoaded { .. })
                {
                    break m;
                }
            }
        })
        .await?;
        controller.handle_internal(msg);

        assert_eq!(controller.queue.len(), 3);
        assert_eq!(controller.queue.current_index(), Some(1));
        assert_eq!(
            controller.queue.current_track().map(|t| t.id.as_str()),
            Some("auto_2")
        );

        // Stale autoplay result is ignored if user cleared queue in the meantime.
        controller.handle_command(AppCommand::JumpToQueueIndex(2));
        controller.handle_audio_event(AudioEngineEvent::TrackEnded);
        let stale_msg = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(m) = internal_rx.recv_async().await
                    && matches!(m, InternalMessage::AutoplayRadioLoaded { .. })
                {
                    break m;
                }
            }
        })
        .await?;
        let load_gen_before_clear = controller.load_generation;
        controller.handle_command(AppCommand::ClearQueue);
        assert_ne!(controller.load_generation, load_gen_before_clear);
        controller.handle_internal(stale_msg);
        assert!(controller.queue.is_empty());

        // Race between StartRadio and TrackEnded: applying RadioLoaded invalidates in-flight autoplay.
        controller.handle_command(AppCommand::PlayTracks {
            tracks: vec![Track::new(TrackId::new("race_1"), "Race Track")],
            start_index: 0,
        });
        controller.handle_command(AppCommand::StartRadio(TrackId::new("race_seed")));
        let radio_gen = controller.radio_generation;
        controller.handle_audio_event(AudioEngineEvent::TrackEnded);
        let race_autoplay = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(m) = internal_rx.recv_async().await
                    && matches!(m, InternalMessage::AutoplayRadioLoaded { .. })
                {
                    break m;
                }
            }
        })
        .await?;
        controller.handle_internal(InternalMessage::RadioLoaded {
            generation: radio_gen,
            tracks: vec![Track::new(TrackId::new("manual_rad_1"), "Manual Radio")],
        });
        controller.handle_internal(race_autoplay);
        assert_eq!(controller.queue.len(), 1);
        assert_eq!(
            controller.queue.current_track().map(|t| t.id.as_str()),
            Some("manual_rad_1")
        );

        // With disable-autoplay plugin enabled -> TrackEnded does NOT spawn autoplay radio.
        controller.handle_command(AppCommand::SetPluginEnabled {
            plugin_id: "disable-autoplay".to_owned(),
            enabled: true,
        });
        controller.handle_command(AppCommand::PlayTracks {
            tracks: vec![Track::new(TrackId::new("seed_2"), "No Autoplay")],
            start_index: 0,
        });
        // Drain any pending stream-resolve messages.
        while internal_rx.try_recv().is_ok() {}
        controller.handle_audio_event(AudioEngineEvent::TrackEnded);
        let got_autoplay = tokio::time::timeout(Duration::from_millis(120), async {
            loop {
                if let Ok(m) = internal_rx.recv_async().await
                    && matches!(m, InternalMessage::AutoplayRadioLoaded { .. })
                {
                    break true;
                }
            }
        })
        .await
        .is_ok();
        assert!(!got_autoplay);
        assert_eq!(controller.queue.len(), 1);
        drop(events);
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn queue_commands_enqueue_next_back_clear_and_start_radio_work_cleanly()
    -> anyhow::Result<()> {
        let root = temp_test_dir("queue-cmds");
        std::fs::create_dir_all(&root)?;
        let (bus, cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let db = StorageDb::open(root.join("pear.db"))?;
        let radio_tracks = vec![
            Track::new(TrackId::new("rad_1"), "Radio 1"),
            Track::new(TrackId::new("rad_2"), "Radio 2"),
        ];
        let (deps, _db, _cfg) = make_test_deps_full(
            &bus,
            &Handle::current(),
            &root,
            radio_tracks,
            Arc::new(AtomicUsize::new(0)),
            None,
            Arc::new(MockYtmActions::new(MockLikeOutcome::Ok)),
            db,
        )?;

        spawn_app_controller(&Handle::current(), bus.clone(), cmd_rx, AppConfig::default(), deps);

        bus.send_command(AppCommand::PlayTracks {
            tracks: vec![Track::new(TrackId::new("t1"), "Track 1")],
            start_index: 0,
        })?;
        bus.send_command(AppCommand::EnqueueBack(Track::new(TrackId::new("t3"), "Track 3")))?;
        bus.send_command(AppCommand::EnqueueNext(Track::new(TrackId::new("t2"), "Track 2")))?;

        let order = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::QueueChanged {
                    entries,
                    current_index,
                }) = events.recv_async().await
                    && entries.len() == 3
                {
                    let ids: Vec<String> = entries.into_iter().map(|e| e.track.id.as_str().to_owned()).collect();
                    break (ids, current_index);
                }
            }
        })
        .await?;
        assert_eq!(
            order,
            (
                vec!["t1".to_owned(), "t2".to_owned(), "t3".to_owned()],
                Some(0)
            )
        );

        bus.send_command(AppCommand::ClearQueue)?;
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::QueueChanged {
                    entries,
                    current_index,
                }) = events.recv_async().await
                    && entries.is_empty()
                    && current_index.is_none()
                {
                    break;
                }
            }
        })
        .await?;

        bus.send_command(AppCommand::StartRadio(TrackId::new("t1")))?;
        let radio_ids = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::QueueChanged {
                    entries,
                    current_index,
                }) = events.recv_async().await
                    && entries.len() == 2
                    && current_index == Some(0)
                {
                    break entries.into_iter().map(|e| e.track.id.as_str().to_owned()).collect::<Vec<_>>();
                }
            }
        })
        .await?;
        assert_eq!(radio_ids, vec!["rad_1".to_owned(), "rad_2".to_owned()]);

        let (done_tx, done_rx) = flume::bounded(1);
        bus.send_command(AppCommand::Shutdown(done_tx))?;
        let _ = tokio::time::timeout(Duration::from_secs(2), done_rx.recv_async()).await;
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    enum MockBrowserBehavior {
        Immediate(Result<BrowserAuthOutcome, BrowserAuthError>),
        WaitForGate {
            gate: Arc<tokio::sync::Notify>,
            started: Arc<tokio::sync::Notify>,
            cancelled: Arc<std::sync::atomic::AtomicBool>,
            outcome: Result<BrowserAuthOutcome, BrowserAuthError>,
        },
        IgnoreCancelThenSucceed {
            gate: Arc<tokio::sync::Notify>,
            started: Arc<tokio::sync::Notify>,
            outcome: BrowserAuthOutcome,
        },
    }

    struct MockExternalAuthDriver {
        browser: Option<ChromiumBrowser>,
        browser_calls: Arc<AtomicUsize>,
        browser_behavior: Mutex<Option<MockBrowserBehavior>>,
        firefox_result: Mutex<Option<Result<FirefoxImportOutcome, FirefoxCookiesError>>>,
    }

    impl MockExternalAuthDriver {
        fn new(
            browser: Option<ChromiumBrowser>,
            behavior: MockBrowserBehavior,
            firefox_result: Result<FirefoxImportOutcome, FirefoxCookiesError>,
        ) -> Self {
            Self {
                browser,
                browser_calls: Arc::new(AtomicUsize::new(0)),
                browser_behavior: Mutex::new(Some(behavior)),
                firefox_result: Mutex::new(Some(firefox_result)),
            }
        }
    }

    impl ExternalAuthDriver for MockExternalAuthDriver {
        fn discover_chromium_browser(&self) -> Option<ChromiumBrowser> {
            self.browser.clone()
        }

        fn start_browser_sign_in(
            &self,
            _browser: ChromiumBrowser,
            mut cancel_rx: tokio::sync::watch::Receiver<bool>,
        ) -> BrowserSignInFuture {
            self.browser_calls.fetch_add(1, Ordering::SeqCst);
            let behavior = self
                .browser_behavior
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            Box::pin(async move {
                match behavior {
                    Some(MockBrowserBehavior::Immediate(res)) => res,
                    Some(MockBrowserBehavior::WaitForGate {
                        gate,
                        started,
                        cancelled,
                        outcome,
                    }) => {
                        started.notify_one();
                        tokio::select! {
                            () = gate.notified() => outcome,
                            _ = cancel_rx.changed() => {
                                cancelled.store(true, Ordering::SeqCst);
                                Err(BrowserAuthError::Cancelled)
                            }
                        }
                    }
                    Some(MockBrowserBehavior::IgnoreCancelThenSucceed {
                        gate,
                        started,
                        outcome,
                    }) => {
                        started.notify_one();
                        gate.notified().await;
                        Ok(outcome)
                    }
                    None => Err(BrowserAuthError::WindowClosed),
                }
            })
        }

        fn import_firefox_cookies(
            &self,
            _profile_path: Option<PathBuf>,
        ) -> Result<FirefoxImportOutcome, FirefoxCookiesError> {
            self.firefox_result
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
                .unwrap_or(Err(FirefoxCookiesError::NoProfileFound))
        }
    }

    #[tokio::test]
    async fn browser_sign_in_succeeds_and_deduplicates_concurrent_starts() -> anyhow::Result<()> {
        let root = temp_test_dir("browser-signin-success");
        let (bus, cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let handle = Handle::current();
        let profile = pear_core::UserProfile {
            name: "Grace Hopper".to_owned(),
            handle: Some("@grace".to_owned()),
            email: Some("grace@example.com".to_owned()),
            avatar_url: None,
        };
        let actions: Arc<dyn YtmActions> =
            Arc::new(MockYtmActions::new(MockLikeOutcome::Ok).with_profile(profile.clone()));
        let db = StorageDb::open_in_memory()?;
        let (mut deps, _db, _store) =
            make_test_deps_with(&bus, &handle, &root, Vec::new(), None, actions, db)?;

        let gate = Arc::new(tokio::sync::Notify::new());
        let started = Arc::new(tokio::sync::Notify::new());
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let driver = Arc::new(MockExternalAuthDriver::new(
            Some(ChromiumBrowser {
                name: "Microsoft Edge".to_owned(),
                executable: PathBuf::from("msedge"),
                is_windows_under_wsl: false,
            }),
            MockBrowserBehavior::WaitForGate {
                gate: Arc::clone(&gate),
                started: Arc::clone(&started),
                cancelled: Arc::clone(&cancelled),
                outcome: Ok(BrowserAuthOutcome {
                    cookie_header: "SAPISID=edge_sapi; SID=edge_sid".to_owned(),
                    browser_name: "Microsoft Edge".to_owned(),
                }),
            },
            Err(FirefoxCookiesError::NoProfileFound),
        ));
        let browser_calls = Arc::clone(&driver.browser_calls);
        deps.external_auth = driver;
        let secrets = deps.secrets.clone();

        spawn_app_controller(&handle, bus.clone(), cmd_rx, AppConfig::default(), deps);

        // Drain initial SignedOut.
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::AuthStateChanged(AuthState::SignedOut)) =
                    events.recv_async().await
                {
                    break;
                }
            }
        })
        .await?;

        // Send StartBrowserSignIn twice back-to-back; only one session should spawn.
        bus.send_command(AppCommand::StartBrowserSignIn)?;
        bus.send_command(AppCommand::StartBrowserSignIn)?;

        tokio::time::timeout(Duration::from_secs(2), started.notified()).await?;

        let signing_in = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::AuthStateChanged(AuthState::SigningIn { browser_name })) =
                    events.recv_async().await
                    && browser_name == "Microsoft Edge"
                {
                    break browser_name;
                }
            }
        })
        .await?;
        assert_eq!(signing_in, "Microsoft Edge");
        assert_eq!(browser_calls.load(Ordering::SeqCst), 1);

        // Release browser completion gate -> SignedIn(Some(profile)).
        gate.notify_one();
        let final_state = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::AuthStateChanged(state @ AuthState::SignedIn(_))) =
                    events.recv_async().await
                {
                    break state;
                }
            }
        })
        .await?;
        assert_eq!(final_state, AuthState::SignedIn(Some(profile)));
        assert!(secrets.get_ytm_cookies()?.is_some());
        assert!(!cancelled.load(Ordering::SeqCst));

        let (done_tx, done_rx) = flume::bounded(1);
        bus.send_command(AppCommand::Shutdown(done_tx))?;
        let _ = tokio::time::timeout(Duration::from_secs(2), done_rx.recv_async()).await;
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn cancel_browser_sign_in_and_sign_out_race_discard_stale_completion()
    -> anyhow::Result<()> {
        let root = temp_test_dir("browser-signin-cancel-race");
        let (bus, cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let handle = Handle::current();
        let actions: Arc<dyn YtmActions> =
            Arc::new(MockYtmActions::new(MockLikeOutcome::Ok));
        let db = StorageDb::open_in_memory()?;
        let (mut deps, _db, _store) =
            make_test_deps_with(&bus, &handle, &root, Vec::new(), None, actions, db)?;

        let gate = Arc::new(tokio::sync::Notify::new());
        let started = Arc::new(tokio::sync::Notify::new());
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let driver = Arc::new(MockExternalAuthDriver::new(
            Some(ChromiumBrowser {
                name: "Google Chrome".to_owned(),
                executable: PathBuf::from("chrome"),
                is_windows_under_wsl: false,
            }),
            MockBrowserBehavior::WaitForGate {
                gate: Arc::clone(&gate),
                started: Arc::clone(&started),
                cancelled: Arc::clone(&cancelled),
                outcome: Ok(BrowserAuthOutcome {
                    cookie_header: "SAPISID=stale_sapi; SID=stale_sid".to_owned(),
                    browser_name: "Google Chrome".to_owned(),
                }),
            },
            Err(FirefoxCookiesError::NoProfileFound),
        ));
        deps.external_auth = driver;
        let secrets = deps.secrets.clone();

        spawn_app_controller(&handle, bus.clone(), cmd_rx, AppConfig::default(), deps);

        // Drain initial SignedOut.
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::AuthStateChanged(AuthState::SignedOut)) =
                    events.recv_async().await
                {
                    break;
                }
            }
        })
        .await?;

        bus.send_command(AppCommand::StartBrowserSignIn)?;
        tokio::time::timeout(Duration::from_secs(2), started.notified()).await?;

        // Cancel immediately mid-wait.
        bus.send_command(AppCommand::CancelBrowserSignIn)?;
        let state_after_cancel = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::AuthStateChanged(AuthState::SignedOut)) =
                    events.recv_async().await
                {
                    break AuthState::SignedOut;
                }
            }
        })
        .await?;
        assert_eq!(state_after_cancel, AuthState::SignedOut);

        // Wait briefly for cancel signal propagation to the mock driver.
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(cancelled.load(Ordering::SeqCst));
        assert!(secrets.get_ytm_cookies()?.is_none());

        let (done_tx, done_rx) = flume::bounded(1);
        bus.send_command(AppCommand::Shutdown(done_tx))?;
        let _ = tokio::time::timeout(Duration::from_secs(2), done_rx.recv_async()).await;
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn browser_sign_in_no_browser_emits_warning_and_window_closed_is_silent()
    -> anyhow::Result<()> {
        let root = temp_test_dir("browser-signin-errors");
        let (bus, cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let handle = Handle::current();
        let actions: Arc<dyn YtmActions> = Arc::new(MockYtmActions::new(MockLikeOutcome::Ok));
        let db = StorageDb::open_in_memory()?;
        let (mut deps, _db, _store) =
            make_test_deps_with(&bus, &handle, &root, Vec::new(), None, actions, db)?;

        deps.external_auth = Arc::new(MockExternalAuthDriver::new(
            None,
            MockBrowserBehavior::Immediate(Err(BrowserAuthError::NoBrowserFound)),
            Err(FirefoxCookiesError::NoProfileFound),
        ));

        spawn_app_controller(&handle, bus.clone(), cmd_rx, AppConfig::default(), deps);

        // Drain initial SignedOut.
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::AuthStateChanged(AuthState::SignedOut)) =
                    events.recv_async().await
                {
                    break;
                }
            }
        })
        .await?;

        bus.send_command(AppCommand::StartBrowserSignIn)?;
        let warn_toast = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::Toast {
                    level: ToastLevel::Warning,
                    message,
                }) = events.recv_async().await
                {
                    break message;
                }
            }
        })
        .await?;
        assert!(warn_toast.contains("Chromium"));
        assert!(warn_toast.contains("Firefox"));

        let (done_tx, done_rx) = flume::bounded(1);
        bus.send_command(AppCommand::Shutdown(done_tx))?;
        let _ = tokio::time::timeout(Duration::from_secs(2), done_rx.recv_async()).await;
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn import_firefox_cookies_saves_session_and_fetches_profile() -> anyhow::Result<()> {
        let root = temp_test_dir("firefox-import-ctrl");
        let (bus, cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let handle = Handle::current();
        let profile = pear_core::UserProfile {
            name: "Linus".to_owned(),
            handle: Some("@linus".to_owned()),
            email: None,
            avatar_url: None,
        };
        let actions: Arc<dyn YtmActions> =
            Arc::new(MockYtmActions::new(MockLikeOutcome::Ok).with_profile(profile.clone()));
        let db = StorageDb::open_in_memory()?;
        let (mut deps, _db, _store) =
            make_test_deps_with(&bus, &handle, &root, Vec::new(), None, actions, db)?;

        deps.external_auth = Arc::new(MockExternalAuthDriver::new(
            None,
            MockBrowserBehavior::Immediate(Err(BrowserAuthError::NoBrowserFound)),
            Ok(FirefoxImportOutcome {
                profile_name: "default-release".to_owned(),
                browser: "Zen".to_owned(),
                cookie_header: "SAPISID=zen_sapi; SID=zen_sid".to_owned(),
            }),
        ));
        let secrets = deps.secrets.clone();

        spawn_app_controller(&handle, bus.clone(), cmd_rx, AppConfig::default(), deps);

        // Drain initial SignedOut.
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::AuthStateChanged(AuthState::SignedOut)) =
                    events.recv_async().await
                {
                    break;
                }
            }
        })
        .await?;

        bus.send_command(AppCommand::ImportFirefoxCookies { profile_path: None })?;
        let signed_in = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::AuthStateChanged(state @ AuthState::SignedIn(_))) =
                    events.recv_async().await
                {
                    break state;
                }
            }
        })
        .await?;
        assert_eq!(signed_in, AuthState::SignedIn(Some(profile)));
        assert!(secrets.get_ytm_cookies()?.is_some());

        let (done_tx, done_rx) = flume::bounded(1);
        bus.send_command(AppCommand::Shutdown(done_tx))?;
        let _ = tokio::time::timeout(Duration::from_secs(2), done_rx.recv_async()).await;
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn sign_out_discards_late_browser_completion_and_window_closed_is_silent()
    -> anyhow::Result<()> {
        let root = temp_test_dir("browser-signin-signout-and-closed");
        let (bus, cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let handle = Handle::current();
        let actions: Arc<dyn YtmActions> = Arc::new(MockYtmActions::new(MockLikeOutcome::Ok));
        let db = StorageDb::open_in_memory()?;
        let (mut deps, _db, _store) =
            make_test_deps_with(&bus, &handle, &root, Vec::new(), None, actions, db)?;

        let gate = Arc::new(tokio::sync::Notify::new());
        let started = Arc::new(tokio::sync::Notify::new());
        deps.external_auth = Arc::new(MockExternalAuthDriver::new(
            Some(ChromiumBrowser {
                name: "Brave".to_owned(),
                executable: PathBuf::from("brave"),
                is_windows_under_wsl: false,
            }),
            MockBrowserBehavior::IgnoreCancelThenSucceed {
                gate: Arc::clone(&gate),
                started: Arc::clone(&started),
                outcome: BrowserAuthOutcome {
                    cookie_header: "SAPISID=late_sapi; SID=late_sid".to_owned(),
                    browser_name: "Brave".to_owned(),
                },
            },
            Err(FirefoxCookiesError::NotSignedIn),
        ));
        let secrets = deps.secrets.clone();

        spawn_app_controller(&handle, bus.clone(), cmd_rx, AppConfig::default(), deps);

        // Drain initial SignedOut.
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::AuthStateChanged(AuthState::SignedOut)) =
                    events.recv_async().await
                {
                    break;
                }
            }
        })
        .await?;

        // 1. Start browser sign-in, then immediately SignOut, then let the stale task return Ok.
        bus.send_command(AppCommand::StartBrowserSignIn)?;
        tokio::time::timeout(Duration::from_secs(2), started.notified()).await?;
        bus.send_command(AppCommand::SignOut)?;
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::Toast {
                    level: ToastLevel::Info,
                    message,
                }) = events.recv_async().await
                    && message.contains("Signed out")
                {
                    break;
                }
            }
        })
        .await?;
        gate.notify_one();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            secrets.get_ytm_cookies()?.is_none(),
            "stale browser completion after SignOut must be discarded"
        );

        // 2. Second StartBrowserSignIn hits MockBrowserBehavior::None -> WindowClosed (silent).
        while events.try_recv().is_ok() {}
        bus.send_command(AppCommand::StartBrowserSignIn)?;
        let mut saw_toast = false;
        let mut returned_signed_out = false;
        let deadline = tokio::time::Instant::now() + Duration::from_millis(300);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(evt)) =
                tokio::time::timeout(Duration::from_millis(50), events.recv_async()).await
            {
                match evt {
                    AppEvent::Toast { .. } => saw_toast = true,
                    AppEvent::AuthStateChanged(AuthState::SignedOut) => {
                        returned_signed_out = true;
                    }
                    _ => {}
                }
            }
        }
        assert!(returned_signed_out, "WindowClosed should return to SignedOut");
        assert!(!saw_toast, "WindowClosed must not emit an error or warning toast");

        let (done_tx, done_rx) = flume::bounded(1);
        bus.send_command(AppCommand::Shutdown(done_tx))?;
        let _ = tokio::time::timeout(Duration::from_secs(2), done_rx.recv_async()).await;
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn failing_firefox_import_unwedges_signing_in_and_cancel_preserves_expired()
    -> anyhow::Result<()> {
        let root = temp_test_dir("browser-signin-unwedge-and-expired");
        let (bus, cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let handle = Handle::current();
        let actions: Arc<dyn YtmActions> =
            Arc::new(MockYtmActions::new(MockLikeOutcome::AuthRequired));
        let db = StorageDb::open_in_memory()?;
        let (mut deps, _db, _store) =
            make_test_deps_with(&bus, &handle, &root, Vec::new(), None, actions, db)?;

        let gate = Arc::new(tokio::sync::Notify::new());
        let started = Arc::new(tokio::sync::Notify::new());
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        deps.external_auth = Arc::new(MockExternalAuthDriver::new(
            Some(ChromiumBrowser {
                name: "Microsoft Edge".to_owned(),
                executable: PathBuf::from("msedge"),
                is_windows_under_wsl: false,
            }),
            MockBrowserBehavior::WaitForGate {
                gate: Arc::clone(&gate),
                started: Arc::clone(&started),
                cancelled: Arc::clone(&cancelled),
                outcome: Err(BrowserAuthError::WindowClosed),
            },
            Err(FirefoxCookiesError::NotSignedIn),
        ));

        spawn_app_controller(&handle, bus.clone(), cmd_rx, AppConfig::default(), deps);

        // Drain initial SignedOut.
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::AuthStateChanged(AuthState::SignedOut)) =
                    events.recv_async().await
                {
                    break;
                }
            }
        })
        .await?;

        // 1. Save cookie with AuthRequired mock -> transitions to AuthState::Expired.
        bus.send_command(AppCommand::SaveCookieHeader(
            "SAPISID=exp_sapi; SID=exp_sid".to_owned(),
        ))?;
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(AppEvent::AuthStateChanged(AuthState::Expired)) =
                    events.recv_async().await
                {
                    break;
                }
            }
        })
        .await?;

        // 2. Click Reconnect (StartBrowserSignIn) from Expired, then trigger failing Firefox import.
        // Controller must unwedge SigningIn and restore AuthState::Expired + emit Warning toast.
        bus.send_command(AppCommand::StartBrowserSignIn)?;
        tokio::time::timeout(Duration::from_secs(2), started.notified()).await?;
        bus.send_command(AppCommand::ImportFirefoxCookies { profile_path: None })?;

        let mut restored_expired = false;
        let mut saw_ff_warning = false;
        tokio::time::timeout(Duration::from_secs(2), async {
            while !(restored_expired && saw_ff_warning) {
                if let Ok(evt) = events.recv_async().await {
                    match evt {
                        AppEvent::AuthStateChanged(AuthState::Expired) => {
                            restored_expired = true;
                        }
                        AppEvent::Toast {
                            level: ToastLevel::Warning,
                            message,
                        } if message.contains("SAPISID") => {
                            saw_ff_warning = true;
                        }
                        _ => {}
                    }
                }
            }
        })
        .await?;
        assert!(restored_expired);
        assert!(saw_ff_warning);

        let (done_tx, done_rx) = flume::bounded(1);
        bus.send_command(AppCommand::Shutdown(done_tx))?;
        let _ = tokio::time::timeout(Duration::from_secs(2), done_rx.recv_async()).await;
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn skip_silences_accelerates_and_restores_across_edge_cases() -> anyhow::Result<()> {
        let root = temp_test_dir("skip_silences");
        let handle = Handle::current();
        let (bus, _cmd_rx) = EventBus::new();
        let (deps, _db, _config_store) = make_test_deps(&bus, &handle, &root, Vec::new())?;
        let (internal_tx, _internal_rx) = flume::unbounded();
        let mut ctrl = AppController::new(handle, bus, AppConfig::default(), deps, internal_tx);

        ctrl.handle_command(AppCommand::SetPluginEnabled {
            plugin_id: "skip-silences".to_owned(),
            enabled: true,
        });
        ctrl.handle_command(AppCommand::UpdatePluginSetting {
            plugin_id: "skip-silences".to_owned(),
            key: "speed_multiplier".to_owned(),
            value: serde_json::json!(2.0),
        });
        ctrl.snapshot.status = PlaybackStatus::Playing;
        ctrl.snapshot.playback_speed = 1.25;

        // Silence starts -> effective speed scales base speed (1.25 * 2.0 = 2.5).
        ctrl.handle_audio_event(AudioEngineEvent::SilenceChanged(true));
        assert!(ctrl.silence_skip_active);
        assert!((ctrl.effective_playback_speed() - 2.5).abs() < 1e-5);
        assert!((ctrl.snapshot.playback_speed - 1.25).abs() < 1e-5);

        // Updating speed_multiplier during active silence immediately rescales.
        ctrl.handle_command(AppCommand::UpdatePluginSetting {
            plugin_id: "skip-silences".to_owned(),
            key: "speed_multiplier".to_owned(),
            value: serde_json::json!(2.5),
        });
        assert!(ctrl.silence_skip_active);
        assert!((ctrl.effective_playback_speed() - 3.125).abs() < 1e-5);

        // User changes base speed while skipping silence -> rescales and restores to new base.
        ctrl.handle_command(AppCommand::SetPlaybackSpeed(1.5));
        assert!(ctrl.silence_skip_active);
        assert!((ctrl.effective_playback_speed() - 3.75).abs() < 1e-5);

        ctrl.handle_audio_event(AudioEngineEvent::SilenceChanged(false));
        assert!(!ctrl.silence_skip_active);
        assert!((ctrl.effective_playback_speed() - 1.5).abs() < 1e-5);

        // Stop during active silence clears accelerated state.
        ctrl.handle_audio_event(AudioEngineEvent::SilenceChanged(true));
        assert!(ctrl.silence_skip_active);
        ctrl.handle_command(AppCommand::Stop);
        assert!(!ctrl.silence_skip_active);
        assert!((ctrl.effective_playback_speed() - 1.5).abs() < 1e-5);

        // SeekTo during active silence clears accelerated state.
        ctrl.snapshot.status = PlaybackStatus::Playing;
        ctrl.handle_audio_event(AudioEngineEvent::SilenceChanged(true));
        assert!(ctrl.silence_skip_active);
        ctrl.handle_command(AppCommand::SeekTo { position_ms: 5_000 });
        assert!(!ctrl.silence_skip_active);

        // TrackChanged / TrackEnded clears accelerated state.
        ctrl.handle_audio_event(AudioEngineEvent::SilenceChanged(true));
        assert!(ctrl.silence_skip_active);
        ctrl.handle_audio_event(AudioEngineEvent::TrackEnded);
        assert!(!ctrl.silence_skip_active);

        // AudioEngineEvent::Error during active silence clears accelerated state.
        ctrl.snapshot.status = PlaybackStatus::Playing;
        ctrl.handle_audio_event(AudioEngineEvent::SilenceChanged(true));
        assert!(ctrl.silence_skip_active);
        ctrl.handle_audio_event(AudioEngineEvent::Error("simulated decode error".to_owned()));
        assert!(!ctrl.silence_skip_active);
        assert!((ctrl.effective_playback_speed() - 1.5).abs() < 1e-5);

        // Disabling skip-silences plugin on the fly clears accelerated state.
        ctrl.snapshot.status = PlaybackStatus::Playing;
        ctrl.handle_audio_event(AudioEngineEvent::SilenceChanged(true));
        assert!(ctrl.silence_skip_active);
        ctrl.handle_command(AppCommand::SetPluginEnabled {
            plugin_id: "skip-silences".to_owned(),
            enabled: false,
        });
        assert!(!ctrl.silence_skip_active);
        assert!((ctrl.effective_playback_speed() - 1.5).abs() < 1e-5);

        ctrl.persist_tx.take();
        ctrl.secret_tx.take();
        ctrl.auth_tx.take();
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn persist_worker_prunes_metadata_cache_on_empty_and_populated_db() -> anyhow::Result<()> {
        let root = temp_test_dir("prune_metadata_cache");
        let handle = Handle::current();
        let (bus, _cmd_rx) = EventBus::new();
        let (deps, db, _config_store) = make_test_deps(&bus, &handle, &root, Vec::new())?;
        let (internal_tx, _internal_rx) = flume::unbounded();
        let mut ctrl = AppController::new(handle, bus, AppConfig::default(), deps, internal_tx);

        // Empty DB prune succeeds cleanly.
        ctrl.enqueue_prune_metadata_cache(METADATA_CACHE_MAX_AGE_SECS);

        // Populate a track, verify retention under 7-day TTL, then prune it with max_age_secs = 0.
        let track = Track::new(TrackId::new("prune-1"), "Cached Track");
        db.upsert_track(&track)?;
        ctrl.enqueue_prune_metadata_cache(METADATA_CACHE_MAX_AGE_SECS);
        tokio::time::sleep(Duration::from_millis(25)).await;
        assert!(
            db.get_track(&TrackId::new("prune-1"))?.is_some(),
            "fresh track cache entry must be retained under 7-day TTL"
        );
        ctrl.enqueue_prune_metadata_cache(0);

        // Close worker channel and await persist_handle to ensure all ops finished without error.
        ctrl.persist_tx.take();
        if let Some(h) = ctrl.persist_handle.take() {
            h.await?;
        }
        assert!(
            db.get_track(&TrackId::new("prune-1"))?.is_none(),
            "stale track cache entry must be pruned when max_age_secs = 0"
        );

        ctrl.secret_tx.take();
        ctrl.auth_tx.take();
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn edit_and_reorder_local_playlist_persists_changes_in_sqlite() -> anyhow::Result<()> {
        let root = temp_test_dir("local-edit-reorder");
        let db = StorageDb::open_in_memory()?;
        let t1 = Track::new(TrackId::new("lt-1"), "First");
        let t2 = Track::new(TrackId::new("lt-2"), "Second");
        let t3 = Track::new(TrackId::new("lt-3"), "Third");
        let playlist_id = db
            .create_local_playlist_with_tracks("Initial Name", Some("Old desc"), &[t1, t2, t3])?
            .id;

        let handle = Handle::current();
        let (bus, _cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let (deps, _db, _cfg_store) = make_test_deps_with(
            &bus,
            &handle,
            &root,
            Vec::new(),
            None,
            Arc::new(MockYtmActions::new(MockLikeOutcome::Ok)),
            db.clone(),
        )?;
        let (internal_tx, internal_rx) = flume::unbounded();
        let mut ctrl = AppController::new(handle, bus, AppConfig::default(), deps, internal_tx);

        ctrl.handle_command(AppCommand::EditPlaylist {
            playlist_id: playlist_id.clone(),
            title: "Renamed Local".to_owned(),
            description: None,
            privacy: None,
        });
        let msg = tokio::time::timeout(Duration::from_secs(2), internal_rx.recv_async()).await??;
        ctrl.handle_internal(msg);

        ctrl.handle_command(AppCommand::ReorderPlaylistTrack {
            playlist_id: playlist_id.clone(),
            from_index: 2,
            to_index: 0,
            set_video_id: None,
            successor_set_video_id: None,
        });
        let msg = tokio::time::timeout(Duration::from_secs(2), internal_rx.recv_async()).await??;
        ctrl.handle_internal(msg);

        let updated = db
            .get_local_playlist(&playlist_id)?
            .ok_or_else(|| anyhow::anyhow!("local playlist should exist"))?;
        assert_eq!(updated.title, "Renamed Local");
        assert_eq!(updated.description.as_deref(), Some("Old desc"));
        let ids: Vec<&str> = updated.tracks.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["lt-3", "lt-1", "lt-2"]);

        let mut saw_library_changed = false;
        while let Ok(ev) = events.try_recv() {
            if matches!(ev, AppEvent::LibraryChanged) {
                saw_library_changed = true;
            }
        }
        assert!(saw_library_changed);

        ctrl.persist_tx.take();
        ctrl.secret_tx.take();
        ctrl.auth_tx.take();
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn subscription_and_saved_library_commands_emit_events_and_handle_guest_mode()
    -> anyhow::Result<()> {
        let root = temp_test_dir("sub-save");
        let db = StorageDb::open_in_memory()?;
        let handle = Handle::current();
        let (bus, _cmd_rx) = EventBus::new();
        let events = bus.subscribe_events();
        let (deps, _db, _cfg_store) = make_test_deps_with(
            &bus,
            &handle,
            &root,
            Vec::new(),
            None,
            Arc::new(MockYtmActions::new(MockLikeOutcome::Ok)),
            db,
        )?;
        let (internal_tx, internal_rx) = flume::unbounded();
        let mut ctrl = AppController::new(handle, bus, AppConfig::default(), deps, internal_tx);

        ctrl.handle_command(AppCommand::SetArtistSubscribed {
            channel_id: ArtistId::new("UC_test_1"),
            subscribed: true,
        });
        let msg = tokio::time::timeout(Duration::from_secs(2), internal_rx.recv_async()).await??;
        ctrl.handle_internal(msg);

        ctrl.handle_command(AppCommand::SetAlbumSaved {
            album_id: AlbumId::new("MPREb_test_1"),
            audio_playlist_id: Some(PlaylistId::new("OLAK5uy_test")),
            saved: true,
        });
        let msg = tokio::time::timeout(Duration::from_secs(2), internal_rx.recv_async()).await??;
        ctrl.handle_internal(msg);

        let mut saw_sub = false;
        let mut saw_saved = false;
        while let Ok(ev) = events.try_recv() {
            match ev {
                AppEvent::ArtistSubscriptionChanged {
                    channel_id,
                    subscribed,
                } if channel_id.as_str() == "UC_test_1" && subscribed => {
                    saw_sub = true;
                }
                AppEvent::LibraryItemSavedChanged { item_id, saved }
                    if item_id == "MPREb_test_1" && saved =>
                {
                    saw_saved = true;
                }
                _ => {}
            }
        }
        assert!(saw_sub);
        assert!(saw_saved);

        let guest_root = temp_test_dir("sub-save-guest");
        let (guest_bus, _g_cmd_rx) = EventBus::new();
        let guest_events = guest_bus.subscribe_events();
        let guest_handle = Handle::current();
        let (guest_deps, _gdb, _gcfg) = make_test_deps_with(
            &guest_bus,
            &guest_handle,
            &guest_root,
            Vec::new(),
            None,
            Arc::new(MockYtmActions::new(MockLikeOutcome::AuthRequired)),
            StorageDb::open_in_memory()?,
        )?;
        let (g_tx, g_rx) = flume::unbounded();
        let mut guest_ctrl =
            AppController::new(guest_handle, guest_bus, AppConfig::default(), guest_deps, g_tx);

        guest_ctrl.handle_command(AppCommand::SetPlaylistSaved {
            playlist_id: PlaylistId::new("PL_remote_guest"),
            saved: true,
        });
        let msg = tokio::time::timeout(Duration::from_secs(2), g_rx.recv_async()).await??;
        guest_ctrl.handle_internal(msg);

        let mut saw_warning = false;
        while let Ok(ev) = guest_events.try_recv() {
            if matches!(
                ev,
                AppEvent::Toast {
                    level: ToastLevel::Warning,
                    ..
                }
            ) {
                saw_warning = true;
            }
        }
        assert!(saw_warning);

        ctrl.persist_tx.take();
        ctrl.secret_tx.take();
        ctrl.auth_tx.take();
        guest_ctrl.persist_tx.take();
        guest_ctrl.secret_tx.take();
        guest_ctrl.auth_tx.take();
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&guest_root);
        Ok(())
    }

    #[tokio::test]
    async fn playback_history_reporting_respects_privacy_config() -> anyhow::Result<()> {
        let root = temp_test_dir("playback-report");
        let db = StorageDb::open_in_memory()?;
        let handle = Handle::current();
        let (bus, _cmd_rx) = EventBus::new();
        let mock = Arc::new(MockYtmActions::new(MockLikeOutcome::Ok));
        let (deps, _db, _cfg) = make_test_deps_with(
            &bus,
            &handle,
            &root,
            Vec::new(),
            None,
            Arc::clone(&mock) as Arc<dyn YtmActions>,
            db,
        )?;
        let (internal_tx, _internal_rx) = flume::unbounded();
        let mut config = AppConfig::default();
        config.privacy.report_playback_history = true;
        let mut ctrl = AppController::new(handle, bus, config, deps, internal_tx);

        let mut track = Track::new(TrackId::new("rep-1"), "Reported Song");
        track.duration_ms = Some(180_000);
        // Short play (<5s) is skipped.
        ctrl.record_history_async(track.clone(), 2_000);
        // Valid play (>=5s) is reported.
        let notified = mock.report_notify.notified();
        ctrl.record_history_async(track.clone(), 42_000);
        tokio::time::timeout(Duration::from_secs(2), notified).await?;
        {
            let guard = mock
                .reported_playbacks
                .lock()
                .map_err(|_| anyhow::anyhow!("poisoned"))?;
            assert_eq!(guard.len(), 1);
            assert_eq!(guard[0].0.as_str(), "rep-1");
            assert_eq!(guard[0].1.len(), 16);
        }

        // Disabled via privacy config -> no additional report.
        ctrl.config.privacy.report_playback_history = false;
        ctrl.record_history_async(track, 90_000);
        tokio::time::sleep(Duration::from_millis(40)).await;
        {
            let guard = mock
                .reported_playbacks
                .lock()
                .map_err(|_| anyhow::anyhow!("poisoned"))?;
            assert_eq!(guard.len(), 1);
        }

        ctrl.persist_tx.take();
        ctrl.secret_tx.take();
        ctrl.auth_tx.take();
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }
}
