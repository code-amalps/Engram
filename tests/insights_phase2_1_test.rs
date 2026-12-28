//! Deterministic Phase 2.1 reliability closure test suite for Engram Efficiency Insights.
//!
//! Covers:
//! - B1: Concurrent cold-start migrations, idempotent reopen, rollback, older schema upgrade.
//! - B2: Incomplete / partial session status handling & core operation preservation.
//! - B3: Active-only single-shot span finalization & concurrent finalization race.
//! - B4: Panic/unwind `Drop` guard restoration for `with_active` and `with_parent_span`.
//! - B5: Exact MCP tool-name allowlist rejection of unknown / prefix-sharing names.
//! - B6: Strict `measured_at` parsing, negative integer rejection, unavailable-reason check,
//!   and diagnostic retention pruning.

use chrono::{Duration, TimeZone, Utc};
use engram::budget::DetailLevel;
use engram::compiler::context_scoped_optimized;
use engram::empirical_live::budget::MicroDollars;
use engram::insights::{
    CURRENT_INSIGHTS_SCHEMA_VERSION, CacheRateFallbackPolicy, ContextTokenDiagnostics,
    EvidenceLevel, InsightsRecorder, InsightsStore, InsightsStoreError,
    InvoiceVerificationEvidence, PersistOutcome, PricingCategory, PricingSnapshot, ProviderKind,
    SpanFinalizeOutcome, SpanRecord, calculate_cost_breakdown, canonical_pricing_sha256,
    canonical_usage_sha256, insights_db_path, normalize_anthropic_usage, record_observable_span,
};
use engram::mcp::{
    REGISTERED_MCP_TOOLS, all_tools_definitions, graph_explain_tool_definition,
    prompts_definitions, sanitize_mcp_tool_name, trace_feature_tool_definition,
};
use rusqlite::Connection;
use serde_json::json;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier};
use std::thread;
use uuid::Uuid;

struct TempRepo(PathBuf);

impl TempRepo {
    fn new(tag: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("engram_insights_p2_1_{tag}_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn write(&self, rel: &str, content: &str) {
        let full = self.0.join(rel);
        if let Some(p) = full.parent() {
            fs::create_dir_all(p).unwrap();
        }
        fs::write(full, content).unwrap();
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fixed_time() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 28, 4, 0, 0).unwrap()
}

fn sample_pricing() -> PricingSnapshot {
    PricingSnapshot {
        provider: ProviderKind::Anthropic,
        model_id: "claude-sonnet-test".to_string(),
        currency: "USD".to_string(),
        input_cost_per_million: MicroDollars::from_micros(3_000_000),
        output_cost_per_million: MicroDollars::from_micros(15_000_000),
        cache_read_cost_per_million: Some(MicroDollars::from_micros(300_000)),
        cache_write_cost_per_million: Some(MicroDollars::from_micros(3_750_000)),
        cache_rate_fallback: CacheRateFallbackPolicy::RequireExplicitRate,
        source: "phase2_1_test_snapshot".to_string(),
        effective_date: "2026-12-28".to_string(),
        pricing_category: PricingCategory::Standard,
    }
}

fn missing_rate_pricing() -> PricingSnapshot {
    PricingSnapshot {
        cache_read_cost_per_million: None,
        cache_write_cost_per_million: None,
        ..sample_pricing()
    }
}

#[test]
fn test_p2_1_concurrent_cold_start_migrations_and_idempotent_reopen() {
    let repo = TempRepo::new("cold_start");
    let db_path = insights_db_path(repo.path());
    let thread_count = 6;
    let barrier = Arc::new(Barrier::new(thread_count));

    let handles: Vec<_> = (0..thread_count)
        .map(|idx| {
            let p = db_path.clone();
            let b = Arc::clone(&barrier);
            let root = repo.path().to_path_buf();
            thread::spawn(move || {
                b.wait();
                let mut store = InsightsStore::open_at_path(&p)?;
                assert_eq!(store.schema_version()?, CURRENT_INSIGHTS_SCHEMA_VERSION);
                assert_eq!(store.journal_mode()?, "wal");
                store.start_session(
                    &format!("ses_cold_{idx}"),
                    &root,
                    Some("rev1"),
                    "test",
                    "standalone",
                    None,
                    fixed_time(),
                )?;
                Ok::<(), InsightsStoreError>(())
            })
        })
        .collect();

    for h in handles {
        h.join()
            .expect("thread panicked")
            .expect("cold-start open failed");
    }

    // Reopen must be idempotent and preserve all rows and integrity.
    let reopened = InsightsStore::open_at_path(&db_path).unwrap();
    assert_eq!(
        reopened.schema_version().unwrap(),
        CURRENT_INSIGHTS_SCHEMA_VERSION
    );
    let (sessions, _, _, _) = reopened.table_counts().unwrap();
    assert_eq!(sessions, thread_count as u64);

    let raw = Connection::open(&db_path).unwrap();
    let check: String = raw
        .query_row("PRAGMA quick_check(1)", [], |r| r.get(0))
        .unwrap();
    assert_eq!(check, "ok");
    let mig_count: i64 = raw
        .query_row("SELECT COUNT(*) FROM insights_schema_migrations", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(mig_count, CURRENT_INSIGHTS_SCHEMA_VERSION as i64);
}

#[test]
fn test_p2_1_concurrent_upgrade_from_empty_version_table_and_rollback() {
    // Part 1: Pre-existing older/empty migrations table upgraded concurrently by 4 threads.
    let repo = TempRepo::new("older_schema");
    let db_path = insights_db_path(repo.path());
    fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    {
        let raw = Connection::open(&db_path).unwrap();
        raw.execute_batch(
            "CREATE TABLE insights_schema_migrations (
                version INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL,
                description TEXT NOT NULL
            );",
        )
        .unwrap();
    }

    let barrier = Arc::new(Barrier::new(4));
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let p = db_path.clone();
            let b = Arc::clone(&barrier);
            thread::spawn(move || {
                b.wait();
                let store = InsightsStore::open_at_path(&p)?;
                assert_eq!(store.schema_version()?, CURRENT_INSIGHTS_SCHEMA_VERSION);
                Ok::<(), InsightsStoreError>(())
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap().expect("concurrent upgrade failed");
    }

    // Part 2: Mid-migration failure rolls back atomically leaving version 0 and no partial commit.
    let fail_repo = TempRepo::new("mig_rollback");
    let fail_db = insights_db_path(fail_repo.path());
    fs::create_dir_all(fail_db.parent().unwrap()).unwrap();
    {
        let raw = Connection::open(&fail_db).unwrap();
        raw.execute_batch(
            "CREATE TABLE insights_schema_migrations (
                version INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL,
                description TEXT NOT NULL
            );
            CREATE TRIGGER abort_v1_migration
            BEFORE INSERT ON insights_schema_migrations
            BEGIN
                SELECT RAISE(ABORT, 'simulated migration failure');
            END;",
        )
        .unwrap();
    }
    let err = InsightsStore::open_at_path(&fail_db)
        .err()
        .expect("expected simulated migration failure");
    assert!(matches!(err, InsightsStoreError::Sqlite(_)), "got {err:?}");
    let raw = Connection::open(&fail_db).unwrap();
    let max_ver: u32 = raw
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM insights_schema_migrations",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(max_ver, 0, "migration must roll back atomically");
    let has_sessions_table: i64 = raw
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'insights_sessions'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(has_sessions_table, 0, "DDL must roll back with transaction");
}

#[test]
fn test_p2_1_incomplete_and_partial_session_status_handling() {
    let repo = TempRepo::new("session_status");
    let db_path = insights_db_path(repo.path());
    let mut store = InsightsStore::open(repo.path()).unwrap();

    // 1. Normal complete session succeeds with 0 dropped events.
    store
        .start_session(
            "ses_ok",
            repo.path(),
            None,
            "test",
            "standalone",
            None,
            fixed_time(),
        )
        .unwrap();
    store
        .finalize_session("ses_ok", "completed", None, fixed_time(), Some(12.0), 0)
        .unwrap();
    assert_eq!(
        store.load_session("ses_ok").unwrap().unwrap().status,
        "completed"
    );

    // 2. Store rejects claiming `completed` with dropped_events_count > 0.
    store
        .start_session(
            "ses_reject",
            repo.path(),
            None,
            "test",
            "standalone",
            None,
            fixed_time(),
        )
        .unwrap();
    let err = store
        .finalize_session("ses_reject", "completed", None, fixed_time(), Some(5.0), 1)
        .unwrap_err();
    assert!(matches!(err, InsightsStoreError::Validation(_)));
    assert_eq!(
        store.load_session("ses_reject").unwrap().unwrap().status,
        "active"
    );

    // 3. Recorder automatically downgrades `completed` -> `partial` with `DROPPED_EVENTS`.
    let rec =
        InsightsRecorder::open_explicit(repo.path(), "test", None, "standalone", None).unwrap();
    let rec_sid = rec.session_id().to_string();
    // Force a span write failure (non-finite duration) to increment dropped_events.
    let bad = rec.record_span(&SpanRecord {
        span_id: "spn_bad_dur".into(),
        session_id: rec_sid.clone(),
        parent_span_id: None,
        span_kind: "mcp_call".into(),
        logical_request_id: None,
        attempt_number: None,
        tool_name: Some("engram_get_context".into()),
        origin: "engram_mcp".into(),
        status: "ok".into(),
        error_code: None,
        started_at: fixed_time(),
        ended_at: Some(fixed_time()),
        duration_ms: Some(f64::NAN),
        is_engram_overhead: true,
        payload_bytes: None,
        evidence_level: EvidenceLevel::RuntimeMeasured,
        source_kind: "engram_runtime".into(),
        idempotency_key: None,
        metadata: None,
    });
    assert!(bad.is_none());
    assert_eq!(rec.dropped_events(), 1);
    rec.finalize("completed", None);
    let summary = store.load_session(&rec_sid).unwrap().unwrap();
    assert_eq!(summary.status, "partial");
    assert_eq!(summary.incomplete_reason.as_deref(), Some("DROPPED_EVENTS"));
    assert_eq!(summary.dropped_events_count, 1);

    // 4. Process interruption cannot be overwritten by a late finalize_session.
    store
        .start_session(
            "ses_crash",
            repo.path(),
            None,
            "test",
            "standalone",
            None,
            fixed_time(),
        )
        .unwrap();
    store
        .record_span(&SpanRecord {
            span_id: "spn_crash_active".into(),
            session_id: "ses_crash".into(),
            parent_span_id: None,
            span_kind: "mcp_call".into(),
            logical_request_id: None,
            attempt_number: None,
            tool_name: Some("engram_doctor".into()),
            origin: "engram_mcp".into(),
            status: "active".into(),
            error_code: None,
            started_at: fixed_time(),
            ended_at: None,
            duration_ms: None,
            is_engram_overhead: true,
            payload_bytes: None,
            evidence_level: EvidenceLevel::RuntimeMeasured,
            source_kind: "engram_runtime".into(),
            idempotency_key: None,
            metadata: None,
        })
        .unwrap();
    store.mark_interrupted_sessions(Some("ses_ok")).unwrap();
    store
        .finalize_session("ses_crash", "completed", None, fixed_time(), Some(2.0), 0)
        .unwrap();
    let crashed = store.load_session("ses_crash").unwrap().unwrap();
    assert_eq!(crashed.status, "incomplete");
    assert_eq!(
        crashed.incomplete_reason.as_deref(),
        Some("PROCESS_INTERRUPTED")
    );
    let finish_after_crash = store
        .finish_span(
            "spn_crash_active",
            "ok",
            None,
            fixed_time(),
            9.0,
            None,
            None,
        )
        .unwrap();
    assert_eq!(finish_after_crash, SpanFinalizeOutcome::AlreadyFinalized);

    // 5. Ephemeral span write failure marks session incomplete/SPAN_WRITE_FAILED.
    repo.write(".engram/config.yaml", "insights:\n  enabled: true\n");
    let failed_span = record_observable_span(
        repo.path(),
        "test-ephemeral",
        "context_build",
        "engram_compiler",
        Some("context_scoped"),
        "ok",
        None,
        fixed_time(),
        f64::INFINITY,
        true,
        None,
        None,
    );
    assert!(failed_span.is_none());
    let raw = Connection::open(&db_path).unwrap();
    let (ephem_status, ephem_reason): (String, Option<String>) = raw
        .query_row(
            "SELECT status, incomplete_reason FROM insights_sessions WHERE runtime_id = 'test-ephemeral'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(ephem_status, "incomplete");
    assert_eq!(ephem_reason.as_deref(), Some("SPAN_WRITE_FAILED"));
}

#[test]
fn test_p2_1_compiler_token_write_failure_preserves_core_and_marks_partial() {
    let repo = TempRepo::new("compiler_tok_fail");
    repo.write(".engram/config.yaml", "insights:\n  enabled: true\n");
    repo.write(
        "src/lib.rs",
        "pub fn greet(name: &str) -> String { format!(\"hello {name}\") }\n",
    );
    let store = InsightsStore::open(repo.path()).unwrap();
    // Trigger an abort on token measurement inserts while allowing session & span writes.
    store
        .execute_raw_for_test(
            "CREATE TRIGGER fail_token_insert
             BEFORE INSERT ON insights_token_measurements
             BEGIN
                 SELECT RAISE(ABORT, 'simulated token write failure');
             END;",
        )
        .unwrap();
    drop(store);

    // Core Engram operation must STILL succeed!
    let res = context_scoped_optimized(
        repo.path(),
        "greet function",
        500,
        None,
        None,
        DetailLevel::Contracted,
        None,
    )
    .expect("core context build must succeed even if token telemetry write fails");
    assert!(res.estimated_tokens > 0);

    let raw = Connection::open(insights_db_path(repo.path())).unwrap();
    let (status, reason, dropped): (String, Option<String>, i64) = raw
        .query_row(
            "SELECT status, incomplete_reason, dropped_events_count
             FROM insights_sessions WHERE runtime_id = 'engram-context' LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(status, "partial");
    assert_eq!(reason.as_deref(), Some("TOKEN_WRITE_FAILED"));
    assert_eq!(dropped, 1);
}

#[test]
fn test_p2_1_active_only_span_finalization_and_concurrent_race() {
    let repo = TempRepo::new("span_finalize");
    let db_path = insights_db_path(repo.path());
    let mut store = InsightsStore::open(repo.path()).unwrap();
    store
        .start_session(
            "ses_s",
            repo.path(),
            None,
            "test",
            "standalone",
            None,
            fixed_time(),
        )
        .unwrap();

    // Missing span returns NotFound.
    let missing = store.finish_span("spn_missing", "ok", None, fixed_time(), 1.0, None, None);
    assert!(matches!(missing, Err(InsightsStoreError::NotFound(_))));

    // Begin an active span.
    let rec =
        InsightsRecorder::open_explicit(repo.path(), "test", None, "standalone", None).unwrap();
    let sid = rec
        .begin_span(None, "mcp_call", "engram_mcp", Some("engram_doctor"), true)
        .unwrap();

    // Cannot finalize to 'active'.
    let bad_status = store.finish_span(&sid, "active", None, fixed_time(), 1.0, None, None);
    assert!(matches!(bad_status, Err(InsightsStoreError::Validation(_))));

    // First finalization succeeds; repeat returns AlreadyFinalized without overwriting.
    let first = store
        .finish_span(&sid, "ok", None, fixed_time(), 4.5, Some(128), None)
        .unwrap();
    assert_eq!(first, SpanFinalizeOutcome::Finalized);
    let second = store
        .finish_span(
            &sid,
            "error",
            Some("late_overwrite"),
            fixed_time(),
            999.0,
            Some(9999),
            None,
        )
        .unwrap();
    assert_eq!(second, SpanFinalizeOutcome::AlreadyFinalized);
    let raw = Connection::open(&db_path).unwrap();
    let (st, err, dur, bytes): (String, Option<String>, f64, i64) = raw
        .query_row(
            "SELECT status, error_code, duration_ms, payload_bytes FROM insights_spans WHERE span_id = ?1",
            [&sid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(st, "ok");
    assert_eq!(err, None);
    assert!((dur - 4.5).abs() < f64::EPSILON);
    assert_eq!(bytes, 128);

    // Concurrent finalization race: exactly 1 Finalized, 3 AlreadyFinalized.
    let race_sid = rec
        .begin_span(None, "mcp_call", "engram_mcp", Some("engram_why"), true)
        .unwrap();
    let barrier = Arc::new(Barrier::new(4));
    let handles: Vec<_> = (0..4)
        .map(|i| {
            let p = db_path.clone();
            let b = Arc::clone(&barrier);
            let s = race_sid.clone();
            thread::spawn(move || {
                let mut st = InsightsStore::open_at_path(&p).unwrap();
                b.wait();
                st.finish_span(&s, "ok", None, fixed_time(), i as f64 + 1.0, None, None)
                    .unwrap()
            })
        })
        .collect();
    let outcomes: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let finalized = outcomes
        .iter()
        .filter(|o| **o == SpanFinalizeOutcome::Finalized)
        .count();
    let already = outcomes
        .iter()
        .filter(|o| **o == SpanFinalizeOutcome::AlreadyFinalized)
        .count();
    assert_eq!(finalized, 1);
    assert_eq!(already, 3);
}

#[test]
fn test_p2_1_drop_guards_restore_context_across_panics() {
    let repo = TempRepo::new("unwind_guards");
    let outer =
        InsightsRecorder::open_explicit(repo.path(), "outer", None, "standalone", None).unwrap();
    let inner =
        InsightsRecorder::open_explicit(repo.path(), "inner", None, "standalone", None).unwrap();

    // Case 1: Panic inside standalone `with_active` clears context and propagates panic.
    let caught = catch_unwind(AssertUnwindSafe(|| {
        inner.with_active(|| {
            panic!("boom standalone");
        });
    }));
    assert!(caught.is_err(), "panic must not be swallowed");
    assert!(engram::insights::current_active_context().is_none());

    // Case 2: Nested `with_active` + `with_parent_span` restore outer recorder & parent.
    outer.with_active(|| {
        outer.with_parent_span("spn_outer", || {
            let c1 = catch_unwind(AssertUnwindSafe(|| {
                outer.with_parent_span("spn_inner", || {
                    let (_, p) = engram::insights::current_active_context().unwrap();
                    assert_eq!(p.as_deref(), Some("spn_inner"));
                    panic!("boom parent");
                });
            }));
            assert!(c1.is_err());
            let (r, p) = engram::insights::current_active_context().unwrap();
            assert_eq!(r.session_id(), outer.session_id());
            assert_eq!(p.as_deref(), Some("spn_outer"));

            let c2 = catch_unwind(AssertUnwindSafe(|| {
                inner.with_active(|| {
                    let (r2, p2) = engram::insights::current_active_context().unwrap();
                    assert_eq!(r2.session_id(), inner.session_id());
                    assert_eq!(p2, None);
                    panic!("boom nested active");
                });
            }));
            assert!(c2.is_err());
            let (r3, p3) = engram::insights::current_active_context().unwrap();
            assert_eq!(r3.session_id(), outer.session_id());
            assert_eq!(p3.as_deref(), Some("spn_outer"));
        });
        let (r4, p4) = engram::insights::current_active_context().unwrap();
        assert_eq!(r4.session_id(), outer.session_id());
        assert_eq!(p4, None);
    });
    assert!(engram::insights::current_active_context().is_none());
}

#[test]
fn test_p2_1_exact_mcp_tool_allowlist() {
    for &tool in REGISTERED_MCP_TOOLS {
        assert_eq!(sanitize_mcp_tool_name(tool), tool);
    }
    for rejected in [
        "",
        "engram_",
        "engram_secret_token_leak",
        "engram_get_context_evil",
        "ENGRAM_GET_CONTEXT",
        "engram_preflight_handshake",
        "engram_postflight_audit",
        "unknown_tool",
        "engram_get_context; DROP TABLE insights_spans",
    ] {
        assert_eq!(
            sanitize_mcp_tool_name(rejected),
            "<unknown>",
            "expected '{rejected}' to be rejected"
        );
    }
}

#[test]
fn test_p2_1_mcp_registry_matches_definitions_and_excludes_prompts() {
    use std::collections::BTreeSet;

    let mut reg_set = BTreeSet::new();
    for &tool in REGISTERED_MCP_TOOLS {
        assert!(
            reg_set.insert(tool),
            "duplicate entry '{tool}' in REGISTERED_MCP_TOOLS"
        );
    }

    let mut def_set = BTreeSet::new();
    for def in all_tools_definitions().as_array().unwrap() {
        let name = def["name"].as_str().unwrap();
        assert!(
            def_set.insert(name.to_string()),
            "duplicate tool definition '{name}'"
        );
    }
    def_set.insert(
        trace_feature_tool_definition()["name"]
            .as_str()
            .unwrap()
            .to_string(),
    );
    def_set.insert(
        graph_explain_tool_definition()["name"]
            .as_str()
            .unwrap()
            .to_string(),
    );
    // Legacy `tools/call` alias handled in `mcp_call_raw` alongside `engram_prepare_task`.
    def_set.insert("engram_prepare".to_string());

    let reg_owned: BTreeSet<String> = reg_set.iter().map(|s| s.to_string()).collect();
    assert_eq!(
        reg_owned, def_set,
        "REGISTERED_MCP_TOOLS must match exposed tool definitions plus legacy engram_prepare alias"
    );

    let prompt_names: BTreeSet<String> = prompts_definitions()
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap().to_string())
        .collect();
    for prompt in ["engram_preflight_handshake", "engram_postflight_audit"] {
        assert!(
            prompt_names.contains(prompt),
            "expected '{prompt}' to be registered as an MCP prompt"
        );
        assert!(
            !reg_set.contains(prompt),
            "MCP prompt '{prompt}' must not be listed as a tools/call tool"
        );
        assert_eq!(sanitize_mcp_tool_name(prompt), "<unknown>");
    }
}

#[test]
fn test_p2_1_strict_reload_validation_and_diagnostics_retention() {
    let repo = TempRepo::new("strict_reload");
    let mut store = InsightsStore::open(repo.path()).unwrap();
    store
        .start_session(
            "ses_v",
            repo.path(),
            None,
            "test",
            "standalone",
            None,
            fixed_time(),
        )
        .unwrap();

    let usage = normalize_anthropic_usage(
        &json!({
            "input_tokens": 100,
            "cache_read_input_tokens": 20,
            "cache_creation_input_tokens": 10,
            "output_tokens": 50
        }),
        "claude-sonnet-test",
        Some("msg_p2_1".into()),
        Some(fixed_time()),
    )
    .unwrap();
    assert_eq!(
        store
            .record_token_measurement(
                "tok_v",
                "ses_v",
                None,
                &usage,
                &ContextTokenDiagnostics::default(),
                fixed_time(),
                None,
            )
            .unwrap(),
        PersistOutcome::Inserted
    );

    // 1. Malformed measured_at in token table is rejected as CorruptedDatabase.
    store
        .execute_raw_for_test(
            "UPDATE insights_token_measurements SET measured_at = 'not-a-timestamp' WHERE measurement_id = 'tok_v'",
        )
        .unwrap();
    assert!(matches!(
        store.load_token_usage("tok_v"),
        Err(InsightsStoreError::CorruptedDatabase(_))
    ));
    store
        .execute_raw_for_test(&format!(
            "UPDATE insights_token_measurements SET measured_at = '{}' WHERE measurement_id = 'tok_v'",
            fixed_time().to_rfc3339()
        ))
        .unwrap();

    // 2. Negative integer value in token table is rejected as CorruptedDatabase.
    store
        .execute_raw_for_test(
            "UPDATE insights_token_measurements SET uncached_input_tokens = -5 WHERE measurement_id = 'tok_v'",
        )
        .unwrap();
    assert!(matches!(
        store.load_token_usage("tok_v"),
        Err(InsightsStoreError::CorruptedDatabase(_))
    ));
    store
        .execute_raw_for_test(
            "UPDATE insights_token_measurements SET uncached_input_tokens = 100 WHERE measurement_id = 'tok_v'",
        )
        .unwrap();
    assert_eq!(
        store
            .load_token_usage("tok_v")
            .unwrap()
            .response_id
            .as_deref(),
        Some("msg_p2_1")
    );

    // 3. Negative provider_billed_cost_micros rejected as CorruptedDatabase.
    let pricing = sample_pricing();
    let bd = calculate_cost_breakdown(&usage, &pricing, Some(fixed_time()));
    store
        .record_cost_breakdown(
            "cst_neg",
            "ses_v",
            Some("tok_v"),
            &usage,
            &bd,
            fixed_time(),
            None,
        )
        .unwrap();
    let ev = InvoiceVerificationEvidence {
        provider: ProviderKind::Anthropic,
        invoice_id: "inv_neg".into(),
        authority_source: "billing_export".into(),
        billing_period_start: "2026-12-01".into(),
        billing_period_end: "2026-12-31".into(),
        document_sha256: "d".repeat(64),
        usage_sha256: canonical_usage_sha256(&usage),
        pricing_sha256: canonical_pricing_sha256(&pricing),
        billed_amount_micros: MicroDollars::from_micros(1000),
        verified_at: fixed_time(),
    };
    let ev_json = serde_json::to_string(&ev).unwrap().replace('\'', "''");
    store
        .execute_raw_for_test(&format!(
            "UPDATE insights_cost_records SET invoice_evidence_json = '{ev_json}', provider_billed_cost_micros = -10 WHERE cost_id = 'cst_neg'"
        ))
        .unwrap();
    assert!(matches!(
        store.load_cost_breakdown("cst_neg", &usage),
        Err(InsightsStoreError::CorruptedDatabase(_))
    ));

    // 4. Tampered estimated_unavailable_reason rejected as CorruptedDatabase.
    let miss_pricing = missing_rate_pricing();
    let miss_bd = calculate_cost_breakdown(&usage, &miss_pricing, Some(fixed_time()));
    store
        .record_cost_breakdown(
            "cst_miss",
            "ses_v",
            Some("tok_v"),
            &usage,
            &miss_bd,
            fixed_time(),
            None,
        )
        .unwrap();
    assert!(store.load_cost_breakdown("cst_miss", &usage).is_ok());
    store
        .execute_raw_for_test(
            "UPDATE insights_cost_records SET estimated_unavailable_reason = 'ARITHMETIC_OVERFLOW' WHERE cost_id = 'cst_miss'",
        )
        .unwrap();
    assert!(matches!(
        store.load_cost_breakdown("cst_miss", &usage),
        Err(InsightsStoreError::CorruptedDatabase(_))
    ));

    // 5. Malformed measured_at in cost table rejected as CorruptedDatabase.
    store
        .execute_raw_for_test(
            "UPDATE insights_cost_records SET estimated_unavailable_reason = 'MISSING_PRICING_RATE', measured_at = 'bad-ts' WHERE cost_id = 'cst_miss'",
        )
        .unwrap();
    assert!(matches!(
        store.load_cost_breakdown("cst_miss", &usage),
        Err(InsightsStoreError::CorruptedDatabase(_))
    ));

    // 6. Retention purge deletes expired rows from insights_recorder_diagnostics.
    let old_ts = (fixed_time() - Duration::days(120)).to_rfc3339();
    let recent_ts = (fixed_time() - Duration::days(5)).to_rfc3339();
    store
        .execute_raw_for_test(&format!(
            "INSERT INTO insights_recorder_diagnostics (recorded_at, session_id, error_kind, detail) VALUES ('{old_ts}', NULL, 'OLD', 'old detail');
             INSERT INTO insights_recorder_diagnostics (recorded_at, session_id, error_kind, detail) VALUES ('{recent_ts}', NULL, 'NEW', 'new detail');"
        ))
        .unwrap();
    store.purge_expired(90, fixed_time()).unwrap();
    let raw = Connection::open(insights_db_path(repo.path())).unwrap();
    let diag_kinds: Vec<String> = raw
        .prepare("SELECT error_kind FROM insights_recorder_diagnostics")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert_eq!(diag_kinds, vec!["NEW".to_string()]);

    // 7. SessionStatus::Partial serde matches SQLite status and is not complete.
    let parsed: engram::insights::SessionStatus = serde_json::from_str("\"partial\"").unwrap();
    assert_eq!(parsed, engram::insights::SessionStatus::Partial);
    assert!(!parsed.is_complete());
}
