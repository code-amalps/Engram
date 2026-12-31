//! Dedicated single-test integration binary for dynamic `ENGRAM_INSIGHTS`
//! kill-switch testing over a warm cached configuration (safe for Rust 2024 `env::set_var`).

use engram::insights::InsightsConfig;
use std::fs;
use std::process::Command;
use std::time::{Duration, SystemTime};
use uuid::Uuid;

struct EnvVarGuard {
    key: &'static str,
    prev: Option<String>,
}

impl EnvVarGuard {
    fn set(key: &'static str, val: &str) -> Self {
        let prev = std::env::var(key).ok();
        // SAFETY: This integration binary contains a single `#[test]`, so no sibling
        // test threads execute concurrently while mutating process environment variables.
        unsafe {
            std::env::set_var(key, val);
        }
        Self { key, prev }
    }

    fn set_now(&self, val: &str) {
        // SAFETY: Same single-test binary isolation invariant.
        unsafe {
            std::env::set_var(self.key, val);
        }
    }

    fn remove_now(&self) {
        // SAFETY: Same single-test binary isolation invariant.
        unsafe {
            std::env::remove_var(self.key);
        }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        // SAFETY: Restores original environment variable state on unwind or exit.
        unsafe {
            match &self.prev {
                Some(v) => std::env::set_var(self.key, v),
                None => std::env::remove_var(self.key),
            }
        }
    }
}

#[test]
fn env_kill_switch_overrides_warm_stat_cached_config_and_restores() {
    let dir = std::env::temp_dir().join(format!("engram_lim_ei4_killswitch_{}", Uuid::new_v4()));
    fs::create_dir_all(dir.join(".engram")).unwrap();
    let cfg_path = dir.join(".engram/config.yaml");
    fs::write(
        &cfg_path,
        "insights:\n  enabled: true\n  retention_days: 77\n",
    )
    .unwrap();
    let aged = SystemTime::now() - Duration::from_secs(10);
    fs::OpenOptions::new()
        .write(true)
        .open(&cfg_path)
        .unwrap()
        .set_modified(aged)
        .unwrap();

    InsightsConfig::clear_cache();
    let guard = EnvVarGuard::set("ENGRAM_INSIGHTS", "1");

    // Populate warm cache and settle to stat-only hits.
    let res1 = InsightsConfig::load(&dir);
    assert!(res1.config.enabled);
    assert_eq!(res1.config.retention_days, 77);
    assert_eq!(res1.source, "config_opted_in");

    let res2 = InsightsConfig::load(&dir);
    assert!(res2.config.enabled);
    assert!(InsightsConfig::cache_stats().hits_stat >= 1);

    // Every kill-switch value must bypass the warm cache dynamically.
    for val in ["0", "false", "FALSE", "off", "no"] {
        guard.set_now(val);
        let killed = InsightsConfig::load(&dir);
        assert!(
            !killed.config.enabled,
            "ENGRAM_INSIGHTS={val} must force insights off despite warm cache"
        );
        assert_eq!(killed.source, "env_kill_switch");
        assert!(killed.diagnostic.is_none());
    }

    // Clearing the kill switch restores the opted-in configuration without stale kill state.
    guard.remove_now();
    let restored = InsightsConfig::load(&dir);
    assert!(restored.config.enabled);
    assert_eq!(restored.config.retention_days, 77);
    assert_eq!(restored.source, "config_opted_in");

    // Also verify CLI process honors ENGRAM_INSIGHTS=0 over enabled file on disk.
    let bin = env!("CARGO_BIN_EXE_engram");
    let root_s = dir.to_string_lossy().to_string();
    let out = Command::new(bin)
        .args(["-C", &root_s, "--json", "insights", "status"])
        .env("ENGRAM_INSIGHTS", "0")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json_val["tracking_enabled"], false);
    assert_eq!(json_val["config_source"], "env_kill_switch");

    let out_on = Command::new(bin)
        .args(["-C", &root_s, "--json", "insights", "status"])
        .env_remove("ENGRAM_INSIGHTS")
        .output()
        .unwrap();
    assert!(
        out_on.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out_on.stderr)
    );
    let json_on: serde_json::Value = serde_json::from_slice(&out_on.stdout).unwrap();
    assert_eq!(json_on["tracking_enabled"], true);
    assert_eq!(json_on["config_source"], "config_opted_in");

    drop(guard);
    let _ = fs::remove_dir_all(&dir);
}
