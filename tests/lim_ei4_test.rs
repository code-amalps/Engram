//! Comprehensive regression, cache-invalidation, bounded-LRU, equivalence,
//! query-count scaling, and corruption-parity tests for P1 `LIM-EI4`.

use chrono::{Duration, TimeZone, Utc};
use engram::empirical_live::budget::MicroDollars;
use engram::insights::store::{insights_sql_query_count, reset_insights_sql_query_count};
use engram::insights::{
    CacheRateFallbackPolicy, InsightsConfig, InsightsStore, InsightsStoreError,
    InvoiceVerificationEvidence, PricingCategory, PricingSnapshot, ProviderKind, StatsExportBundle,
    build_stats_summary, calculate_cost_breakdown, canonical_pricing_sha256,
    canonical_usage_sha256, export_stats, insights_status, list_sessions,
    normalize_anthropic_usage, session_detail, set_adapter_enabled, set_insights_enabled,
};
use rusqlite::{Connection, params};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier, RwLock};
use std::thread;
use std::time::{Duration as StdDuration, SystemTime};
use uuid::Uuid;

static TEST_CACHE_LOCK: RwLock<()> = RwLock::new(());

struct TempRepo(PathBuf);

impl TempRepo {
    fn new(tag: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("engram_lim_ei4_test_{tag}_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// =========================================================================
// Scope A: Bounded, Racy-Safe In-Process Cache Tests for InsightsConfig
// =========================================================================

#[test]
fn scope_a_cold_digest_and_aged_stat_cache_hits() {
    let _guard = TEST_CACHE_LOCK.write().unwrap_or_else(|e| e.into_inner());
    InsightsConfig::clear_cache();

    let repo = TempRepo::new("cold_warm");
    fs::create_dir_all(repo.path().join(".engram")).unwrap();
    let cfg_path = repo.path().join(".engram/config.yaml");
    fs::write(
        &cfg_path,
        "insights:\n  enabled: false\n  retention_days: 90\n",
    )
    .unwrap();

    // 1. Cold miss -> parse & store in cache
    let r1 = InsightsConfig::load(repo.path());
    assert!(!r1.config.enabled);
    assert_eq!(r1.config.retention_days, 90);
    assert_eq!(r1.source, "config_disabled");
    let st1 = InsightsConfig::cache_stats();
    assert_eq!(st1.entries, 1);
    assert_eq!(st1.misses_reload, 1);
    assert_eq!(st1.hits_digest, 0);
    assert_eq!(st1.hits_stat, 0);

    // 2. Immediate reload (< 2s racy window) -> digest verification path (0 YAML parse)
    let r2 = InsightsConfig::load(repo.path());
    assert_eq!(r2, r1);
    let st2 = InsightsConfig::cache_stats();
    assert_eq!(st2.misses_reload, 1);
    assert_eq!(st2.hits_digest, 1);
    assert_eq!(st2.hits_stat, 0);

    // 3. Age mtime > 2s in the past -> next load verifies digest once and settles to stat-only
    let aged = SystemTime::now() - StdDuration::from_secs(10);
    fs::OpenOptions::new()
        .write(true)
        .open(&cfg_path)
        .unwrap()
        .set_modified(aged)
        .unwrap();
    let r3 = InsightsConfig::load(repo.path());
    assert_eq!(r3, r1);
    let st3 = InsightsConfig::cache_stats();
    assert_eq!(st3.misses_reload, 1);
    assert_eq!(st3.hits_digest, 2);
    assert_eq!(st3.hits_stat, 0);

    // 4. Subsequent reloads hit pure stat-only path (0 file reads, 0 digests, 0 YAML parses)
    let r4 = InsightsConfig::load(repo.path());
    let r5 = InsightsConfig::load(repo.path());
    assert_eq!(r4, r1);
    assert_eq!(r5, r1);
    let st4 = InsightsConfig::cache_stats();
    assert_eq!(st4.misses_reload, 1);
    assert_eq!(st4.hits_digest, 2);
    assert_eq!(st4.hits_stat, 2);
}

#[test]
fn scope_a_absent_create_delete_and_yaml_yml_precedence() {
    let _guard = TEST_CACHE_LOCK.write().unwrap_or_else(|e| e.into_inner());
    InsightsConfig::clear_cache();

    let repo = TempRepo::new("create_delete");

    // Absent .engram/
    let r1 = InsightsConfig::load(repo.path());
    assert!(!r1.config.enabled);
    assert_eq!(r1.source, "default_absent");
    assert_eq!(InsightsConfig::cache_stats().misses_absent, 1);

    let r2 = InsightsConfig::load(repo.path());
    assert_eq!(r2, r1);
    assert_eq!(InsightsConfig::cache_stats().hits_absent, 1);

    // Create .engram/config.yml -> immediately noticed
    fs::create_dir_all(repo.path().join(".engram")).unwrap();
    let yml_path = repo.path().join(".engram/config.yml");
    fs::write(
        &yml_path,
        "insights:\n  enabled: true\n  retention_days: 120\n",
    )
    .unwrap();
    let r3 = InsightsConfig::load(repo.path());
    assert!(r3.config.enabled);
    assert_eq!(r3.config.retention_days, 120);
    assert_eq!(r3.source, "config_opted_in");

    // Create .engram/config.yaml -> overrides .yml precedence immediately
    let yaml_path = repo.path().join(".engram/config.yaml");
    fs::write(
        &yaml_path,
        "insights:\n  enabled: false\n  retention_days: 45\n",
    )
    .unwrap();
    let r4 = InsightsConfig::load(repo.path());
    assert!(!r4.config.enabled);
    assert_eq!(r4.config.retention_days, 45);
    assert_eq!(r4.source, "config_disabled");

    // Delete .yaml -> falls back to .yml
    fs::remove_file(&yaml_path).unwrap();
    let r5 = InsightsConfig::load(repo.path());
    assert!(r5.config.enabled);
    assert_eq!(r5.config.retention_days, 120);
    assert_eq!(r5.source, "config_opted_in");

    // Delete .yml & .engram -> returns default_absent cleanly
    fs::remove_file(&yml_path).unwrap();
    fs::remove_dir(repo.path().join(".engram")).unwrap();
    let r6 = InsightsConfig::load(repo.path());
    assert!(!r6.config.enabled);
    assert_eq!(r6.source, "default_absent");
}

#[test]
fn scope_a_same_size_modify_and_coarse_mtime_racy_protection() {
    let _guard = TEST_CACHE_LOCK.write().unwrap_or_else(|e| e.into_inner());
    InsightsConfig::clear_cache();

    let repo = TempRepo::new("same_size");
    fs::create_dir_all(repo.path().join(".engram")).unwrap();
    let cfg_path = repo.path().join(".engram/config.yaml");

    let content_off = "insights:\n  enabled: false\n  retention_days: 30\n";
    let content_on = "insights:\n  enabled:  true\n  retention_days: 45\n";
    assert_eq!(content_off.len(), content_on.len());

    fs::write(&cfg_path, content_off).unwrap();
    let orig_mtime = fs::metadata(&cfg_path).unwrap().modified().unwrap();

    let r1 = InsightsConfig::load(repo.path());
    assert!(!r1.config.enabled);
    assert_eq!(r1.config.retention_days, 30);
    assert_eq!(InsightsConfig::cache_stats().misses_reload, 1);

    // Simulate a coarse-mtime same-size overwrite where mtime stayed identical within 2s window
    fs::write(&cfg_path, content_on).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&cfg_path)
        .unwrap()
        .set_modified(orig_mtime)
        .unwrap();

    let r2 = InsightsConfig::load(repo.path());
    assert!(
        r2.config.enabled,
        "Racy-window SHA-256 verification must catch same-size same-mtime overwrite"
    );
    assert_eq!(r2.config.retention_days, 45);
    assert_eq!(r2.source, "config_opted_in");
    assert_eq!(InsightsConfig::cache_stats().misses_reload, 2);

    // Touch mtime without modifying bytes -> digest match avoids YAML re-parse
    let touched = SystemTime::now() + StdDuration::from_secs(1);
    fs::OpenOptions::new()
        .write(true)
        .open(&cfg_path)
        .unwrap()
        .set_modified(touched)
        .unwrap();
    let r3 = InsightsConfig::load(repo.path());
    assert_eq!(r3, r2);
    assert_eq!(InsightsConfig::cache_stats().misses_reload, 2);
    assert_eq!(InsightsConfig::cache_stats().hits_digest, 1);

    // Explicit config writers must invalidate cache immediately even if entry was stat-settled
    let aged = SystemTime::now() - StdDuration::from_secs(10);
    fs::OpenOptions::new()
        .write(true)
        .open(&cfg_path)
        .unwrap()
        .set_modified(aged)
        .unwrap();
    let _ = InsightsConfig::load(repo.path());
    let _ = InsightsConfig::load(repo.path());
    assert!(InsightsConfig::cache_stats().hits_stat >= 1);

    let st = set_insights_enabled(repo.path(), false, Some(60)).unwrap();
    assert!(!st.tracking_enabled);
    assert_eq!(st.retention_days, 60);
    assert!(!insights_status(repo.path()).tracking_enabled);

    let st_on = set_insights_enabled(repo.path(), true, Some(60)).unwrap();
    assert!(st_on.tracking_enabled);
    let ad_on = set_adapter_enabled(repo.path(), "claude-code", true).unwrap();
    assert!(ad_on.adapter_opted_in);
    assert!(ad_on.effective_enabled);
    assert!(
        InsightsConfig::load(repo.path())
            .config
            .adapter_enabled("claude-code")
    );

    let ad_off = set_adapter_enabled(repo.path(), "claude-code", false).unwrap();
    assert!(!ad_off.adapter_opted_in);
    assert!(!ad_off.effective_enabled);
    assert!(
        !InsightsConfig::load(repo.path())
            .config
            .adapter_enabled("claude-code")
    );
}

#[test]
fn scope_a_malformed_oversized_and_recovery() {
    let _guard = TEST_CACHE_LOCK.write().unwrap_or_else(|e| e.into_inner());
    InsightsConfig::clear_cache();

    let repo = TempRepo::new("malformed");
    fs::create_dir_all(repo.path().join(".engram")).unwrap();
    let cfg_path = repo.path().join(".engram/config.yaml");

    fs::write(&cfg_path, "insights: [this is: not valid").unwrap();
    let r1 = InsightsConfig::load(repo.path());
    assert!(!r1.config.enabled);
    assert_eq!(r1.source, "config_parse_error_fallback_off");
    assert!(r1.diagnostic.is_some());

    // Cached malformed config keeps safe-OFF without re-parsing on warm hit
    let r2 = InsightsConfig::load(repo.path());
    assert_eq!(r2, r1);
    assert_eq!(InsightsConfig::cache_stats().misses_reload, 1);
    assert_eq!(InsightsConfig::cache_stats().hits_digest, 1);

    // Fixing YAML recovers immediately
    fs::write(
        &cfg_path,
        "insights:\n  enabled: true\n  retention_days: 30\n",
    )
    .unwrap();
    let r3 = InsightsConfig::load(repo.path());
    assert!(r3.config.enabled);
    assert_eq!(r3.source, "config_opted_in");
    assert!(r3.diagnostic.is_none());

    // Oversized config (>1 MiB) fails cleanly OFF even when `enabled: true` appears inside, and clears stale entry
    let mut huge = b"insights:\n  enabled: true\n  retention_days: 90\n# ".to_vec();
    huge.resize(1_100_000, b'x');
    fs::write(&cfg_path, huge).unwrap();
    let r4 = InsightsConfig::load(repo.path());
    assert!(!r4.config.enabled);
    assert_eq!(r4.source, "config_read_error_fallback_off");
    assert!(r4.diagnostic.is_some());

    // Restoring small valid file recovers again
    fs::write(
        &cfg_path,
        "insights:\n  enabled: true\n  retention_days: 14\n",
    )
    .unwrap();
    let r5 = InsightsConfig::load(repo.path());
    assert!(r5.config.enabled);
    assert_eq!(r5.config.retention_days, 14);
}

#[test]
fn scope_a_bounded_lru_eviction_64_entries() {
    let _guard = TEST_CACHE_LOCK.write().unwrap_or_else(|e| e.into_inner());
    InsightsConfig::clear_cache();

    let base = TempRepo::new("lru_pool");
    let dirs: Vec<PathBuf> = (0..70)
        .map(|i| {
            let p = base.path().join(format!("repo_{i:02}"));
            fs::create_dir_all(&p).unwrap();
            p
        })
        .collect();

    // Fill all 64 slots
    for d in &dirs[..64] {
        let r = InsightsConfig::load(d);
        assert!(!r.config.enabled);
    }
    let st = InsightsConfig::cache_stats();
    assert_eq!(st.entries, 64);
    assert_eq!(st.misses_absent, 64);
    assert_eq!(st.evictions, 0);

    // Promote dirs[0] to MRU so dirs[1] becomes the LRU victim
    let _ = InsightsConfig::load(&dirs[0]);
    assert_eq!(InsightsConfig::cache_stats().hits_absent, 1);

    // Loading dirs[64] must evict dirs[1], NOT dirs[0]
    let _ = InsightsConfig::load(&dirs[64]);
    let st2 = InsightsConfig::cache_stats();
    assert_eq!(st2.entries, 64);
    assert_eq!(st2.evictions, 1);

    let before_hit = InsightsConfig::cache_stats().hits_absent;
    let _ = InsightsConfig::load(&dirs[0]);
    assert_eq!(
        InsightsConfig::cache_stats().hits_absent,
        before_hit + 1,
        "Most-recently-used entry dirs[0] must remain cached"
    );

    let before_miss = InsightsConfig::cache_stats().misses_absent;
    let _ = InsightsConfig::load(&dirs[1]);
    assert_eq!(
        InsightsConfig::cache_stats().misses_absent,
        before_miss + 1,
        "Least-recently-used entry dirs[1] must have been evicted"
    );
    assert_eq!(InsightsConfig::cache_stats().entries, 64);

    // Remaining dirs keep cache strictly bounded at 64 entries
    for d in &dirs[65..] {
        let _ = InsightsConfig::load(d);
        assert!(InsightsConfig::cache_stats().entries <= 64);
    }
    assert_eq!(InsightsConfig::cache_stats().entries, 64);
}

#[test]
fn scope_a_concurrent_threads_safety() {
    let _guard = TEST_CACHE_LOCK.write().unwrap_or_else(|e| e.into_inner());
    InsightsConfig::clear_cache();

    let r_on = Arc::new(TempRepo::new("conc_on"));
    let r_off = Arc::new(TempRepo::new("conc_off"));
    let r_mut = Arc::new(TempRepo::new("conc_mut"));
    let r_abs = Arc::new(TempRepo::new("conc_abs"));
    fs::create_dir_all(r_on.path().join(".engram")).unwrap();
    fs::create_dir_all(r_off.path().join(".engram")).unwrap();
    fs::create_dir_all(r_mut.path().join(".engram")).unwrap();
    fs::write(
        r_on.path().join(".engram/config.yaml"),
        "insights:\n  enabled: true\n  retention_days: 90\n",
    )
    .unwrap();
    fs::write(
        r_off.path().join(".engram/config.yaml"),
        "insights:\n  enabled: false\n  retention_days: 30\n",
    )
    .unwrap();
    fs::write(
        r_mut.path().join(".engram/config.yaml"),
        "insights:\n  enabled: false\n  retention_days: 15\n",
    )
    .unwrap();

    let barrier = Arc::new(Barrier::new(10));
    let mut handles = Vec::new();
    for tid in 0..8 {
        let b = Arc::clone(&barrier);
        let p_on = r_on.path().to_path_buf();
        let p_off = r_off.path().to_path_buf();
        let p_mut = r_mut.path().to_path_buf();
        let p_abs = r_abs.path().to_path_buf();
        handles.push(thread::spawn(move || {
            b.wait();
            for iter in 0..100 {
                let res_on = InsightsConfig::load(&p_on);
                assert!(res_on.config.enabled);
                let res_off = InsightsConfig::load(&p_off);
                assert!(!res_off.config.enabled);
                let res_abs = InsightsConfig::load(&p_abs);
                assert_eq!(res_abs.source, "default_absent");
                let res_mut = InsightsConfig::load(&p_mut);
                if res_mut.config.enabled {
                    assert_eq!(
                        res_mut.config.retention_days, 45,
                        "thread {tid} iter {iter} saw unexpected enabled retention_days {}",
                        res_mut.config.retention_days
                    );
                } else {
                    assert!(
                        res_mut.config.retention_days == 15
                            || (res_mut.config.retention_days == 90
                                && matches!(
                                    res_mut.source,
                                    "config_read_error_fallback_off" | "default_absent"
                                )),
                        "thread {tid} iter {iter} saw unexpected disabled state: source={} days={}",
                        res_mut.source,
                        res_mut.config.retention_days
                    );
                }
            }
        }));
    }
    for wid in 0..2 {
        let b = Arc::clone(&barrier);
        let p_mut = r_mut.path().to_path_buf();
        handles.push(thread::spawn(move || {
            b.wait();
            for i in 0..20 {
                let enabled = (i + wid) % 2 == 0;
                let days = if enabled { 45 } else { 15 };
                let _ = set_insights_enabled(&p_mut, enabled, Some(days));
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    assert!(InsightsConfig::cache_stats().entries <= 64);
}

#[test]
fn scope_a_concurrent_invalidation_never_publishes_stale_entry() {
    let _guard = TEST_CACHE_LOCK.write().unwrap_or_else(|e| e.into_inner());
    InsightsConfig::clear_cache();

    let repo = TempRepo::new("conc_inval");
    set_insights_enabled(repo.path(), false, Some(30)).unwrap();
    let cfg_path = repo.path().join(".engram/config.yaml");
    let aged = SystemTime::now() - StdDuration::from_secs(10);
    fs::OpenOptions::new()
        .write(true)
        .open(&cfg_path)
        .unwrap()
        .set_modified(aged)
        .unwrap();

    // Warm stat-settled disabled state
    assert!(!InsightsConfig::load(repo.path()).config.enabled);
    assert!(!InsightsConfig::load(repo.path()).config.enabled);

    let barrier = Arc::new(Barrier::new(5));
    let mut readers = Vec::new();
    for _ in 0..4 {
        let b = Arc::clone(&barrier);
        let p = repo.path().to_path_buf();
        readers.push(thread::spawn(move || {
            b.wait();
            for _ in 0..80 {
                let r = InsightsConfig::load(&p);
                assert!(
                    matches!(r.config.retention_days, 30 | 88 | 90),
                    "unexpected torn config state: {:?}",
                    r
                );
            }
        }));
    }

    barrier.wait();
    let st = set_insights_enabled(repo.path(), true, Some(88)).unwrap();
    assert!(st.tracking_enabled);
    assert_eq!(st.retention_days, 88);

    for h in readers {
        h.join().unwrap();
    }

    // After writer finishes and invalidates cache, no concurrent reader may leave stale disabled state cached.
    let final_res = InsightsConfig::load(repo.path());
    assert!(final_res.config.enabled);
    assert_eq!(final_res.config.retention_days, 88);
    assert_eq!(final_res.source, "config_opted_in");
}

// =========================================================================
// Scope B: SQLite Reader Batching, Equivalence, Query Bounds, Corruption Parity
// =========================================================================

fn sample_pricing_usd() -> PricingSnapshot {
    PricingSnapshot {
        provider: ProviderKind::Anthropic,
        model_id: "claude-3-7-sonnet-20250219".into(),
        currency: "USD".into(),
        input_cost_per_million: MicroDollars::from_micros(3_000_000),
        cache_read_cost_per_million: Some(MicroDollars::from_micros(300_000)),
        cache_write_cost_per_million: Some(MicroDollars::from_micros(3_750_000)),
        output_cost_per_million: MicroDollars::from_micros(15_000_000),
        cache_rate_fallback: CacheRateFallbackPolicy::RequireExplicitRate,
        source: "test_usd_v1".into(),
        effective_date: "2026-12-01".into(),
        pricing_category: PricingCategory::Standard,
    }
}

fn seed_multi_chunk_corpus(root: &Path, total_sessions: usize) -> (u64, u64, f64) {
    set_insights_enabled(root, true, Some(90)).unwrap();
    let store = InsightsStore::open(root).unwrap();
    drop(store);

    let db_path = root.join(".engram").join("insights.db");
    let mut conn = Connection::open(&db_path).unwrap();
    let t0 = Utc.with_ymd_and_hms(2026, 12, 20, 0, 0, 0).unwrap();

    let usage = normalize_anthropic_usage(
        &json!({
            "input_tokens": 1000,
            "cache_read_input_tokens": 200,
            "cache_creation_input_tokens": 50,
            "output_tokens": 200
        }),
        "claude-3-7-sonnet-20250219",
        Some("msg_scale".to_string()),
        Some(t0),
    )
    .unwrap();
    let pricing = sample_pricing_usd();
    let bd = calculate_cost_breakdown(&usage, &pricing, Some(t0));
    let cost_one = bd.estimated_total_cost.value.as_option().unwrap().0;
    let usage_sha = canonical_usage_sha256(&usage);
    let pricing_json = serde_json::to_string(&pricing).unwrap();
    let pricing_sha = canonical_pricing_sha256(&pricing);
    let measured_at_s = t0.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);

    let tx = conn.transaction().unwrap();
    let mut ses_stmt = tx
        .prepare(
            "INSERT INTO insights_sessions (
                session_id, repo_id, revision, runtime_id, arm, pair_id,
                status, incomplete_reason, started_at, ended_at, e2e_duration_ms, dropped_events_count
            ) VALUES (?1, 'scale_repo', 'rev1', 'mcp', 'standalone', NULL, ?2, NULL, ?3, ?4, 100.0, ?5)",
        )
        .unwrap();
    let mut span_stmt = tx
        .prepare(
            "INSERT INTO insights_spans (
                span_id, session_id, parent_span_id, span_kind, logical_request_id,
                attempt_number, tool_name, origin, status, error_code, started_at, ended_at,
                duration_ms, is_engram_overhead, payload_bytes, evidence_level, source_kind,
                idempotency_key, metadata_json
            ) VALUES (?1, ?2, ?3, ?4, NULL, NULL, ?5, ?6, ?7, NULL, ?8, ?8, ?9, ?10, 128, 'RUNTIME_MEASURED', 'test', NULL, ?11)",
        )
        .unwrap();
    let mut tok_stmt = tx
        .prepare(
            "INSERT INTO insights_token_measurements (
                measurement_id, session_id, span_id, evidence_level, provider, model_id,
                response_id, tokenizer_id, tokenizer_version, tokenizer_is_exact,
                uncached_input_tokens, cache_read_input_tokens, cache_write_input_tokens,
                output_tokens, provider_reported_total_input_tokens, derived_total_input_tokens,
                provider_reported_total_tokens, context_retrieved_tokens, context_excluded_tokens,
                instruction_overhead_tokens, wire_overhead_tokens, usage_sha256, measured_at, idempotency_key
            ) VALUES (?1, ?2, ?3, 'PROVIDER_VERIFIED', 'anthropic', 'claude-3-7-sonnet-20250219',
                      'msg_scale', NULL, NULL, NULL, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 150, 350, NULL, NULL, ?11, ?12, NULL)",
        )
        .unwrap();
    let mut cost_stmt = tx
        .prepare(
            "INSERT INTO insights_cost_records (
                cost_id, session_id, measurement_id, currency,
                input_cost_micros, cache_read_cost_micros, cache_write_cost_micros,
                output_cost_micros, estimated_total_cost_micros, estimated_unavailable_reason,
                cost_evidence, is_estimate, invoice_verified, input_usage_evidence_level,
                provider_reported_cost_micros, provider_billed_cost_micros,
                pricing_snapshot_json, usage_sha256, pricing_sha256, invoice_evidence_json,
                measured_at, idempotency_key
            ) VALUES (?1, ?2, ?3, 'USD', ?4, ?5, ?6, ?7, ?8, NULL, 'PRICING_TABLE_ESTIMATE', 1, 0,
                      'PROVIDER_VERIFIED', NULL, NULL, ?9, ?10, ?11, NULL, ?12, NULL)",
        )
        .unwrap();

    let mut expected_completed = 0u64;
    let mut expected_completed_usd = 0u64;
    let mut expected_completed_overhead_ms = 0.0f64;

    for s in 0..total_sessions {
        let sid = format!("ses_{s:04}");
        let status = if s % 20 == 19 { "partial" } else { "completed" };
        let dt = t0 + Duration::minutes(s as i64);
        // Mix RFC-3339 formats (+00:00, Nanos Z, non-UTC -05:00) to verify UTC instant ordering
        let st = match s % 3 {
            0 => dt.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
            1 => dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
            _ => {
                let offset = chrono::FixedOffset::west_opt(5 * 3600).unwrap();
                dt.with_timezone(&offset).to_rfc3339()
            }
        };
        let en = (dt + Duration::seconds(5)).to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let dropped = i64::from(s % 7 == 0);
        ses_stmt
            .execute(params![sid, status, st, en, dropped])
            .unwrap();

        // Root overhead mcp_call (10.0ms), nested child overhead (2.5ms, NOT double counted),
        // non-overhead parent (20.0ms) wrapping child overhead (5.0ms, IS counted -> 15.0ms total).
        let sp0 = format!("sp_{s:04}_0");
        let sp1 = format!("sp_{s:04}_1");
        let sp2 = format!("sp_{s:04}_2");
        let sp3 = format!("sp_{s:04}_3");
        let sp4 = format!("sp_{s:04}_4");
        let sp5 = format!("sp_{s:04}_5");

        span_stmt
            .execute(params![
                sp0,
                sid,
                Option::<String>::None,
                "mcp_call",
                "engram_get_context",
                "engram_mcp",
                "ok",
                en,
                10.0,
                1,
                Option::<String>::None
            ])
            .unwrap();
        span_stmt
            .execute(params![
                sp1,
                sid,
                Some(&sp0),
                "context_build",
                Option::<String>::None,
                "engram_context",
                "ok",
                en,
                2.5,
                1,
                Some("{\"cache_hit\":true}")
            ])
            .unwrap();
        span_stmt
            .execute(params![
                sp2,
                sid,
                Option::<String>::None,
                "other",
                Option::<String>::None,
                "agent",
                "ok",
                en,
                20.0,
                0,
                Option::<String>::None
            ])
            .unwrap();
        span_stmt
            .execute(params![
                sp3,
                sid,
                Some(&sp2),
                "guard_validate",
                Option::<String>::None,
                "engram_guard",
                if s % 10 == 0 { "error" } else { "ok" },
                en,
                5.0,
                1,
                Some("{\"blocked\":true}")
            ])
            .unwrap();
        // Non-Engram mcp_call should NOT count toward mcp_call_count
        span_stmt
            .execute(params![
                sp4,
                sid,
                Option::<String>::None,
                "mcp_call",
                "external_tool",
                "third_party_mcp",
                "ok",
                en,
                3.0,
                0,
                Option::<String>::None
            ])
            .unwrap();
        span_stmt
            .execute(params![
                sp5,
                sid,
                Option::<String>::None,
                "index",
                Option::<String>::None,
                "engram_indexer",
                "ok",
                en,
                0.0,
                0,
                Option::<String>::None
            ])
            .unwrap();

        let tok0 = format!("tok_{s:04}_0");
        tok_stmt
            .execute(params![
                tok0,
                sid,
                Some(&sp0),
                usage.uncached_input_tokens.map(|v| v as i64),
                usage.cache_read_input_tokens.map(|v| v as i64),
                usage.cache_write_input_tokens.map(|v| v as i64),
                usage.output_tokens.map(|v| v as i64),
                usage.provider_reported_total_input_tokens.map(|v| v as i64),
                usage.derived_total_input_tokens.map(|v| v as i64),
                usage.provider_reported_total_tokens.map(|v| v as i64),
                usage_sha,
                measured_at_s
            ])
            .unwrap();

        // Even sessions carry a linked cost record; every 5th session ALSO carries an orphan cost record.
        let cst0 = format!("cst_{s:04}_0");
        cost_stmt
            .execute(params![
                cst0,
                sid,
                Some(&tok0),
                bd.input_cost_micros.as_option().map(|m| m.0 as i64),
                bd.cache_read_cost_micros.as_option().map(|m| m.0 as i64),
                bd.cache_write_cost_micros.as_option().map(|m| m.0 as i64),
                bd.output_cost_micros.as_option().map(|m| m.0 as i64),
                cost_one as i64,
                pricing_json,
                usage_sha,
                pricing_sha,
                measured_at_s
            ])
            .unwrap();

        let mut session_usd = cost_one;
        if s % 5 == 0 {
            let cst_orphan = format!("cst_{s:04}_1");
            cost_stmt
                .execute(params![
                    cst_orphan,
                    sid,
                    Option::<String>::None,
                    100i64,
                    Option::<i64>::None,
                    Option::<i64>::None,
                    250i64,
                    350i64,
                    pricing_json,
                    usage_sha,
                    pricing_sha,
                    measured_at_s
                ])
                .unwrap();
            session_usd += 350;
        }

        if status == "completed" {
            expected_completed += 1;
            expected_completed_usd += session_usd;
            expected_completed_overhead_ms += 15.0;
        }
    }

    drop(cost_stmt);
    drop(tok_stmt);
    drop(span_stmt);
    drop(ses_stmt);
    tx.commit().unwrap();
    (
        expected_completed,
        expected_completed_usd,
        expected_completed_overhead_ms,
    )
}

#[test]
fn scope_b_multi_chunk_650_sessions_equivalence_and_query_bounds() {
    let _guard = TEST_CACHE_LOCK.read().unwrap_or_else(|e| e.into_inner());
    let repo = TempRepo::new("scale_650");
    let (exp_completed, exp_usd, exp_overhead) = seed_multi_chunk_corpus(repo.path(), 650);

    // 1. Summary without --since (3 open + 1 sessions + 1 overhead + 1 ops + 1 tokens + 1 costs + 1 pairs = 9)
    reset_insights_sql_query_count();
    let sum = build_stats_summary(repo.path(), None).unwrap();
    let sum_q = insights_sql_query_count();
    assert_eq!(
        sum_q, 9,
        "build_stats_summary exact centralized SQL statement count mismatch"
    );
    assert_eq!(sum.sessions.total, 650);
    assert_eq!(sum.sessions.completed, exp_completed);
    assert_eq!(
        sum.excluded_non_completed_sessions_from_aggregates,
        650 - exp_completed
    );
    assert!((sum.effective_engram_overhead_ms.unwrap() - exp_overhead).abs() < 1e-6);
    assert_eq!(sum.engram_mcp_calls.as_ref().unwrap().count, exp_completed);
    assert_eq!(
        sum.context_build_ops.as_ref().unwrap().cache_hit_count,
        Some(exp_completed)
    );
    assert_eq!(
        sum.guard_validate_ops.as_ref().unwrap().blocked_count,
        Some(exp_completed)
    );
    assert_eq!(
        sum.costs_by_currency["USD"].pricing_estimate_total_micros,
        Some(exp_usd)
    );

    // 2. Summary with --since (crosses UTC/offset timestamps accurately)
    let since_ts = (Utc.with_ymd_and_hms(2026, 12, 20, 0, 0, 0).unwrap() + Duration::minutes(300))
        .to_rfc3339();
    reset_insights_sql_query_count();
    let sum_since = build_stats_summary(repo.path(), Some(&since_ts)).unwrap();
    let sum_since_q = insights_sql_query_count();
    assert_eq!(sum_since_q, 9, "since summary query count mismatch");
    assert_eq!(sum_since.sessions.total, 350);

    // 3. List pagination across >500 batch boundary + mixed timezone chronological order
    // (3 open + 1 BEGIN + 1 keys + 2 chunked session batches = 7)
    reset_insights_sql_query_count();
    let ls = list_sessions(repo.path(), Some("all"), None, 0, 650).unwrap();
    let ls_q = insights_sql_query_count();
    assert_eq!(
        ls_q, 7,
        "list_sessions across 650 sessions must run in 7 SQL statements"
    );
    assert_eq!(ls.total_matching, 650);
    assert_eq!(ls.sessions.len(), 650);
    for (idx, row) in ls.sessions.iter().enumerate() {
        assert_eq!(row.session_id, format!("ses_{idx:04}"));
    }

    // 4. JSON export across 650 sessions (>500 chunk boundary)
    // (3 open + 1 BEGIN + 1 keys + 2 session chunks + 2*3 detail batches + 1 has_agent_events_table + 2 agent chunks = 16)
    let json_path = repo.path().join("export_650.json");
    reset_insights_sql_query_count();
    let exp_j = export_stats(
        repo.path(),
        "json",
        &json_path,
        true,
        Some("all"),
        None,
        0,
        650,
    )
    .unwrap();
    let exp_j_q = insights_sql_query_count();
    assert_eq!(
        exp_j_q, 16,
        "JSON export over 650 sessions exact centralized SQL query count mismatch"
    );
    assert_eq!(exp_j.sessions_exported, 650);
    let bundle: StatsExportBundle = serde_json::from_slice(&fs::read(&json_path).unwrap()).unwrap();
    assert_eq!(bundle.sessions.len(), 650);
    assert_eq!(bundle.sessions[0].spans.len(), 6);
    assert_eq!(bundle.sessions[0].spans_total, 6);
    assert_eq!(bundle.sessions[0].mcp_call_count, 1);
    assert!((bundle.sessions[0].effective_engram_overhead_ms.unwrap() - 15.0).abs() < 1e-6);
    assert_eq!(bundle.sessions[0].cost_records.len(), 2);
    assert_eq!(bundle.sessions[649].session.session_id, "ses_0649");

    // 5. CSV export across 650 sessions (skips span payload allocation while preserving SQL span/mcp/overhead stats)
    // (3 open + 1 BEGIN + 1 keys + 2 session chunks + 2*3 detail batches = 13)
    let csv_path = repo.path().join("export_650.csv");
    reset_insights_sql_query_count();
    let exp_c = export_stats(
        repo.path(),
        "csv",
        &csv_path,
        true,
        Some("all"),
        None,
        0,
        650,
    )
    .unwrap();
    let exp_c_q = insights_sql_query_count();
    assert_eq!(
        exp_c_q, 13,
        "CSV export over 650 sessions exact centralized SQL query count mismatch"
    );
    assert_eq!(exp_c.sessions_exported, 650);
    let csv_text = fs::read_to_string(&csv_path).unwrap();
    let csv_lines: Vec<&str> = csv_text.lines().collect();
    // 1 header + 650 linked rows + 130 orphan rows (every 5th session) = 781 lines
    assert_eq!(csv_lines.len(), 1 + 650 + 130);
    assert!(csv_lines[1].contains(",15.000,6,1,PROVIDER_VERIFIED,insights_token_and_cost,"));
    assert!(csv_lines[2].contains(",15.000,6,1,PROVIDER_VERIFIED,insights_cost_records,"));

    // 6. Single-session detail query count check (3 open + 1 session + 1 overhead + 2 counts + 1 spans + 1 tokens + 1 costs = 10)
    reset_insights_sql_query_count();
    let sd = session_detail(repo.path(), Some("ses_0000"), 10_000).unwrap();
    let sd_q = insights_sql_query_count();
    assert_eq!(
        sd_q, 10,
        "session_detail exact SQL statement count mismatch"
    );
    assert_eq!(sd.cost_records.len(), 2);
    assert_eq!(sd, bundle.sessions[0]);
}

#[test]
fn scope_b_span_limit_truncation_still_includes_late_overhead() {
    let _guard = TEST_CACHE_LOCK.read().unwrap_or_else(|e| e.into_inner());
    let repo = TempRepo::new("span_trunc");
    set_insights_enabled(repo.path(), true, Some(90)).unwrap();
    let store = InsightsStore::open(repo.path()).unwrap();
    drop(store);

    let db_path = repo.path().join(".engram").join("insights.db");
    let conn = Connection::open(&db_path).unwrap();
    let t0 = Utc.with_ymd_and_hms(2026, 12, 20, 12, 0, 0).unwrap();
    let s0 = t0.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    conn.execute(
        "INSERT INTO insights_sessions VALUES ('ses_tr', 'r', 'v1', 'mcp', 'standalone', NULL, 'completed', NULL, ?1, ?1, 50.0, 0)",
        params![s0],
    )
    .unwrap();
    for i in 0..8usize {
        let ts =
            (t0 + Duration::seconds(i as i64)).to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        conn.execute(
            "INSERT INTO insights_spans VALUES (?1, 'ses_tr', NULL, 'mcp_call', NULL, NULL, 'tool', 'engram_mcp', 'ok', NULL, ?2, ?2, 5.0, 1, 10, 'RUNTIME_MEASURED', 'test', NULL, NULL)",
            params![format!("sp_{i:02}"), ts],
        )
        .unwrap();
    }
    drop(conn);

    let sd = session_detail(repo.path(), Some("ses_tr"), 3).unwrap();
    assert_eq!(sd.spans_total, 8);
    assert_eq!(sd.mcp_call_count, 8);
    assert!(sd.spans_truncated);
    assert_eq!(sd.spans.len(), 3);
    // Overhead MUST include all 8 spans (40.0 ms), not just the 3 truncated spans (15.0 ms)
    assert!((sd.effective_engram_overhead_ms.unwrap() - 40.0).abs() < 1e-6);
}

#[test]
fn scope_b_adversarial_corruption_parity_in_summary_detail_and_export() {
    let _guard = TEST_CACHE_LOCK.read().unwrap_or_else(|e| e.into_inner());
    // Verify LEFT JOIN + batched export reject every corrupted/tampered state identically
    let seed_pair_and_cost = |repo: &Path| {
        set_insights_enabled(repo, true, Some(90)).unwrap();
        let store = InsightsStore::open(repo).unwrap();
        drop(store);
        let db = Connection::open(repo.join(".engram/insights.db")).unwrap();
        let t0 = Utc.with_ymd_and_hms(2026, 12, 21, 0, 0, 0).unwrap();
        let ts = t0.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let usage = normalize_anthropic_usage(
            &json!({"input_tokens": 500, "output_tokens": 100}),
            "claude-3-7-sonnet-20250219",
            Some("msg_adv".into()),
            Some(t0),
        )
        .unwrap();
        let pricing = sample_pricing_usd();
        let bd = calculate_cost_breakdown(&usage, &pricing, Some(t0));
        let u_sha = canonical_usage_sha256(&usage);
        let p_json = serde_json::to_string(&pricing).unwrap();
        let p_sha = canonical_pricing_sha256(&pricing);

        for sid in ["ses_a", "ses_b"] {
            db.execute(
                "INSERT INTO insights_sessions VALUES (?1, 'r', 'v', 'mcp', 'standalone', NULL, 'completed', NULL, ?2, ?2, 10.0, 0)",
                params![sid, ts],
            )
            .unwrap();
            db.execute(
                "INSERT INTO insights_token_measurements VALUES (?1, ?2, NULL, 'PROVIDER_VERIFIED', 'anthropic', 'claude-3-7-sonnet-20250219', 'msg_adv', NULL, NULL, NULL, 500, NULL, NULL, 100, 500, 500, 600, NULL, NULL, NULL, NULL, ?3, ?4, NULL)",
                params![format!("m_{sid}"), sid, u_sha, ts],
            )
            .unwrap();
            db.execute(
                "INSERT INTO insights_cost_records VALUES (?1, ?2, ?3, 'USD', ?4, NULL, NULL, ?5, ?6, NULL, 'PRICING_TABLE_ESTIMATE', 1, 0, 'PROVIDER_VERIFIED', NULL, NULL, ?7, ?8, ?9, NULL, ?10, NULL)",
                params![
                    format!("c_{sid}"),
                    sid,
                    format!("m_{sid}"),
                    bd.input_cost_micros.as_option().map(|m| m.0 as i64),
                    bd.output_cost_micros.as_option().map(|m| m.0 as i64),
                    bd.estimated_total_cost.value.as_option().map(|m| m.0 as i64),
                    p_json,
                    u_sha,
                    p_sha,
                    ts,
                ],
            )
            .unwrap();
        }
        (usage, pricing, u_sha, p_sha, t0)
    };

    // Case 1: Dangling measurement_id (FK disabled and target measurement deleted)
    {
        let r = TempRepo::new("corr_dangling");
        seed_pair_and_cost(r.path());
        let db = Connection::open(r.path().join(".engram/insights.db")).unwrap();
        db.execute_batch(
            "PRAGMA foreign_keys = OFF; DELETE FROM insights_token_measurements WHERE measurement_id = 'm_ses_a';",
        )
        .unwrap();
        drop(db);
        assert!(matches!(
            build_stats_summary(r.path(), None),
            Err(InsightsStoreError::CorruptedDatabase(_))
        ));
        assert!(matches!(
            session_detail(r.path(), Some("ses_a"), 10),
            Err(InsightsStoreError::CorruptedDatabase(_))
        ));
        assert!(matches!(
            export_stats(
                r.path(),
                "csv",
                &r.path().join("x.csv"),
                true,
                Some("all"),
                None,
                0,
                100
            ),
            Err(InsightsStoreError::CorruptedDatabase(_))
        ));
    }

    // Case 2: Cross-session measurement_id link
    {
        let r = TempRepo::new("corr_cross_ses");
        seed_pair_and_cost(r.path());
        let db = Connection::open(r.path().join(".engram/insights.db")).unwrap();
        db.execute(
            "UPDATE insights_cost_records SET measurement_id = 'm_ses_b' WHERE cost_id = 'c_ses_a'",
            [],
        )
        .unwrap();
        drop(db);
        assert!(matches!(
            build_stats_summary(r.path(), None),
            Err(InsightsStoreError::CorruptedDatabase(_))
        ));
        assert!(matches!(
            export_stats(
                r.path(),
                "json",
                &r.path().join("x.json"),
                true,
                Some("all"),
                None,
                0,
                100
            ),
            Err(InsightsStoreError::CorruptedDatabase(_))
        ));
    }

    // Case 3: Tampered output_tokens on linked measurement (both accounting mismatch and self-consistent SHA mismatch)
    {
        let r = TempRepo::new("corr_tok_tamper");
        seed_pair_and_cost(r.path());
        let db = Connection::open(r.path().join(".engram/insights.db")).unwrap();
        db.execute(
            "UPDATE insights_token_measurements SET output_tokens = 999 WHERE measurement_id = 'm_ses_a'",
            [],
        )
        .unwrap();
        assert!(matches!(
            build_stats_summary(r.path(), None),
            Err(InsightsStoreError::Validation(_))
        ));
        assert!(matches!(
            export_stats(
                r.path(),
                "csv",
                &r.path().join("x.csv"),
                true,
                Some("all"),
                None,
                0,
                100
            ),
            Err(InsightsStoreError::Validation(_))
        ));

        // Self-consistent token counts with stale usage_sha256 must fail with CorruptedDatabase
        db.execute(
            "UPDATE insights_token_measurements SET output_tokens = 999, provider_reported_total_tokens = 1499 WHERE measurement_id = 'm_ses_a'",
            [],
        )
        .unwrap();
        drop(db);
        assert!(matches!(
            build_stats_summary(r.path(), None),
            Err(InsightsStoreError::CorruptedDatabase(_))
        ));
        assert!(matches!(
            export_stats(
                r.path(),
                "csv",
                &r.path().join("x2.csv"),
                true,
                Some("all"),
                None,
                0,
                100
            ),
            Err(InsightsStoreError::CorruptedDatabase(_))
        ));
    }

    // Case 4: Tampered estimated_total_cost_micros on linked cost record
    {
        let r = TempRepo::new("corr_cost_tamper");
        seed_pair_and_cost(r.path());
        let db = Connection::open(r.path().join(".engram/insights.db")).unwrap();
        db.execute(
            "UPDATE insights_cost_records SET estimated_total_cost_micros = 999999 WHERE cost_id = 'c_ses_a'",
            [],
        )
        .unwrap();
        drop(db);
        assert!(matches!(
            build_stats_summary(r.path(), None),
            Err(InsightsStoreError::CorruptedDatabase(_))
        ));
        assert!(matches!(
            session_detail(r.path(), Some("ses_a"), 10),
            Err(InsightsStoreError::CorruptedDatabase(_))
        ));
    }

    // Case 5: Duplicate invoice binding across batch chunk boundary (session #0 and session #505)
    {
        let r = TempRepo::new("corr_dup_inv_chunks");
        let _ = seed_multi_chunk_corpus(r.path(), 510);
        let t0 = Utc.with_ymd_and_hms(2026, 12, 20, 0, 0, 0).unwrap();
        let db = Connection::open(r.path().join(".engram/insights.db")).unwrap();
        let existing_usage_sha: String = db
            .query_row(
                "SELECT usage_sha256 FROM insights_cost_records WHERE cost_id = 'cst_0000_0'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let existing_pricing_sha: String = db
            .query_row(
                "SELECT pricing_sha256 FROM insights_cost_records WHERE cost_id = 'cst_0000_0'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let inv = InvoiceVerificationEvidence {
            provider: ProviderKind::Anthropic,
            invoice_id: "INV-CROSS-CHUNK-1".into(),
            authority_source: "test_invoice_authority".into(),
            billing_period_start: "2026-12-20".into(),
            billing_period_end: "2026-12-21".into(),
            document_sha256: "a".repeat(64),
            usage_sha256: existing_usage_sha,
            pricing_sha256: existing_pricing_sha,
            billed_amount_micros: MicroDollars::from_micros(9999),
            verified_at: t0,
        };
        let inv_json = serde_json::to_string(&inv).unwrap();
        for cid in ["cst_0000_0", "cst_0505_0"] {
            db.execute(
                "UPDATE insights_cost_records SET provider_billed_cost_micros = 9999, invoice_evidence_json = ?1 WHERE cost_id = ?2",
                params![inv_json, cid],
            )
            .unwrap();
        }
        drop(db);
        assert!(matches!(
            build_stats_summary(r.path(), None),
            Err(InsightsStoreError::CorruptedDatabase(ref msg)) if msg.contains("Duplicate invoice")
        ));
        assert!(matches!(
            export_stats(
                r.path(),
                "json",
                &r.path().join("dup.json"),
                true,
                Some("all"),
                None,
                0,
                600
            ),
            Err(InsightsStoreError::CorruptedDatabase(ref msg)) if msg.contains("Duplicate invoice")
        ));
        assert!(matches!(
            export_stats(
                r.path(),
                "csv",
                &r.path().join("dup.csv"),
                true,
                Some("all"),
                None,
                0,
                600
            ),
            Err(InsightsStoreError::CorruptedDatabase(ref msg)) if msg.contains("Duplicate invoice")
        ));
    }

    // Case 6: Negative overhead duration in chunked batch export CSV
    {
        let r = TempRepo::new("corr_neg_ov_csv");
        seed_pair_and_cost(r.path());
        let t0 = Utc.with_ymd_and_hms(2026, 12, 21, 0, 0, 0).unwrap();
        let ts = t0.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let db = Connection::open(r.path().join(".engram/insights.db")).unwrap();
        db.execute(
            "INSERT INTO insights_spans VALUES ('sp_neg', 'ses_b', NULL, 'mcp_call', NULL, NULL, 't', 'engram_mcp', 'ok', NULL, ?1, ?1, -1.0, 1, 10, 'RUNTIME_MEASURED', 'test', NULL, NULL)",
            params![ts],
        )
        .unwrap();
        drop(db);
        assert!(matches!(
            build_stats_summary(r.path(), None),
            Err(InsightsStoreError::CorruptedDatabase(_))
        ));
        assert!(matches!(
            export_stats(
                r.path(),
                "csv",
                &r.path().join("neg.csv"),
                true,
                Some("all"),
                None,
                0,
                100
            ),
            Err(InsightsStoreError::CorruptedDatabase(_))
        ));
    }
}
