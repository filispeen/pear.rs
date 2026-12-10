use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{PluginError, PluginResult};

/// Typed schema definition for a single plugin setting control.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SettingKind {
    Bool {
        default: bool,
    },
    Float {
        default: f64,
        min: f64,
        max: f64,
        step: f64,
        unit: &'static str,
    },
    Int {
        default: i64,
        min: i64,
        max: i64,
        step: i64,
        unit: &'static str,
    },
    Select {
        default: &'static str,
        options: &'static [&'static str],
    },
    Text {
        default: &'static str,
        placeholder: &'static str,
        secret: bool,
    },
}

/// Metadata for a plugin configuration field used to auto-generate settings UI.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SettingField {
    pub key: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub kind: SettingKind,
}

impl SettingField {
    /// Returns the default JSON value for this field.
    #[must_use]
    pub fn default_value(&self) -> Value {
        match self.kind {
            SettingKind::Bool { default } => Value::Bool(default),
            SettingKind::Float { default, .. } => serde_json::json!(default),
            SettingKind::Int { default, .. } => serde_json::json!(default),
            SettingKind::Select { default, .. } => Value::String(default.to_owned()),
            SettingKind::Text { default, .. } => Value::String(default.to_owned()),
        }
    }

    /// Validates and normalizes `raw` against this field's schema constraints.
    pub fn validate(&self, plugin_id: &str, raw: Value) -> PluginResult<Value> {
        match self.kind {
            SettingKind::Bool { .. } => raw
                .as_bool()
                .map(Value::Bool)
                .ok_or_else(|| PluginError::InvalidSetting {
                    plugin_id: plugin_id.to_owned(),
                    key: self.key.to_owned(),
                    reason: "expected boolean".to_owned(),
                }),
            SettingKind::Float { min, max, .. } => {
                let Some(val) = raw.as_f64() else {
                    return Err(PluginError::InvalidSetting {
                        plugin_id: plugin_id.to_owned(),
                        key: self.key.to_owned(),
                        reason: "expected number".to_owned(),
                    });
                };
                if !val.is_finite() {
                    return Err(PluginError::InvalidSetting {
                        plugin_id: plugin_id.to_owned(),
                        key: self.key.to_owned(),
                        reason: "value must be finite".to_owned(),
                    });
                }
                Ok(serde_json::json!(val.clamp(min, max)))
            }
            SettingKind::Int { min, max, .. } => {
                let Some(val) = raw.as_i64() else {
                    return Err(PluginError::InvalidSetting {
                        plugin_id: plugin_id.to_owned(),
                        key: self.key.to_owned(),
                        reason: "expected integer".to_owned(),
                    });
                };
                Ok(serde_json::json!(val.clamp(min, max)))
            }
            SettingKind::Select { options, .. } => {
                let Some(s) = raw.as_str() else {
                    return Err(PluginError::InvalidSetting {
                        plugin_id: plugin_id.to_owned(),
                        key: self.key.to_owned(),
                        reason: "expected string option".to_owned(),
                    });
                };
                if !options.contains(&s) {
                    return Err(PluginError::InvalidSetting {
                        plugin_id: plugin_id.to_owned(),
                        key: self.key.to_owned(),
                        reason: format!("unsupported option '{s}'"),
                    });
                }
                Ok(Value::String(s.to_owned()))
            }
            SettingKind::Text { .. } => raw
                .as_str()
                .map(|s| Value::String(s.to_owned()))
                .ok_or_else(|| PluginError::InvalidSetting {
                    plugin_id: plugin_id.to_owned(),
                    key: self.key.to_owned(),
                    reason: "expected string".to_owned(),
                }),
        }
    }
}

/// Runtime key-value settings bag for a single plugin.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PluginSettings {
    values: Map<String, Value>,
}

impl PluginSettings {
    /// Creates a new settings bag initialized with defaults from `schema`.
    #[must_use]
    pub fn from_schema(schema: &[SettingField]) -> Self {
        let mut values = Map::new();
        for field in schema {
            values.insert(field.key.to_owned(), field.default_value());
        }
        Self { values }
    }

    /// Merges persisted JSON object values into the settings bag, validating against `schema`.
    pub fn merge_json(&mut self, plugin_id: &str, schema: &[SettingField], raw: &Value) {
        let Some(obj) = raw.as_object() else {
            return;
        };
        for field in schema {
            if let Some(val) = obj.get(field.key)
                && let Ok(validated) = field.validate(plugin_id, val.clone())
            {
                self.values.insert(field.key.to_owned(), validated);
            }
        }
    }

    /// Returns a cloned JSON object representation suitable for `AppConfig::plugins.settings`.
    #[must_use]
    pub fn to_json_value(&self) -> Value {
        Value::Object(self.values.clone())
    }

    pub fn set_raw(&mut self, key: impl Into<String>, value: Value) {
        self.values.insert(key.into(), value);
    }

    #[must_use]
    pub fn get_bool(&self, key: &str, default: bool) -> bool {
        self.values
            .get(key)
            .and_then(Value::as_bool)
            .unwrap_or(default)
    }

    #[must_use]
    pub fn get_f64(&self, key: &str, default: f64) -> f64 {
        self.values
            .get(key)
            .and_then(Value::as_f64)
            .unwrap_or(default)
    }

    #[must_use]
    pub fn get_i64(&self, key: &str, default: i64) -> i64 {
        self.values
            .get(key)
            .and_then(Value::as_i64)
            .unwrap_or(default)
    }

    #[must_use]
    pub fn get_str<'a>(&'a self, key: &str, default: &'a str) -> &'a str {
        self.values
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or(default)
    }
}
