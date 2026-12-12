use pear_core::{AppConfig, AppEvent, PluginsConfig, Track};
use serde_json::Value;

use crate::error::{PluginError, PluginResult};
use crate::plugin::{PearPlugin, PluginContext, PluginMeta};
use crate::schema::{PluginSettings, SettingField, SettingKind};

/// Snapshot of a plugin's metadata, schema, enabled state, and current settings for UI rendering.
#[derive(Debug, Clone)]
pub struct PluginDescriptor {
    pub meta: PluginMeta,
    pub schema: &'static [SettingField],
    pub enabled: bool,
    pub settings: PluginSettings,
}

struct RegisteredPlugin {
    plugin: Box<dyn PearPlugin>,
    enabled: bool,
    settings: PluginSettings,
}

/// Orchestrates plugin lifecycle, hot-toggling without restart, settings validation, and events.
#[derive(Default)]
pub struct PluginManager {
    entries: Vec<RegisteredPlugin>,
    last_track: Option<Track>,
}

impl PluginManager {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a plugin using its schema defaults and `meta().default_enabled`.
    pub fn register(&mut self, plugin: Box<dyn PearPlugin>) {
        let meta = plugin.meta();
        let settings = PluginSettings::from_schema(plugin.settings_schema());
        self.entries.push(RegisteredPlugin {
            plugin,
            enabled: false,
            settings,
        });
        // Keep initial enabled flag false until `apply_config` activates enabled plugins.
        let _ = meta;
    }

    /// Applies persisted [`AppConfig`] states and settings, invoking `on_enable` for active plugins.
    pub fn apply_config(&mut self, config: &AppConfig, ctx: &PluginContext) {
        for entry in &mut self.entries {
            let meta = entry.plugin.meta();
            let schema = entry.plugin.settings_schema();
            let mut has_settings = false;
            if let Some(raw_settings) = config.plugins.settings.get(meta.id) {
                entry.settings.merge_json(meta.id, schema, raw_settings);
                has_settings = true;
            }
            let desired = config.is_plugin_enabled(meta.id, meta.default_enabled);
            if desired && !entry.enabled {
                entry.enabled = true;
                entry.plugin.on_enable(ctx, &entry.settings);
            } else if !desired && entry.enabled {
                entry.enabled = false;
                entry.plugin.on_disable(ctx);
            } else if desired && entry.enabled && has_settings {
                entry.plugin.on_settings_changed(ctx, &entry.settings);
            }
        }
    }

    /// Hot-toggles a plugin without restarting the application.
    ///
    /// Returns `Ok(true)` if the enabled state changed, or `Ok(false)` if unchanged.
    pub fn set_enabled(
        &mut self,
        plugin_id: &str,
        enabled: bool,
        ctx: &PluginContext,
    ) -> PluginResult<bool> {
        let last_track = if enabled { self.last_track.clone() } else { None };
        let entry = self
            .entries
            .iter_mut()
            .find(|e| e.plugin.meta().id == plugin_id)
            .ok_or_else(|| PluginError::NotFound(plugin_id.to_owned()))?;

        if entry.enabled == enabled {
            return Ok(false);
        }

        entry.enabled = enabled;
        if enabled {
            entry.plugin.on_enable(ctx, &entry.settings);
            if let Some(track) = last_track {
                let replay = AppEvent::TrackChanged(Some(track));
                entry.plugin.on_event(ctx, &entry.settings, &replay);
            }
        } else {
            entry.plugin.on_disable(ctx);
        }
        Ok(true)
    }

    /// Validates, normalizes, and applies a single typed setting for `plugin_id`.
    pub fn update_setting(
        &mut self,
        plugin_id: &str,
        key: &str,
        value: Value,
        ctx: &PluginContext,
    ) -> PluginResult<Value> {
        let entry = self
            .entries
            .iter_mut()
            .find(|e| e.plugin.meta().id == plugin_id)
            .ok_or_else(|| PluginError::NotFound(plugin_id.to_owned()))?;

        let field = entry
            .plugin
            .settings_schema()
            .iter()
            .find(|f| f.key == key)
            .ok_or_else(|| PluginError::InvalidSetting {
                plugin_id: plugin_id.to_owned(),
                key: key.to_owned(),
                reason: "unknown setting key".to_owned(),
            })?;

        let validated = field.validate(plugin_id, value)?;
        entry.settings.set_raw(key, validated.clone());
        entry.plugin.on_setting_updated(key, &mut entry.settings);
        if entry.enabled {
            entry.plugin.on_settings_changed(ctx, &entry.settings);
        }
        Ok(validated)
    }

    /// Notifies an enabled plugin that its settings or keyring-backed secrets changed.
    pub fn notify_settings_changed(&mut self, plugin_id: &str, ctx: &PluginContext) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|e| e.plugin.meta().id == plugin_id)
            && entry.enabled
        {
            entry.plugin.on_settings_changed(ctx, &entry.settings);
        }
    }

    /// Disables all currently enabled plugins (used during graceful shutdown).
    pub fn disable_all(&mut self, ctx: &PluginContext) {
        for entry in &mut self.entries {
            if entry.enabled {
                entry.enabled = false;
                entry.plugin.on_disable(ctx);
            }
        }
    }

    /// Dispatches an [`AppEvent`] to all currently enabled plugins.
    pub fn dispatch_event(&mut self, event: &AppEvent, ctx: &PluginContext) {
        if let AppEvent::TrackChanged(track) = event {
            self.last_track = track.clone();
        }
        for entry in &mut self.entries {
            if entry.enabled {
                entry.plugin.on_event(ctx, &entry.settings, event);
            }
        }
    }

    /// Returns `true` if the plugin with `plugin_id` is currently enabled.
    #[must_use]
    pub fn is_enabled(&self, plugin_id: &str) -> bool {
        self.entries
            .iter()
            .find(|e| e.plugin.meta().id == plugin_id)
            .is_some_and(|e| e.enabled)
    }

    /// Returns the current validated settings bag for `plugin_id`, if registered.
    #[must_use]
    pub fn settings(&self, plugin_id: &str) -> Option<&PluginSettings> {
        self.entries
            .iter()
            .find(|e| e.plugin.meta().id == plugin_id)
            .map(|e| &e.settings)
    }

    /// Returns UI-ready descriptors for all registered plugins in registration order.
    #[must_use]
    pub fn descriptors(&self) -> Vec<PluginDescriptor> {
        self.entries
            .iter()
            .map(|entry| PluginDescriptor {
                meta: entry.plugin.meta(),
                schema: entry.plugin.settings_schema(),
                enabled: entry.enabled,
                settings: entry.settings.clone(),
            })
            .collect()
    }

    /// Exports current enabled flags and settings into [`PluginsConfig`] for persistence.
    ///
    /// Secret text fields (`SettingKind::Text { secret: true, .. }`) are stripped so
    /// secrets are never written to `config.toml` or `settings.json`.
    #[must_use]
    pub fn export_config(&self) -> PluginsConfig {
        let mut cfg = PluginsConfig::default();
        for entry in &self.entries {
            let id = entry.plugin.meta().id.to_owned();
            cfg.enabled.insert(id.clone(), entry.enabled);
            let schema = entry.plugin.settings_schema();
            if !schema.is_empty() {
                let mut value = entry.settings.to_json_value();
                if let Some(map) = value.as_object_mut() {
                    for field in schema {
                        if matches!(field.kind, SettingKind::Text { secret: true, .. }) {
                            map.remove(field.key);
                        }
                    }
                }
                cfg.settings.insert(id, value);
            }
        }
        cfg
    }
}
