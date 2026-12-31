//! Opt-in configuration loader for Engram Efficiency Insights (Phase 2).
//!
//! # Guarantees
//! - Tracking is **OFF by default**.
//! - `ENGRAM_INSIGHTS=0|false|off|no` acts as a hard kill switch overriding config on every call.
//! - Bounded, thread-safe in-process cache (`MAX_CACHE_ENTRIES = 64`, LRU eviction) eliminates
//!   repeated file opens and YAML parsing across hot paths.
//! - Same-size / coarse-mtime protection: files modified within `RACY_WINDOW_SECS` (2s) re-verify
//!   their SHA-256 content digest before skipping YAML parsing, then promote to `stat`-only once
//!   settled (`now >= mtime + 2s` with matching digest). Explicit writes via CLI helpers also
//!   invalidate the entry immediately. Limitation: on filesystems without kernel `ctime`, an
//!   external same-size rewrite >2s later that manually preserves the prior `mtime` timestamp
//!   cannot be detected by `stat` alone.
//! - Explicit local opt-in requires `insights.enabled: true` in `.engram/config.yaml`
//!   (or `.engram/config.yml`).
//! - Malformed YAML, oversized config (>1 MiB), or out-of-range settings fail safely **OFF**
//!   with a diagnostic.
//! - Zero network transmission under any configuration.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime};

pub const DEFAULT_RETENTION_DAYS: u32 = 90;
pub const MIN_RETENTION_DAYS: u32 = 1;
pub const MAX_RETENTION_DAYS: u32 = 3650;

const MAX_CACHE_ENTRIES: usize = 64;
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;
const RACY_WINDOW: Duration = Duration::from_secs(2);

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConfigFileKind {
    Yaml,
    Yml,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    kind: ConfigFileKind,
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(windows)]
    creation_time: u64,
    #[cfg(unix)]
    ctime_sec: i64,
    #[cfg(unix)]
    ctime_nsec: i64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    dev: u64,
}

impl FileStamp {
    fn from_metadata(kind: ConfigFileKind, meta: &fs::Metadata) -> Self {
        #[cfg(windows)]
        let creation_time = {
            use std::os::windows::fs::MetadataExt;
            meta.creation_time()
        };
        #[cfg(unix)]
        let (ctime_sec, ctime_nsec, ino, dev) = {
            use std::os::unix::fs::MetadataExt;
            (meta.ctime(), meta.ctime_nsec(), meta.ino(), meta.dev())
        };
        Self {
            kind,
            len: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(windows)]
            creation_time,
            #[cfg(unix)]
            ctime_sec,
            #[cfg(unix)]
            ctime_nsec,
            #[cfg(unix)]
            ino,
            #[cfg(unix)]
            dev,
        }
    }
}

#[derive(Debug, Clone)]
enum CachedConfigState {
    Absent,
    Active {
        stamp: FileStamp,
        content_sha256: [u8; 32],
        verified_stat_only: bool,
        resolution: InsightsConfigResolution,
    },
}

#[derive(Debug, Clone)]
struct CacheEntry {
    state: CachedConfigState,
    last_used_seq: u64,
}

#[doc(hidden)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InsightsConfigCacheStats {
    pub entries: usize,
    pub hits_stat: u64,
    pub hits_digest: u64,
    pub hits_absent: u64,
    pub misses_reload: u64,
    pub misses_absent: u64,
    pub evictions: u64,
}

#[derive(Default)]
struct ConfigCache {
    entries: HashMap<PathBuf, CacheEntry>,
    next_seq: u64,
    generation: u64,
    stats: InsightsConfigCacheStats,
}

impl ConfigCache {
    fn touch_seq(&mut self) -> u64 {
        self.next_seq = self.next_seq.wrapping_add(1);
        self.next_seq
    }

    fn insert_lru(&mut self, key: PathBuf, state: CachedConfigState) {
        if !self.entries.contains_key(&key)
            && self.entries.len() >= MAX_CACHE_ENTRIES
            && let Some(evict_key) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used_seq)
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&evict_key);
            self.stats.evictions += 1;
        }
        let seq = self.touch_seq();
        self.entries.insert(
            key,
            CacheEntry {
                state,
                last_used_seq: seq,
            },
        );
        self.stats.entries = self.entries.len();
    }

    fn invalidate(&mut self, key: &Path) {
        self.generation = self.generation.wrapping_add(1);
        self.entries.remove(key);
        self.stats.entries = self.entries.len();
    }

    fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.entries.clear();
        self.next_seq = 0;
        self.stats = InsightsConfigCacheStats::default();
    }
}

static CONFIG_CACHE: LazyLock<Mutex<ConfigCache>> =
    LazyLock::new(|| Mutex::new(ConfigCache::default()));

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn cache_key(root: &Path) -> PathBuf {
    let abs = if root.is_absolute() {
        root.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(root)
    } else {
        root.to_path_buf()
    };
    normalize_path(&abs)
}

enum ConfigProbe {
    Absent,
    File(ConfigFileKind, PathBuf, FileStamp),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeHint {
    Absent,
    Yaml,
    Yml,
}

fn probe_active_config(root: &Path, hint: Option<ProbeHint>) -> ConfigProbe {
    let engram_dir = root.join(".engram");
    if matches!(hint, Some(ProbeHint::Absent))
        && !fs::metadata(&engram_dir).is_ok_and(|m| m.is_dir())
    {
        return ConfigProbe::Absent;
    }
    let yaml_path = engram_dir.join("config.yaml");
    if let Ok(meta) = fs::metadata(&yaml_path)
        && meta.is_file()
    {
        return ConfigProbe::File(
            ConfigFileKind::Yaml,
            yaml_path,
            FileStamp::from_metadata(ConfigFileKind::Yaml, &meta),
        );
    }
    if matches!(hint, Some(ProbeHint::Yaml) | None)
        && !fs::metadata(&engram_dir).is_ok_and(|m| m.is_dir())
    {
        return ConfigProbe::Absent;
    }
    let yml_path = engram_dir.join("config.yml");
    if let Ok(meta) = fs::metadata(&yml_path)
        && meta.is_file()
    {
        return ConfigProbe::File(
            ConfigFileKind::Yml,
            yml_path,
            FileStamp::from_metadata(ConfigFileKind::Yml, &meta),
        );
    }
    ConfigProbe::Absent
}

fn is_settled(modified: Option<SystemTime>, now: SystemTime) -> bool {
    modified.is_some_and(|mt| now.duration_since(mt).is_ok_and(|age| age >= RACY_WINDOW))
}

fn read_bounded_bytes(path: &Path) -> Result<Vec<u8>, InsightsConfigResolution> {
    let file = fs::File::open(path).map_err(|e| InsightsConfigResolution {
        config: InsightsConfig::default(),
        source: "config_read_error_fallback_off",
        diagnostic: Some(crate::insights::privacy::redact_diagnostic(&format!(
            "Failed reading insights config: {e}"
        ))),
    })?;
    let mut limited = file.take(MAX_CONFIG_BYTES + 1);
    let mut buf = Vec::new();
    limited
        .read_to_end(&mut buf)
        .map_err(|e| InsightsConfigResolution {
            config: InsightsConfig::default(),
            source: "config_read_error_fallback_off",
            diagnostic: Some(crate::insights::privacy::redact_diagnostic(&format!(
                "Failed reading insights config: {e}"
            ))),
        })?;
    if buf.len() as u64 > MAX_CONFIG_BYTES {
        return Err(InsightsConfigResolution {
            config: InsightsConfig::default(),
            source: "config_read_error_fallback_off",
            diagnostic: Some(format!(
                "Insights config exceeds {MAX_CONFIG_BYTES} byte limit; insights disabled"
            )),
        });
    }
    Ok(buf)
}

fn hash_bytes(bytes: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(bytes);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn parse_config_bytes(bytes: &[u8]) -> InsightsConfigResolution {
    match std::str::from_utf8(bytes) {
        Ok(content) => InsightsConfig::parse_yaml(content),
        Err(e) => InsightsConfigResolution {
            config: InsightsConfig::default(),
            source: "config_read_error_fallback_off",
            diagnostic: Some(crate::insights::privacy::redact_diagnostic(&format!(
                "Failed reading insights config: {e}"
            ))),
        },
    }
}

enum CacheProbeAction {
    Reprobe,
    Hit(InsightsConfigResolution),
    VerifyDigestOrParse {
        start_gen: u64,
        cached_digest: [u8; 32],
        cached_resolution: InsightsConfigResolution,
    },
    FullLoad {
        start_gen: u64,
        prev_digest: Option<([u8; 32], InsightsConfigResolution)>,
    },
}

impl InsightsConfig {
    /// Remove any cached configuration entry for `root` (e.g. immediately after updating config on disk).
    pub(crate) fn invalidate_cache(root: &Path) {
        let key = cache_key(root);
        let mut cache = CONFIG_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        cache.invalidate(&key);
    }

    #[doc(hidden)]
    pub fn clear_cache() {
        let mut cache = CONFIG_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        cache.clear();
    }

    #[doc(hidden)]
    pub fn cache_stats() -> InsightsConfigCacheStats {
        let cache = CONFIG_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        cache.stats.clone()
    }

    /// Load `.engram/config.yaml` (or `.yml`) with safe-OFF fallback on any error.
    pub fn load(root: &Path) -> InsightsConfigResolution {
        if env_kill_switch_active() {
            return InsightsConfigResolution {
                config: Self::default(),
                source: "env_kill_switch",
                diagnostic: None,
            };
        }

        let key = cache_key(root);
        for _attempt in 0..3 {
            let (hint, probe_start_gen) = {
                let cache = CONFIG_CACHE.lock().unwrap_or_else(|e| e.into_inner());
                let hint = cache.entries.get(&key).map(|e| match &e.state {
                    CachedConfigState::Absent => ProbeHint::Absent,
                    CachedConfigState::Active { stamp, .. } => match stamp.kind {
                        ConfigFileKind::Yaml => ProbeHint::Yaml,
                        ConfigFileKind::Yml => ProbeHint::Yml,
                    },
                });
                (hint, cache.generation)
            };
            let probe = probe_active_config(root, hint);

            match probe {
                ConfigProbe::Absent => {
                    let mut cache = CONFIG_CACHE.lock().unwrap_or_else(|e| e.into_inner());
                    if cache.generation != probe_start_gen {
                        continue;
                    }
                    let res = InsightsConfigResolution {
                        config: Self::default(),
                        source: "default_absent",
                        diagnostic: None,
                    };
                    if let Some(entry) = cache.entries.get(&key)
                        && matches!(entry.state, CachedConfigState::Absent)
                    {
                        let seq = cache.touch_seq();
                        if let Some(e) = cache.entries.get_mut(&key) {
                            e.last_used_seq = seq;
                        }
                        cache.stats.hits_absent += 1;
                        return res;
                    }
                    cache.stats.misses_absent += 1;
                    cache.insert_lru(key, CachedConfigState::Absent);
                    return res;
                }
                ConfigProbe::File(_kind, cfg_path, stamp) => {
                    let now = SystemTime::now();
                    let action = {
                        let mut cache = CONFIG_CACHE.lock().unwrap_or_else(|e| e.into_inner());
                        if cache.generation != probe_start_gen {
                            CacheProbeAction::Reprobe
                        } else {
                            match cache.entries.get(&key).map(|e| &e.state) {
                                Some(CachedConfigState::Active {
                                    stamp: cached_stamp,
                                    content_sha256,
                                    verified_stat_only,
                                    resolution,
                                }) if cached_stamp == &stamp => {
                                    if *verified_stat_only && is_settled(stamp.modified, now) {
                                        let res = resolution.clone();
                                        let seq = cache.touch_seq();
                                        if let Some(e) = cache.entries.get_mut(&key) {
                                            e.last_used_seq = seq;
                                        }
                                        cache.stats.hits_stat += 1;
                                        CacheProbeAction::Hit(res)
                                    } else {
                                        CacheProbeAction::VerifyDigestOrParse {
                                            start_gen: probe_start_gen,
                                            cached_digest: *content_sha256,
                                            cached_resolution: resolution.clone(),
                                        }
                                    }
                                }
                                Some(CachedConfigState::Active {
                                    content_sha256,
                                    resolution,
                                    ..
                                }) => CacheProbeAction::FullLoad {
                                    start_gen: probe_start_gen,
                                    prev_digest: Some((*content_sha256, resolution.clone())),
                                },
                                _ => CacheProbeAction::FullLoad {
                                    start_gen: probe_start_gen,
                                    prev_digest: None,
                                },
                            }
                        }
                    };

                    match action {
                        CacheProbeAction::Reprobe => continue,
                        CacheProbeAction::Hit(res) => return res,
                        CacheProbeAction::VerifyDigestOrParse {
                            start_gen,
                            cached_digest,
                            cached_resolution,
                        } => {
                            let bytes = match read_bounded_bytes(&cfg_path) {
                                Ok(b) => b,
                                Err(err_res) => {
                                    let mut cache =
                                        CONFIG_CACHE.lock().unwrap_or_else(|e| e.into_inner());
                                    cache.invalidate(&key);
                                    return err_res;
                                }
                            };
                            let digest = hash_bytes(&bytes);
                            let settled_now = is_settled(stamp.modified, SystemTime::now());
                            if digest == cached_digest {
                                let mut cache =
                                    CONFIG_CACHE.lock().unwrap_or_else(|e| e.into_inner());
                                if cache.generation != start_gen {
                                    continue;
                                }
                                cache.stats.hits_digest += 1;
                                cache.insert_lru(
                                    key,
                                    CachedConfigState::Active {
                                        stamp,
                                        content_sha256: cached_digest,
                                        verified_stat_only: settled_now,
                                        resolution: cached_resolution.clone(),
                                    },
                                );
                                return cached_resolution;
                            }
                            let resolution = parse_config_bytes(&bytes);
                            let mut cache = CONFIG_CACHE.lock().unwrap_or_else(|e| e.into_inner());
                            if cache.generation != start_gen {
                                continue;
                            }
                            cache.stats.misses_reload += 1;
                            cache.insert_lru(
                                key,
                                CachedConfigState::Active {
                                    stamp,
                                    content_sha256: digest,
                                    verified_stat_only: settled_now,
                                    resolution: resolution.clone(),
                                },
                            );
                            return resolution;
                        }
                        CacheProbeAction::FullLoad {
                            start_gen,
                            prev_digest,
                        } => {
                            let bytes = match read_bounded_bytes(&cfg_path) {
                                Ok(b) => b,
                                Err(err_res) => {
                                    let mut cache =
                                        CONFIG_CACHE.lock().unwrap_or_else(|e| e.into_inner());
                                    cache.invalidate(&key);
                                    return err_res;
                                }
                            };
                            let digest = hash_bytes(&bytes);
                            let settled_now = is_settled(stamp.modified, SystemTime::now());
                            if let Some((prev_hash, prev_res)) = prev_digest
                                && prev_hash == digest
                            {
                                let mut cache =
                                    CONFIG_CACHE.lock().unwrap_or_else(|e| e.into_inner());
                                if cache.generation != start_gen {
                                    continue;
                                }
                                cache.stats.hits_digest += 1;
                                cache.insert_lru(
                                    key,
                                    CachedConfigState::Active {
                                        stamp,
                                        content_sha256: digest,
                                        verified_stat_only: settled_now,
                                        resolution: prev_res.clone(),
                                    },
                                );
                                return prev_res;
                            }
                            let resolution = parse_config_bytes(&bytes);
                            let mut cache = CONFIG_CACHE.lock().unwrap_or_else(|e| e.into_inner());
                            if cache.generation != start_gen {
                                continue;
                            }
                            cache.stats.misses_reload += 1;
                            cache.insert_lru(
                                key,
                                CachedConfigState::Active {
                                    stamp,
                                    content_sha256: digest,
                                    verified_stat_only: settled_now,
                                    resolution: resolution.clone(),
                                },
                            );
                            return resolution;
                        }
                    }
                }
            }
        }

        match probe_active_config(root, None) {
            ConfigProbe::Absent => InsightsConfigResolution {
                config: Self::default(),
                source: "default_absent",
                diagnostic: None,
            },
            ConfigProbe::File(_kind, cfg_path, _stamp) => match read_bounded_bytes(&cfg_path) {
                Ok(bytes) => parse_config_bytes(&bytes),
                Err(err_res) => err_res,
            },
        }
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
