//! Opt-in configuration loader for Engram Efficiency Insights (Phase 2).
//!
//! # Guarantees
//! - Tracking is **OFF by default**.
//! - `ENGRAM_INSIGHTS=0|false|off|no` acts as a hard kill switch overriding config.
//! - Explicit local opt-in requires `insights.enabled: true` in `.engram/config.yaml`
//!   (or `.engram/config.yml`).
//! - Malformed YAML or out-of-range settings fail safely **OFF** with a diagnostic.
//! - Zero network transmission under any configuration.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

pub const DEFAULT_RETENTION_DAYS: u32 = 90;
pub const MIN_RETENTION_DAYS: u32 = 1;
pub const MAX_RETENTION_DAYS: u32 = 3650;

/// Per-adapter opt-in configuration (`insights.adapters.<id>.enabled`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdapterConfig {
    #[serde(default)]
    pub enabled: bool,
}

/// Validated runtime configuration for local Efficiency Insights persistence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InsightsConfig {
    pub enabled: bool,
    pub retention_days: u32,
    #[serde(default)]
    pub adapters: BTreeMap<String, AdapterConfig>,
}

impl Default for InsightsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            retention_days: DEFAULT_RETENTION_DAYS,
            adapters: BTreeMap::new(),
        }
    }
}

impl InsightsConfig {
    /// Return `true` only when BOTH global insights tracking AND the named adapter
    /// are explicitly opted in (kill switch already forces `self.enabled == false`).
    pub fn adapter_enabled(&self, adapter_id: &str) -> bool {
        self.enabled && self.adapters.get(adapter_id).is_some_and(|cfg| cfg.enabled)
    }
}

/// Resolution outcome including any safe-fallback diagnostic message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InsightsConfigResolution {
    pub config: InsightsConfig,
    pub source: &'static str,
    pub diagnostic: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RootConfigFile {
    #[serde(default)]
    insights: Option<RawInsightsSection>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAdapterConfig {
    #[serde(default)]
    enabled: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawInsightsSection {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    retention_days: Option<u32>,
    #[serde(default)]
    adapters: Option<BTreeMap<String, RawAdapterConfig>>,
}

fn env_kill_switch_active() -> bool {
    std::env::var("ENGRAM_INSIGHTS")
        .ok()
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "off" | "no"
            )
        })
        .unwrap_or(false)
}

impl InsightsConfig {
    /// Load `.engram/config.yaml` (or `.yml`) with safe-OFF fallback on any error.
    pub fn load(root: &Path) -> InsightsConfigResolution {
        if env_kill_switch_active() {
            return InsightsConfigResolution {
                config: Self::default(),
                source: "env_kill_switch",
                diagnostic: None,
            };
        }

        let engram_dir = root.join(".engram");
        let cfg_path = if engram_dir.join("config.yaml").is_file() {
            engram_dir.join("config.yaml")
        } else if engram_dir.join("config.yml").is_file() {
            engram_dir.join("config.yml")
        } else {
            return InsightsConfigResolution {
                config: Self::default(),
                source: "default_absent",
                diagnostic: None,
            };
        };

        let content = match fs::read_to_string(&cfg_path) {
            Ok(c) => c,
            Err(e) => {
                return InsightsConfigResolution {
                    config: Self::default(),
                    source: "config_read_error_fallback_off",
                    diagnostic: Some(crate::insights::privacy::redact_diagnostic(&format!(
                        "Failed reading insights config: {e}"
                    ))),
                };
            }
        };

        Self::parse_yaml(&content)
    }

    /// Parse configuration YAML content cleanly; any invalid `insights:` block fails safely OFF.
    pub fn parse_yaml(content: &str) -> InsightsConfigResolution {
        if content.trim().is_empty() {
            return InsightsConfigResolution {
                config: Self::default(),
                source: "default_empty",
                diagnostic: None,
            };
        }

        let parsed: RootConfigFile = match serde_yaml::from_str(content) {
            Ok(p) => p,
            Err(e) => {
                return InsightsConfigResolution {
                    config: Self::default(),
                    source: "config_parse_error_fallback_off",
                    diagnostic: Some(crate::insights::privacy::redact_diagnostic(&format!(
                        "Invalid config YAML; insights disabled: {e}"
                    ))),
                };
            }
        };

        let Some(section) = parsed.insights else {
            return InsightsConfigResolution {
                config: Self::default(),
                source: "default_section_absent",
                diagnostic: None,
            };
        };

        let enabled = section.enabled.unwrap_or(false);
        let retention_days = section.retention_days.unwrap_or(DEFAULT_RETENTION_DAYS);
        if !(MIN_RETENTION_DAYS..=MAX_RETENTION_DAYS).contains(&retention_days) {
            return InsightsConfigResolution {
                config: Self::default(),
                source: "config_invalid_retention_fallback_off",
                diagnostic: Some(format!(
                    "Invalid insights.retention_days ({retention_days}); expected {MIN_RETENTION_DAYS}..={MAX_RETENTION_DAYS}; insights disabled"
                )),
            };
        }
        let mut adapters = BTreeMap::new();
        if let Some(raw_adapters) = section.adapters {
            for (k, v) in raw_adapters {
                let key = k.trim();
                if key.is_empty()
                    || key.len() > 64
                    || !key
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                {
                    return InsightsConfigResolution {
                        config: Self::default(),
                        source: "config_invalid_adapter_fallback_off",
                        diagnostic: Some(crate::insights::privacy::redact_diagnostic(&format!(
                            "Invalid insights.adapters key '{key}'; insights disabled"
                        ))),
                    };
                }
                let norm = key.to_ascii_lowercase();
                if adapters.contains_key(&norm) {
                    return InsightsConfigResolution {
                        config: Self::default(),
                        source: "config_duplicate_adapter_key_fallback_off",
                        diagnostic: Some(format!(
                            "Duplicate insights.adapters key '{norm}'; insights disabled"
                        )),
                    };
                }
                adapters.insert(
                    norm,
                    AdapterConfig {
                        enabled: v.enabled.unwrap_or(false),
                    },
                );
            }
        }

        InsightsConfigResolution {
            config: Self {
                enabled,
                retention_days,
                adapters,
            },
            source: if enabled {
                "config_opted_in"
            } else {
                "config_disabled"
            },
            diagnostic: None,
        }
    }
}
