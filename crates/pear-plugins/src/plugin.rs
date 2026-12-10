use flume::Sender;
use pear_audio::DspCommand;
use pear_core::{AppCommand, AppEvent, EventBus};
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
}

impl PluginContext {
    #[must_use]
    pub fn new(bus: EventBus, dsp_tx: Option<Sender<DspCommand>>) -> Self {
        Self { bus, dsp_tx }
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

    /// Invoked whenever a validated setting changes while the plugin is enabled.
    fn on_settings_changed(&mut self, _ctx: &PluginContext, _settings: &PluginSettings) {}

    /// Invoked for each broadcast [`AppEvent`] while the plugin is enabled.
    fn on_event(&mut self, _ctx: &PluginContext, _settings: &PluginSettings, _event: &AppEvent) {}
}
