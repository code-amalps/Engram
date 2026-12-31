//! Deterministic, offline synthetic benchmarks for P1 `LIM-EI4`
//! (disabled-path `InsightsConfig::load` caching & 10,000-record database scaling).
//!
//! Run in release mode (excluded from default unit test runs via `#[ignore]`):
//!   `cargo test --release --locked --test lim_ei4_benchmark -- --ignored --nocapture`

use chrono::{Duration, TimeZone, Utc};
use engram::empirical_live::budget::MicroDollars;
use engram::insights::store::{insights_sql_query_count, reset_insights_sql_query_count};
use engram::insights::{
    CacheRateFallbackPolicy, ContextTokenDiagnostics, InsightsConfig, InsightsStore,
    PricingCategory, PricingSnapshot, ProviderKind, build_stats_summary, calculate_cost_breakdown,
    canonical_pricing_sha256, canonical_usage_sha256, export_stats, list_sessions,
    normalize_anthropic_usage, session_detail, set_insights_enabled,
};
use rusqlite::{Connection, params};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};
use uuid::Uuid;

struct BenchDir(PathBuf);

impl BenchDir {
    fn new(tag: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("engram_lim_ei4_bench_{tag}_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for BenchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct DistStats {
    min: f64,
    p10: f64,
    med: f64,
    p90: f64,
    p95: f64,
    mad: f64,
    mean: f64,
}

fn percentile_sorted(s: &[f64], q: f64) -> f64 {
    if s.len() == 1 {
        return s[0];
    }
    let idx = ((s.len() as f64 - 1.0) * q).round() as usize;
    s[idx.min(s.len() - 1)]
}

fn calc_stats(samples: &[f64]) -> DistStats {
    let mut s = samples.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let n = s.len();
    let min = s[0];
    let med = if n % 2 == 1 {
        s[n / 2]
    } else {
        (s[n / 2 - 1] + s[n / 2]) / 2.0
    };
    let mut abs_devs: Vec<f64> = s.iter().map(|v| (v - med).abs()).collect();
    abs_devs.sort_by(|a, b| a.total_cmp(b));
    let mad = if n % 2 == 1 {
        abs_devs[n / 2]
    } else {
        (abs_devs[n / 2 - 1] + abs_devs[n / 2]) / 2.0
    };
    let p10 = percentile_sorted(&s, 0.10);
    let p90 = percentile_sorted(&s, 0.90);
    let p95 = percentile_sorted(&s, 0.95);
    let mean = s.iter().sum::<f64>() / n as f64;
    DistStats {
        min,
        p10,
        med,
        p90,
        p95,
        mad,
        mean,
    }
}

fn print_metric(label: &str, samples: &[f64]) {
    let st = calc_stats(samples);
    println!(
        "{label}: min={:.2} p10={:.2} med={:.2} p90={:.2} p95={:.2} mad={:.2} mean={:.2}",
        st.min, st.p10, st.med, st.p90, st.p95, st.mad, st.mean
    );
    let joined: Vec<String> = samples.iter().map(|v| format!("{v:.4}")).collect();
    println!("SAMPLES {label} {}", joined.join(","));
}

fn seed_10k_synthetic_db(root: &Path) -> (u64, u64) {
    set_insights_enabled(root, true, Some(90)).unwrap();
    let store = InsightsStore::open(root).unwrap();
    drop(store);

    let db_path = root.join(".engram").join("insights.db");
    let mut conn = Connection::open(&db_path).unwrap();
    let t0 = Utc.with_ymd_and_hms(2026, 12, 28, 0, 0, 0).unwrap();

    let usage_a = normalize_anthropic_usage(
        &json!({
            "input_tokens": 1200,
            "cache_read_input_tokens": 400,
            "cache_creation_input_tokens": 100,
            "output_tokens": 250
        }),
        "claude-3-7-sonnet-20250219",
        Some("msg_bench_usd".to_string()),
        Some(t0),
    )
    .unwrap();
    let usage_b = normalize_anthropic_usage(
        &json!({
            "input_tokens": 800,
            "cache_read_input_tokens": 200,
            "output_tokens": 150
        }),
        "claude-3-7-sonnet-20250219",
        Some("msg_bench_eur".to_string()),
        Some(t0),
    )
    .unwrap();
    let pricing_usd = PricingSnapshot {
        provider: ProviderKind::Anthropic,
        model_id: "claude-3-7-sonnet-20250219".into(),
        currency: "USD".into(),
        input_cost_per_million: MicroDollars::from_micros(3_000_000),
        cache_read_cost_per_million: Some(MicroDollars::from_micros(300_000)),
        cache_write_cost_per_million: Some(MicroDollars::from_micros(3_750_000)),
        output_cost_per_million: MicroDollars::from_micros(15_000_000),
        cache_rate_fallback: CacheRateFallbackPolicy::RequireExplicitRate,
        source: "bench_usd_v1".into(),
        effective_date: "2026-12-01".into(),
        pricing_category: PricingCategory::Standard,
    };
    let pricing_eur = PricingSnapshot {
        provider: ProviderKind::Anthropic,
        model_id: "claude-3-7-sonnet-20250219".into(),
        currency: "EUR".into(),
        input_cost_per_million: MicroDollars::from_micros(2_500_000),
        cache_read_cost_per_million: Some(MicroDollars::from_micros(250_000)),
        cache_write_cost_per_million: None,
        output_cost_per_million: MicroDollars::from_micros(12_000_000),
        cache_rate_fallback: CacheRateFallbackPolicy::RequireExplicitRate,
        source: "bench_eur_v1".into(),
        effective_date: "2026-12-01".into(),
        pricing_category: PricingCategory::Standard,
    };
    let bd_usd = calculate_cost_breakdown(&usage_a, &pricing_usd, Some(t0));
    let bd_eur = calculate_cost_breakdown(&usage_b, &pricing_eur, Some(t0));
    let usd_one = bd_usd.estimated_total_cost.value.as_option().unwrap().0;
    let eur_one = bd_eur.estimated_total_cost.value.as_option().unwrap().0;
    let usage_a_sha = canonical_usage_sha256(&usage_a);
    let usage_b_sha = canonical_usage_sha256(&usage_b);
    let pricing_usd_json = serde_json::to_string(&pricing_usd).unwrap();
    let pricing_eur_json = serde_json::to_string(&pricing_eur).unwrap();
    let pricing_usd_sha = canonical_pricing_sha256(&pricing_usd);
    let pricing_eur_sha = canonical_pricing_sha256(&pricing_eur);
    let measured_at_s = t0.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);

    let tx = conn.transaction().unwrap();
    let mut ses_stmt = tx
        .prepare(
            "INSERT INTO insights_sessions (
                session_id, repo_id, revision, runtime_id, arm, pair_id,
                status, incomplete_reason, started_at, ended_at, e2e_duration_ms, dropped_events_count
            ) VALUES (?1, 'bench_repo', 'rev1', 'mcp', 'standalone', NULL, 'completed', NULL, ?2, ?3, 120.0, 0)",
        )
        .unwrap();
    let mut span_stmt = tx
        .prepare(
            "INSERT INTO insights_spans (
                span_id, session_id, parent_span_id, span_kind, logical_request_id,
                attempt_number, tool_name, origin, status, error_code, started_at, ended_at,
                duration_ms, is_engram_overhead, payload_bytes, evidence_level, source_kind,
                idempotency_key, metadata_json
            ) VALUES (?1, ?2, ?3, ?4, NULL, NULL, ?5, ?6, 'ok', NULL, ?7, ?7, ?8, ?9, 256, 'RUNTIME_MEASURED', 'bench', NULL, ?10)",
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
                      ?4, NULL, NULL, NULL, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 400, 900, NULL, NULL, ?12, ?13, NULL)",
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
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, NULL, 'PRICING_TABLE_ESTIMATE', 1, 0,
                      'PROVIDER_VERIFIED', NULL, NULL, ?10, ?11, ?12, NULL, ?13, NULL)",
        )
        .unwrap();

    // 1,000 completed sessions x (6 spans + 2 token measurements + 2 cost records) = 10,000 event/telemetry rows (+ 1,000 session rows).
    let ctx_diag = ContextTokenDiagnostics::default();
    let _ = ctx_diag;
    let mut total_usd = 0u64;
    let mut total_eur = 0u64;
    for s in 0..1000usize {
        let sid = format!("ses_{s:04}");
        let st = (t0 + Duration::seconds((s * 30) as i64))
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let en = (t0 + Duration::seconds((s * 30 + 10) as i64))
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        ses_stmt.execute(params![sid, st, en]).unwrap();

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
                st,
                12.5,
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
                st,
                4.2,
                1,
                Some("{\"cache_hit\":true}")
            ])
            .unwrap();
        span_stmt
            .execute(params![
                sp2,
                sid,
                Option::<String>::None,
                "index",
                Option::<String>::None,
                "engram_indexer",
                st,
                18.0,
                1,
                Option::<String>::None
            ])
            .unwrap();
        span_stmt
            .execute(params![
                sp3,
                sid,
                Option::<String>::None,
                "guard_validate",
                Option::<String>::None,
                "engram_guard",
                st,
                6.0,
                1,
                Some("{\"blocked\":false}")
            ])
            .unwrap();
        span_stmt
            .execute(params![
                sp4,
                sid,
                Option::<String>::None,
                "mcp_call",
                "engram_inspect_symbol",
                "engram_mcp",
                st,
                8.5,
                1,
                Option::<String>::None
            ])
            .unwrap();
        span_stmt
            .execute(params![
                sp5,
                sid,
                Option::<String>::None,
                "context_build",
                Option::<String>::None,
                "engram_context",
                st,
                3.0,
                1,
                Some("{\"cache_hit\":false}")
            ])
            .unwrap();

        let tok0 = format!("tok_{s:04}_0");
        tok_stmt
            .execute(params![
                tok0,
                sid,
                Some(&sp0),
                usage_a.response_id.as_deref(),
                usage_a.uncached_input_tokens.map(|v| v as i64),
                usage_a.cache_read_input_tokens.map(|v| v as i64),
                usage_a.cache_write_input_tokens.map(|v| v as i64),
                usage_a.output_tokens.map(|v| v as i64),
                usage_a
                    .provider_reported_total_input_tokens
                    .map(|v| v as i64),
                usage_a.derived_total_input_tokens.map(|v| v as i64),
                usage_a.provider_reported_total_tokens.map(|v| v as i64),
                usage_a_sha,
                measured_at_s
            ])
            .unwrap();
        let tok1 = format!("tok_{s:04}_1");
        tok_stmt
            .execute(params![
                tok1,
                sid,
                Some(&sp4),
                usage_b.response_id.as_deref(),
                usage_b.uncached_input_tokens.map(|v| v as i64),
                usage_b.cache_read_input_tokens.map(|v| v as i64),
                usage_b.cache_write_input_tokens.map(|v| v as i64),
                usage_b.output_tokens.map(|v| v as i64),
                usage_b
                    .provider_reported_total_input_tokens
                    .map(|v| v as i64),
                usage_b.derived_total_input_tokens.map(|v| v as i64),
                usage_b.provider_reported_total_tokens.map(|v| v as i64),
                usage_b_sha,
                measured_at_s
            ])
            .unwrap();

        let cst0 = format!("cst_{s:04}_0");
        cost_stmt
            .execute(params![
                cst0,
                sid,
                Some(&tok0),
                "USD",
                bd_usd.input_cost_micros.as_option().map(|m| m.0 as i64),
                bd_usd
                    .cache_read_cost_micros
                    .as_option()
                    .map(|m| m.0 as i64),
                bd_usd
                    .cache_write_cost_micros
                    .as_option()
                    .map(|m| m.0 as i64),
                bd_usd.output_cost_micros.as_option().map(|m| m.0 as i64),
                usd_one as i64,
                pricing_usd_json,
                usage_a_sha,
                pricing_usd_sha,
                measured_at_s
            ])
            .unwrap();
        total_usd += usd_one;

        let cst1 = format!("cst_{s:04}_1");
        cost_stmt
            .execute(params![
                cst1,
                sid,
                Some(&tok1),
                "EUR",
                bd_eur.input_cost_micros.as_option().map(|m| m.0 as i64),
                bd_eur
                    .cache_read_cost_micros
                    .as_option()
                    .map(|m| m.0 as i64),
                bd_eur
                    .cache_write_cost_micros
                    .as_option()
                    .map(|m| m.0 as i64),
                bd_eur.output_cost_micros.as_option().map(|m| m.0 as i64),
                eur_one as i64,
                pricing_eur_json,
                usage_b_sha,
                pricing_eur_sha,
                measured_at_s
            ])
            .unwrap();
        total_eur += eur_one;
    }
    drop(cost_stmt);
    drop(tok_stmt);
    drop(span_stmt);
    drop(ses_stmt);
    tx.commit().unwrap();
    (total_usd, total_eur)
}

#[test]
#[ignore = "LIM-EI4 synthetic performance benchmark"]
fn bench_lim_ei4_all() {
    InsightsConfig::clear_cache();
    // --- Benchmark 1: Disabled-path InsightsConfig::load (present vs absent) ---
    let mut cold_present_us = Vec::with_capacity(30);
    let mut cold_absent_us = Vec::with_capacity(30);
    for i in 0..30 {
        let d_p = BenchDir::new(&format!("cfg_cold_p_{i}"));
        fs::create_dir_all(d_p.path().join(".engram")).unwrap();
        fs::write(
            d_p.path().join(".engram/config.yaml"),
            "schema_version: 1\nworkspace_name: bench\ndefault_token_budget: 1600\ninsights:\n  enabled: false\n  retention_days: 90\n",
        )
        .unwrap();
        let t0 = Instant::now();
        let res = InsightsConfig::load(d_p.path());
        cold_present_us.push(t0.elapsed().as_secs_f64() * 1e6);
        assert!(!res.config.enabled);

        let d_a = BenchDir::new(&format!("cfg_cold_a_{i}"));
        let t1 = Instant::now();
        let res_a = InsightsConfig::load(d_a.path());
        cold_absent_us.push(t1.elapsed().as_secs_f64() * 1e6);
        assert!(!res_a.config.enabled);
    }

    // Warm recent (<1s mtime) AND warm steady-state (mtime aged >5s) on disabled config.
    let d_warm = BenchDir::new("cfg_warm_present");
    fs::create_dir_all(d_warm.path().join(".engram")).unwrap();
    let cfg_file = d_warm.path().join(".engram/config.yaml");
    fs::write(
        &cfg_file,
        "schema_version: 1\nworkspace_name: bench\ndefault_token_budget: 1600\ninsights:\n  enabled: false\n  retention_days: 90\n",
    )
    .unwrap();
    assert!(!InsightsConfig::load(d_warm.path()).config.enabled);
    let mut warm_recent_us = Vec::with_capacity(2000);
    for _ in 0..2000 {
        let t0 = Instant::now();
        let r = InsightsConfig::load(d_warm.path());
        warm_recent_us.push(t0.elapsed().as_secs_f64() * 1e6);
        assert!(!r.config.enabled);
    }

    // Set mtime 10s in the past so steady-state (non-racy) metadata path can be measured explicitly.
    let aged = SystemTime::now() - std::time::Duration::from_secs(10);
    fs::OpenOptions::new()
        .write(true)
        .open(&cfg_file)
        .unwrap()
        .set_modified(aged)
        .unwrap();
    assert!(!InsightsConfig::load(d_warm.path()).config.enabled);
    let mut warm_aged_us = Vec::with_capacity(2000);
    for _ in 0..2000 {
        let t0 = Instant::now();
        let r = InsightsConfig::load(d_warm.path());
        warm_aged_us.push(t0.elapsed().as_secs_f64() * 1e6);
        assert!(!r.config.enabled);
    }

    let d_warm_abs = BenchDir::new("cfg_warm_absent");
    assert!(!InsightsConfig::load(d_warm_abs.path()).config.enabled);
    let mut warm_abs_us = Vec::with_capacity(2000);
    for _ in 0..2000 {
        let t0 = Instant::now();
        let r = InsightsConfig::load(d_warm_abs.path());
        warm_abs_us.push(t0.elapsed().as_secs_f64() * 1e6);
        assert!(!r.config.enabled);
    }

    println!("=== LIM-EI4 BENCHMARK RESULTS ===");
    for (label, data) in [
        ("cfg_cold_present_us", &cold_present_us),
        ("cfg_warm_recent_us", &warm_recent_us),
        ("cfg_warm_aged_us", &warm_aged_us),
        ("cfg_cold_absent_us", &cold_absent_us),
        ("cfg_warm_absent_us", &warm_abs_us),
    ] {
        print_metric(label, data);
    }
    println!("cfg_cache_stats={:?}", InsightsConfig::cache_stats());

    // --- Benchmark 2 & 3: 10,000-event synthetic DB (1,000 sessions, 6,000 spans, 2,000 tokens, 2,000 costs) ---
    let d_db = BenchDir::new("10k_db");
    let seed_t0 = Instant::now();
    let (expected_usd, expected_eur) = seed_10k_synthetic_db(d_db.path());
    println!(
        "seed_10k_ms: {:.2}",
        seed_t0.elapsed().as_secs_f64() * 1000.0
    );

    // Uniform warmup across every DB operation before timing loops.
    let s0 = build_stats_summary(d_db.path(), None).unwrap();
    assert_eq!(s0.sessions.completed, 1000);
    assert_eq!(
        s0.costs_by_currency["USD"].pricing_estimate_total_micros,
        Some(expected_usd)
    );
    assert_eq!(
        s0.costs_by_currency["EUR"].pricing_estimate_total_micros,
        Some(expected_eur)
    );
    let _ = build_stats_summary(d_db.path(), Some("2026-12-28T04:00:00Z")).unwrap();
    let _ = list_sessions(d_db.path(), Some("completed"), None, 500, 100).unwrap();
    let _ = session_detail(d_db.path(), Some("ses_0500"), 10_000).unwrap();
    let _ = export_stats(
        d_db.path(),
        "json",
        &d_db.path().join("warmup.json"),
        true,
        Some("completed"),
        None,
        0,
        1000,
    )
    .unwrap();
    let _ = export_stats(
        d_db.path(),
        "csv",
        &d_db.path().join("warmup.csv"),
        true,
        Some("completed"),
        None,
        0,
        1000,
    )
    .unwrap();

    let mut sum_ms = Vec::with_capacity(10);
    let mut sum_queries = 0u64;
    for _ in 0..10 {
        reset_insights_sql_query_count();
        let t0 = Instant::now();
        let rep = build_stats_summary(d_db.path(), None).unwrap();
        sum_queries = insights_sql_query_count();
        assert_eq!(rep.sessions.completed, 1000);
        sum_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    let mut sum_since_ms = Vec::with_capacity(10);
    let mut sum_since_queries = 0u64;
    for _ in 0..10 {
        reset_insights_sql_query_count();
        let t0 = Instant::now();
        let rep = build_stats_summary(d_db.path(), Some("2026-12-28T04:00:00Z")).unwrap();
        sum_since_queries = insights_sql_query_count();
        assert!(rep.sessions.completed > 0);
        sum_since_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }

    let mut list_ms = Vec::with_capacity(15);
    let mut list_queries = 0u64;
    for _ in 0..15 {
        reset_insights_sql_query_count();
        let t0 = Instant::now();
        let ls = list_sessions(d_db.path(), Some("completed"), None, 500, 100).unwrap();
        list_queries = insights_sql_query_count();
        assert_eq!(ls.total_matching, 1000);
        assert_eq!(ls.sessions.len(), 100);
        list_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }

    let mut ses_det_ms = Vec::with_capacity(15);
    let mut ses_det_queries = 0u64;
    for _ in 0..15 {
        reset_insights_sql_query_count();
        let t0 = Instant::now();
        let sd = session_detail(d_db.path(), Some("ses_0500"), 10_000).unwrap();
        ses_det_queries = insights_sql_query_count();
        assert_eq!(sd.cost_records.len(), 2);
        ses_det_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }

    let mut exp_json_ms = Vec::with_capacity(10);
    let mut exp_json_queries = 0u64;
    let mut json_bytes = 0u64;
    for i in 0..10 {
        let out_p = d_db.path().join(format!("exp_{i}.json"));
        reset_insights_sql_query_count();
        let t0 = Instant::now();
        let res = export_stats(
            d_db.path(),
            "json",
            &out_p,
            true,
            Some("completed"),
            None,
            0,
            1000,
        )
        .unwrap();
        exp_json_queries = insights_sql_query_count();
        exp_json_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(res.sessions_exported, 1000);
        json_bytes = res.bytes_written;
    }

    let mut exp_csv_ms = Vec::with_capacity(10);
    let mut exp_csv_queries = 0u64;
    let mut csv_bytes = 0u64;
    for i in 0..10 {
        let out_p = d_db.path().join(format!("exp_{i}.csv"));
        reset_insights_sql_query_count();
        let t0 = Instant::now();
        let res = export_stats(
            d_db.path(),
            "csv",
            &out_p,
            true,
            Some("completed"),
            None,
            0,
            1000,
        )
        .unwrap();
        exp_csv_queries = insights_sql_query_count();
        exp_csv_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(res.sessions_exported, 1000);
        csv_bytes = res.bytes_written;
    }

    for (label, data) in [
        ("stats_summary_10k_ms", &sum_ms),
        ("stats_summary_since_10k_ms", &sum_since_ms),
        ("list_sessions_p100_10k_ms", &list_ms),
        ("session_detail_10k_ms", &ses_det_ms),
        ("export_json_1000ses_10k_ms", &exp_json_ms),
        ("export_csv_1000ses_10k_ms", &exp_csv_ms),
    ] {
        print_metric(label, data);
    }
    println!(
        "sql_queries: summary={sum_queries} summary_since={sum_since_queries} list={list_queries} session_detail={ses_det_queries} export_json={exp_json_queries} export_csv={exp_csv_queries}"
    );
    println!("export_json_bytes={json_bytes} export_csv_bytes={csv_bytes}");
}
