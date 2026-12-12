use std::sync::Arc;

use flume::Sender;
use pear_audio::DspCommand;
use pear_core::{AppCommand, AppEvent, EventBus};
use pear_storage::{CoverCache, SecretVault, StorageDb};
use pear_ytm::YtmProvider;
use reqwest::Client;
use tokio::runtime::Handle;
use tracing::debug;

use crate::schema::{PluginSettings, SettingField};

/// High-level functional group for displaying plugins in the Plugins Manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PluginCategory {
    Playback,
    AudioDsp,
    Ui,
    Integrations,
    Utilities,
}

impl PluginCategory {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Playback => "Playback",
            Self::AudioDsp => "Audio DSP",
            Self::Ui => "UI",
            Self::Integrations => "Integrations",
            Self::Utilities => "Utilities",
        }
    }
}

/// Optional real-time DSP pipeline slot owned by a plugin.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum DspSlot {
    #[default]
    None,
    Equalizer,
    Compressor,
    Crossfade,
    SilenceSkip,
    VolumeCurve,
    PlaybackSpeed,
}

/// Optional UI extension slot provided by a plugin.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum UiSlot {
    #[default]
    None,
    RightPanelLyrics,
    PlayerBarControl,
    AudioVisualizerCanvas,
    TrackContextAction,
}

/// Static metadata describing a registered plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PluginMeta {
    pub id: &'static str,
    pub name: &'static str,
    pub category: PluginCategory,
    pub description: &'static str,
    pub default_enabled: bool,
    pub dsp_slot: DspSlot,
    pub ui_slot: UiSlot,
}

/// Host runtime context passed into plugin lifecycle and event hooks.
#[derive(Clone)]
pub struct PluginContext {
    bus: EventBus,
    dsp_tx: Option<Sender<DspCommand>>,
    runtime: Option<Handle>,
    http_client: Client,
    ytm_provider: Option<Arc<dyn YtmProvider>>,
    db: Option<StorageDb>,
    secrets: Option<SecretVault>,
    cover_cache: Option<CoverCache>,
}

impl PluginContext {
    #[must_use]
    pub fn new(bus: EventBus, dsp_tx: Option<Sender<DspCommand>>) -> Self {
        Self {
            bus,
            dsp_tx,
            runtime: None,
            http_client: Client::new(),
            ytm_provider: None,
            db: None,
            secrets: None,
            cover_cache: None,
        }
    }

    #[must_use]
    pub fn with_runtime(mut self, runtime: Handle) -> Self {
        self.runtime = Some(runtime);
        self
    }

    #[must_use]
    pub fn with_http_client(mut self, http_client: Client) -> Self {
        self.http_client = http_client;
        self
    }

    #[must_use]
    pub fn with_ytm_provider(mut self, ytm_provider: Arc<dyn YtmProvider>) -> Self {
        self.ytm_provider = Some(ytm_provider);
        self
    }

    #[must_use]
    pub fn with_db(mut self, db: StorageDb) -> Self {
        self.db = Some(db);
        self
    }

    #[must_use]
    pub fn with_secrets(mut self, secrets: SecretVault) -> Self {
        self.secrets = Some(secrets);
        self
    }

    #[must_use]
    pub fn with_cover_cache(mut self, cover_cache: CoverCache) -> Self {
        self.cover_cache = Some(cover_cache);
        self
    }

    /// Returns the background Tokio runtime handle when attached by the host.
    #[must_use]
    pub fn runtime(&self) -> Option<&Handle> {
        self.runtime.as_ref()
    }

    /// Returns the shared HTTP client for plugin network requests.
    #[must_use]
    pub fn http_client(&self) -> &Client {
        &self.http_client
    }

    /// Returns the YouTube Music provider when attached by the host.
    #[must_use]
    pub fn ytm_provider(&self) -> Option<&Arc<dyn YtmProvider>> {
        self.ytm_provider.as_ref()
    }

    /// Returns the local SQLite database handle when attached by the host.
    #[must_use]
    pub fn db(&self) -> Option<&StorageDb> {
        self.db.as_ref()
    }

    /// Returns the system keyring vault when attached by the host.
    #[must_use]
    pub fn secrets(&self) -> Option<&SecretVault> {
        self.secrets.as_ref()
    }

    /// Returns the disk cover art cache when attached by the host.
    #[must_use]
    pub fn cover_cache(&self) -> Option<&CoverCache> {
        self.cover_cache.as_ref()
    }

    /// Sends an [`AppCommand`] to the background `AppController`.
    pub fn send_command(&self, command: AppCommand) {
        if let Err(err) = self.bus.send_command(command) {
            debug!(%err, "plugin failed to send AppCommand");
        }
    }

    /// Publishes an [`AppEvent`] to UI and other subscribers.
    pub fn publish_event(&self, event: AppEvent) {
        self.bus.publish_event(event);
    }

    /// Sends a real-time lock-free [`DspCommand`] to `pear-audio` when connected.
    pub fn send_dsp(&self, command: DspCommand) {
        if let Some(tx) = &self.dsp_tx
            && let Err(err) = tx.try_send(command)
        {
            debug!(%err, "plugin failed to send DspCommand");
        }
    }
}

/// Core contract implemented by every built-in or modular `pear-rs` plugin.
pub trait PearPlugin: Send + Sync {
    /// Static plugin identity, category, and slot declarations.
    fn meta(&self) -> PluginMeta;

    /// Typed configuration schema used to auto-generate controls in Plugins Manager.
    fn settings_schema(&self) -> &'static [SettingField] {
        &[]
    }

    /// Invoked when the plugin transitions from disabled to enabled (or at startup if enabled).
    fn on_enable(&mut self, _ctx: &PluginContext, _settings: &PluginSettings) {}

    /// Invoked when the plugin transitions from enabled to disabled (hot-toggle without restart).
    fn on_disable(&mut self, _ctx: &PluginContext) {}

    /// Optional hook invoked whenever a single setting key is updated, allowing a plugin
    /// to synchronize dependent settings (e.g. EQ preset <-> individual band gains) before
    /// `on_settings_changed` runs.
    fn on_setting_updated(&mut self, _key: &str, _settings: &mut PluginSettings) {}

    /// Invoked whenever a validated setting changes while the plugin is enabled.
    fn on_settings_changed(&mut self, _ctx: &PluginContext, _settings: &PluginSettings) {}

    /// Invoked for each broadcast [`AppEvent`] while the plugin is enabled.
    fn on_event(&mut self, _ctx: &PluginContext, _settings: &PluginSettings, _event: &AppEvent) {}
}
