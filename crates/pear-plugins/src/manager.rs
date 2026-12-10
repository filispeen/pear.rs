use pear_core::{AppConfig, AppEvent, PluginsConfig};
use serde_json::Value;

use crate::error::{PluginError, PluginResult};
use crate::plugin::{PearPlugin, PluginContext, PluginMeta};
use crate::schema::{PluginSettings, SettingField};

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
            if let Some(raw_settings) = config.plugins.settings.get(meta.id) {
                entry.settings.merge_json(meta.id, schema, raw_settings);
            }
            let desired = config.is_plugin_enabled(meta.id, meta.default_enabled);
            if desired && !entry.enabled {
                entry.enabled = true;
                entry.plugin.on_enable(ctx, &entry.settings);
            } else if !desired && entry.enabled {
                entry.enabled = false;
                entry.plugin.on_disable(ctx);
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
        if entry.enabled {
            entry.plugin.on_settings_changed(ctx, &entry.settings);
        }
        Ok(validated)
    }

    /// Dispatches an [`AppEvent`] to all currently enabled plugins.
    pub fn dispatch_event(&mut self, event: &AppEvent, ctx: &PluginContext) {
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
    #[must_use]
    pub fn export_config(&self) -> PluginsConfig {
        let mut cfg = PluginsConfig::default();
        for entry in &self.entries {
            let id = entry.plugin.meta().id.to_owned();
            cfg.enabled.insert(id.clone(), entry.enabled);
            if !entry.plugin.settings_schema().is_empty() {
                cfg.settings.insert(id, entry.settings.to_json_value());
            }
        }
        cfg
    }
}
