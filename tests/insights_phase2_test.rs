//! Deterministic Phase 2 test suite for Engram Efficiency Insights
//! local persistence (`.engram/insights.db`), opt-in configuration, privacy,
//! failure isolation, nested-span accounting, and runtime instrumentation.
//!
//! All tests use disposable temp directories and never touch protected `.engram/` fixtures.

use chrono::{Duration, TimeZone, Utc};
use engram::budget::DetailLevel;
use engram::compiler::context_scoped_optimized;
use engram::empirical_live::budget::MicroDollars;
use engram::insights::{
    CURRENT_INSIGHTS_SCHEMA_VERSION, CacheRateFallbackPolicy, ComparisonDescriptor,
    ContextTokenDiagnostics, CounterfactualPair, EvidenceLevel, InsightsConfig, InsightsError,
    InsightsRecorder, InsightsStore, InsightsStoreError, InvoiceAuthorityVerifier,
    InvoiceVerificationEvidence, PersistOutcome, PricingCategory, PricingSnapshot, ProviderKind,
    RequestLifecycleCounts, SessionSnapshot, SessionStatus, SpanRecord, ToolCallCounts,
    calculate_cost_breakdown, canonical_pricing_sha256, canonical_usage_sha256, insights_db_path,
    normalize_anthropic_usage, purge_insights_files, redact_diagnostic, sanitize_span_metadata,
};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Instant;
use uuid::Uuid;

struct TempRepo(PathBuf);

impl TempRepo {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("engram_insights_p2_{tag}_{}", Uuid::new_v4()));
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
    Utc.with_ymd_and_hms(2026, 12, 28, 8, 0, 0).unwrap()
}

fn sonnet_pricing() -> PricingSnapshot {
    PricingSnapshot {
        provider: ProviderKind::Anthropic,
        model_id: "claude-3-7-sonnet-20250219".to_string(),
        currency: "USD".to_string(),
        input_cost_per_million: MicroDollars::from_micros(3_000_000),
        output_cost_per_million: MicroDollars::from_micros(15_000_000),
        cache_read_cost_per_million: Some(MicroDollars::from_micros(300_000)),
        cache_write_cost_per_million: Some(MicroDollars::from_micros(3_750_000)),
        cache_rate_fallback: CacheRateFallbackPolicy::RequireExplicitRate,
        source: "reference-test-schedule".to_string(),
        effective_date: "2025-02-19".to_string(),
        pricing_category: PricingCategory::Standard,
    }
}

// 1 & 2 & 3. Database creation, reopening, schema migration, and WAL mode
#[test]
fn test_p2_db_creation_reopen_migration_and_wal() {
    let repo = TempRepo::new("create_wal");
    let mut store = InsightsStore::open(repo.path()).unwrap();
    assert_eq!(store.journal_mode().unwrap(), "wal");
    assert_eq!(
        store.schema_version().unwrap(),
        CURRENT_INSIGHTS_SCHEMA_VERSION
    );
    assert!(insights_db_path(repo.path()).is_file());

    let inserted = store
        .start_session(
            "ses_1",
            repo.path(),
            Some("abc123"),
            "cli",
            "standalone",
            None,
            fixed_time(),
        )
        .unwrap();
    assert_eq!(inserted, PersistOutcome::Inserted);
    drop(store);

    // Reopen cleanly — data persists and migrations are idempotent.
    let store2 = InsightsStore::open(repo.path()).unwrap();
    assert_eq!(
        store2.schema_version().unwrap(),
        CURRENT_INSIGHTS_SCHEMA_VERSION
    );
    let ses = store2.load_session("ses_1").unwrap().unwrap();
    assert_eq!(ses.status, "active");
    assert_eq!(ses.runtime_id, "cli");
    // Absolute repo path must NOT be stored verbatim in repo_id.
    assert!(!ses.repo_id.contains("engram_insights_p2"));

    // Future incompatible schema version fails explicitly without modifying DB.
    store2
        .execute_raw_for_test(
            "INSERT INTO insights_schema_migrations (version, applied_at, description)
             VALUES (99, '2026-12-28T00:00:00Z', 'future');",
        )
        .unwrap();
    drop(store2);
    let err = match InsightsStore::open(repo.path()) {
        Ok(_) => panic!("Expected IncompatibleSchema error"),
        Err(e) => e,
    };
    assert_eq!(
        err,
        InsightsStoreError::IncompatibleSchema {
            found: 99,
            supported: CURRENT_INSIGHTS_SCHEMA_VERSION
        }
    );
}

// 4. Transaction rollback (FK violation leaves counts untouched)
#[test]
fn test_p2_transaction_rollback_on_fk_violation() {
    let repo = TempRepo::new("rollback");
    let mut store = InsightsStore::open(repo.path()).unwrap();
    let bad_span = SpanRecord {
        span_id: "spn_orphan".to_string(),
        session_id: "does_not_exist".to_string(),
        parent_span_id: None,
        span_kind: "mcp_call".to_string(),
        logical_request_id: None,
        attempt_number: None,
        tool_name: Some("engram_get_context".to_string()),
        origin: "engram_mcp".to_string(),
        status: "ok".to_string(),
        error_code: None,
        started_at: fixed_time(),
        ended_at: Some(fixed_time()),
        duration_ms: Some(12.5),
        is_engram_overhead: true,
        payload_bytes: Some(500),
        evidence_level: EvidenceLevel::RuntimeMeasured,
        source_kind: "engram_runtime".to_string(),
        idempotency_key: None,
        metadata: None,
    };
    assert!(store.record_span(&bad_span).is_err());
    assert_eq!(store.table_counts().unwrap(), (0, 0, 0, 0));
}

// 5. Concurrent writes across threads
#[test]
fn test_p2_concurrent_writes() {
    let repo = TempRepo::new("concurrent");
    let _init = InsightsStore::open(repo.path()).unwrap();
    let mut handles = Vec::new();
    for t in 0..4u32 {
        let p = repo.path().to_path_buf();
        handles.push(thread::spawn(move || {
            let mut store = InsightsStore::open(&p).unwrap();
            let ses_id = format!("ses_t_{t}");
            store
                .start_session(
                    &ses_id,
                    &p,
                    None,
                    "thread-test",
                    "standalone",
                    None,
                    fixed_time(),
                )
                .unwrap();
            for i in 0..10u32 {
                store
                    .record_span(&SpanRecord {
                        span_id: format!("spn_t{t}_{i}"),
                        session_id: ses_id.clone(),
                        parent_span_id: None,
                        span_kind: "mcp_call".to_string(),
                        logical_request_id: None,
                        attempt_number: None,
                        tool_name: Some("engram_get_context".to_string()),
                        origin: "engram_mcp".to_string(),
                        status: "ok".to_string(),
                        error_code: None,
                        started_at: fixed_time(),
                        ended_at: Some(fixed_time()),
                        duration_ms: Some(1.5),
                        is_engram_overhead: true,
                        payload_bytes: Some(100),
                        evidence_level: EvidenceLevel::RuntimeMeasured,
                        source_kind: "engram_runtime".to_string(),
                        idempotency_key: Some(format!("idem_t{t}_{i}")),
                        metadata: None,
                    })
                    .unwrap();
            }
            store
                .finalize_session(&ses_id, "completed", None, fixed_time(), Some(15.0), 0)
                .unwrap();
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    let store = InsightsStore::open(repo.path()).unwrap();
    assert_eq!(store.table_counts().unwrap(), (4, 40, 0, 0));
}

// 6 & 7. Disabled-by-default and explicit enable/disable + invalid config fails safely OFF
#[test]
fn test_p2_opt_in_default_off_and_safe_config_fallback() {
    let repo = TempRepo::new("opt_in");
    // No config file -> disabled, no DB or .engram directory created.
    assert!(!InsightsConfig::load(repo.path()).config.enabled);
    assert!(InsightsRecorder::open_if_enabled(repo.path(), "test").is_none());
    assert!(!repo.path().join(".engram").exists());

    // Config present without `insights:` section -> still disabled.
    repo.write(
        ".engram/config.yaml",
        "schema_version: 1\ndefault_token_budget: 1200\n",
    );
    assert!(!InsightsConfig::load(repo.path()).config.enabled);
    assert!(!insights_db_path(repo.path()).exists());

    // Malformed YAML or out-of-range retention_days -> fails safely OFF with diagnostic.
    let bad_yaml = InsightsConfig::parse_yaml("insights: [unclosed");
    assert!(!bad_yaml.config.enabled);
    assert!(bad_yaml.diagnostic.is_some());

    let bad_ret = InsightsConfig::parse_yaml("insights:\n  enabled: true\n  retention_days: 0\n");
    assert!(!bad_ret.config.enabled);
    assert!(bad_ret.diagnostic.is_some());

    let unknown_field =
        InsightsConfig::parse_yaml("insights:\n  enabled: true\n  upload_url: https://evil\n");
    assert!(!unknown_field.config.enabled);
    assert!(unknown_field.diagnostic.is_some());

    // Explicitly opt in -> DB created and persists a session.
    repo.write(
        ".engram/config.yaml",
        "insights:\n  enabled: true\n  retention_days: 30\n",
    );
    let res = InsightsConfig::load(repo.path());
    assert!(res.config.enabled);
    assert_eq!(res.config.retention_days, 30);
    let rec = InsightsRecorder::open_if_enabled(repo.path(), "test-optin").unwrap();
    let sid = rec.session_id().to_string();
    rec.finalize("completed", None);
    assert!(insights_db_path(repo.path()).is_file());

    // Disabling afterwards must NOT erase historical rows.
    repo.write(".engram/config.yaml", "insights:\n  enabled: false\n");
    assert!(InsightsRecorder::open_if_enabled(repo.path(), "test-optout").is_none());
    let store = InsightsStore::open(repo.path()).unwrap();
    assert!(store.load_session(&sid).unwrap().is_some());
}

// 8 & 13. Typed measurement persistence, reload, missing None preserved, invalid/mismatched rejected
#[test]
fn test_p2_typed_measurement_and_cost_roundtrip_integrity() {
    let repo = TempRepo::new("accounting_rt");
    let mut store = InsightsStore::open(repo.path()).unwrap();
    store
        .start_session(
            "ses_acc",
            repo.path(),
            Some("r1"),
            "harness",
            "treatment",
            None,
            fixed_time(),
        )
        .unwrap();

    // Anthropic usage with response_id AND omitted cache buckets (None stays SQL NULL, response_id round-trips).
    let usage = normalize_anthropic_usage(
        &json!({ "input_tokens": 1200, "output_tokens": 300 }),
        "claude-3-7-sonnet-20250219",
        Some("msg_rt_01".to_string()),
        Some(fixed_time()),
    )
    .unwrap();
    let ctx_diag = ContextTokenDiagnostics {
        retrieved_tokens: Some(450),
        excluded_tokens: Some(800),
        instruction_overhead_tokens: None,
        wire_overhead_tokens: None,
    };
    store
        .record_token_measurement(
            "tok_1",
            "ses_acc",
            None,
            &usage,
            &ctx_diag,
            fixed_time(),
            Some("k1"),
        )
        .unwrap();
    let reloaded = store.load_token_usage("tok_1").unwrap();
    assert_eq!(reloaded.evidence_level, EvidenceLevel::ProviderVerified);
    assert_eq!(reloaded.response_id.as_deref(), Some("msg_rt_01"));
    assert_eq!(reloaded.uncached_input_tokens, Some(1200));
    assert_eq!(reloaded.cache_read_input_tokens, None);
    assert_eq!(reloaded.cache_write_input_tokens, None);
    assert_eq!(reloaded.output_tokens, Some(300));
    assert_eq!(reloaded.derived_total_input_tokens, Some(1200));

    // Persist cost breakdown + independent invoice verification test double.
    let pricing = sonnet_pricing();
    let mut cost = calculate_cost_breakdown(&usage, &pricing, Some(fixed_time()));
    struct AllowTest;
    impl InvoiceAuthorityVerifier for AllowTest {
        fn verify_invoice(
            &self,
            _evidence: &InvoiceVerificationEvidence,
            _amount: MicroDollars,
            _currency: &str,
        ) -> Result<(), InsightsError> {
            Ok(())
        }
    }
    let inv = InvoiceVerificationEvidence {
        provider: ProviderKind::Anthropic,
        invoice_id: "inv_p2_1".to_string(),
        authority_source: "billing-export://test".to_string(),
        billing_period_start: "2026-12-01".to_string(),
        billing_period_end: "2026-12-31".to_string(),
        document_sha256: "c".repeat(64),
        usage_sha256: canonical_usage_sha256(&usage),
        pricing_sha256: canonical_pricing_sha256(&pricing),
        billed_amount_micros: MicroDollars::from_micros(8100),
        verified_at: fixed_time(),
    };
    cost.attach_invoice_verified_cost(MicroDollars::from_micros(8100), "USD", inv, &AllowTest)
        .unwrap();
    store
        .record_cost_breakdown(
            "cost_1",
            "ses_acc",
            Some("tok_1"),
            &usage,
            &cost,
            fixed_time(),
            Some("ck1"),
        )
        .unwrap();
    let reloaded_cost = store.load_cost_breakdown("cost_1", &usage).unwrap();
    assert_eq!(
        reloaded_cost.estimated_total_cost.value.as_option(),
        Some(&MicroDollars::from_micros(8100))
    );
    assert!(reloaded_cost.estimated_total_cost.is_estimate);
    assert!(!reloaded_cost.estimated_total_cost.invoice_verified);
    assert!(reloaded_cost.provider_billed_cost.source.invoice_verified);

    // Mismatched usage rejected on write.
    let other_usage = normalize_anthropic_usage(
        &json!({ "input_tokens": 500, "output_tokens": 50 }),
        "claude-3-7-sonnet-20250219",
        None,
        Some(fixed_time()),
    )
    .unwrap();
    assert!(
        store
            .record_cost_breakdown(
                "cost_bad",
                "ses_acc",
                None,
                &other_usage,
                &cost,
                fixed_time(),
                None
            )
            .is_err()
    );

    // Direct SQLite tampering of a cost bucket column is caught on reload.
    store
        .execute_raw_for_test(
            "UPDATE insights_cost_records SET input_cost_micros = 1 WHERE cost_id = 'cost_1';",
        )
        .unwrap();
    assert!(matches!(
        store.load_cost_breakdown("cost_1", &usage),
        Err(InsightsStoreError::CorruptedDatabase(_))
    ));

    // Half-null invoice tampering must also return CorruptedDatabase (never silently ignored).
    store
        .record_cost_breakdown(
            "cost_2",
            "ses_acc",
            Some("tok_1"),
            &usage,
            &cost,
            fixed_time(),
            Some("ck2"),
        )
        .unwrap();
    store
        .execute_raw_for_test(
            "UPDATE insights_cost_records SET invoice_evidence_json = NULL WHERE cost_id = 'cost_2';",
        )
        .unwrap();
    assert!(matches!(
        store.load_cost_breakdown("cost_2", &usage),
        Err(InsightsStoreError::CorruptedDatabase(_))
    ));

    // Mismatched measurement_id usage_sha256 rejected on write.
    let other_cost = calculate_cost_breakdown(&other_usage, &pricing, Some(fixed_time()));
    assert!(
        store
            .record_cost_breakdown(
                "cost_wrong_meas",
                "ses_acc",
                Some("tok_1"),
                &other_usage,
                &other_cost,
                fixed_time(),
                None,
            )
            .is_err()
    );
}

// 9 & 10 & 11 & 12. Nested spans (no double count), request retries, MCP counts, interrupted, duplicates
#[test]
fn test_p2_spans_nested_overhead_retries_interrupted_and_idempotency() {
    let repo = TempRepo::new("spans");
    let mut store = InsightsStore::open(repo.path()).unwrap();
    store
        .start_session(
            "ses_nest",
            repo.path(),
            None,
            "mcp",
            "standalone",
            None,
            fixed_time(),
        )
        .unwrap();

    // Parent mcp_call (100ms) + child context_build (40ms) + child index (25ms).
    let parent = SpanRecord {
        span_id: "spn_parent".to_string(),
        session_id: "ses_nest".to_string(),
        parent_span_id: None,
        span_kind: "mcp_call".to_string(),
        logical_request_id: None,
        attempt_number: None,
        tool_name: Some("engram_get_context".to_string()),
        origin: "engram_mcp".to_string(),
        status: "ok".to_string(),
        error_code: None,
        started_at: fixed_time(),
        ended_at: Some(fixed_time()),
        duration_ms: Some(100.0),
        is_engram_overhead: true,
        payload_bytes: Some(2048),
        evidence_level: EvidenceLevel::RuntimeMeasured,
        source_kind: "engram_runtime".to_string(),
        idempotency_key: Some("idem_parent".to_string()),
        metadata: None,
    };
    assert_eq!(
        store.record_span(&parent).unwrap(),
        PersistOutcome::Inserted
    );
    // Duplicate idempotency_key ignored.
    assert_eq!(
        store.record_span(&parent).unwrap(),
        PersistOutcome::DuplicateIgnored
    );

    for (id, kind, ms) in [("spn_c1", "context_build", 40.0), ("spn_c2", "index", 25.0)] {
        store
            .record_span(&SpanRecord {
                span_id: id.to_string(),
                parent_span_id: Some("spn_parent".to_string()),
                span_kind: kind.to_string(),
                duration_ms: Some(ms),
                idempotency_key: None,
                ..parent.clone()
            })
            .unwrap();
    }
    // Second MCP call that errored (20ms).
    store
        .record_span(&SpanRecord {
            span_id: "spn_err".to_string(),
            parent_span_id: None,
            status: "error".to_string(),
            error_code: Some("tool_call_error".to_string()),
            duration_ms: Some(20.0),
            idempotency_key: None,
            ..parent.clone()
        })
        .unwrap();

    // Effective overhead = 100 + 20 = 120ms (NOT 100 + 40 + 25 + 20 = 185ms!).
    let overhead = store.session_effective_overhead_ms("ses_nest").unwrap();
    assert!((overhead - 120.0).abs() < 1e-6, "got {overhead}");
    assert_eq!(store.session_mcp_call_counts("ses_nest").unwrap(), (2, 1));

    // Retry accounting: 1 logical request with 3 network attempts.
    for attempt in 1..=3u32 {
        store
            .record_span(&SpanRecord {
                span_id: format!("spn_att_{attempt}"),
                parent_span_id: None,
                span_kind: "network_attempt".to_string(),
                logical_request_id: Some("req_1".to_string()),
                attempt_number: Some(attempt),
                origin: "host_adapter".to_string(),
                status: if attempt < 3 { "error" } else { "ok" }.to_string(),
                duration_ms: Some(50.0),
                is_engram_overhead: false,
                idempotency_key: None,
                ..parent.clone()
            })
            .unwrap();
    }
    assert_eq!(
        store.session_request_counts("ses_nest").unwrap(),
        (Some(1), Some(3))
    );

    // Negative / NaN duration rejected.
    let mut bad_dur = parent;
    bad_dur.span_id = "spn_nan".to_string();
    bad_dur.idempotency_key = None;
    bad_dur.duration_ms = Some(f64::NAN);
    assert!(store.record_span(&bad_dur).is_err());

    // Open session + open span left active -> marked interrupted without fabricating duration.
    store
        .start_session(
            "ses_crash",
            repo.path(),
            None,
            "mcp",
            "standalone",
            None,
            fixed_time(),
        )
        .unwrap();
    store
        .record_span(&SpanRecord {
            span_id: "spn_open".to_string(),
            session_id: "ses_crash".to_string(),
            parent_span_id: None,
            span_kind: "mcp_call".to_string(),
            logical_request_id: None,
            attempt_number: None,
            tool_name: Some("engram_inspect_symbol".to_string()),
            origin: "engram_mcp".to_string(),
            status: "active".to_string(),
            error_code: None,
            started_at: fixed_time(),
            ended_at: None,
            duration_ms: None,
            is_engram_overhead: true,
            payload_bytes: None,
            evidence_level: EvidenceLevel::RuntimeMeasured,
            source_kind: "engram_runtime".to_string(),
            idempotency_key: None,
            metadata: None,
        })
        .unwrap();
    let marked = store.mark_interrupted_sessions(Some("ses_nest")).unwrap();
    assert_eq!(marked, 1);
    let crashed = store.load_session("ses_crash").unwrap().unwrap();
    assert_eq!(crashed.status, "incomplete");
    assert_eq!(
        crashed.incomplete_reason.as_deref(),
        Some("PROCESS_INTERRUPTED")
    );
    assert_eq!(crashed.ended_at, None);
    assert_eq!(crashed.e2e_duration_ms, None);

    // Comparison pair persistence check.
    let desc = ComparisonDescriptor {
        task_id: "t1".into(),
        repo_revision: "rev1".into(),
        model_id: "claude-3-7-sonnet-20250219".into(),
        config_digest: "cfg".into(),
        measurement_protocol: "engram-insights/v1".into(),
        provider: Some(ProviderKind::Anthropic),
        tokenizer_id: None,
        tokenizer_version: None,
    };
    let u = normalize_anthropic_usage(
        &json!({ "input_tokens": 100, "output_tokens": 20 }),
        "claude-3-7-sonnet-20250219",
        None,
        Some(fixed_time()),
    )
    .unwrap();
    let p = sonnet_pricing();
    let pair = CounterfactualPair {
        pair_id: "pair_p2_1".into(),
        control: SessionSnapshot::new_with_pricing(
            "ses_nest",
            "h",
            desc.clone(),
            SessionStatus::Completed,
            u.clone(),
            RequestLifecycleCounts::default(),
            ToolCallCounts::default(),
            None,
            Some(&p),
            Some(true),
            Some(fixed_time()),
        )
        .unwrap(),
        treatment: SessionSnapshot::new_with_pricing(
            "ses_crash",
            "h",
            desc,
            SessionStatus::Incomplete,
            u,
            RequestLifecycleCounts::default(),
            ToolCallCounts::default(),
            None,
            Some(&p),
            None,
            Some(fixed_time()),
        )
        .unwrap(),
    };
    assert_eq!(
        store.record_comparison_pair(&pair, fixed_time()).unwrap(),
        PersistOutcome::Inserted
    );
}

// 14 & 15. Database corruption & write failure isolation
#[test]
fn test_p2_corruption_and_non_fatal_failure_isolation() {
    let repo = TempRepo::new("corrupt");
    repo.write(".engram/config.yaml", "insights:\n  enabled: true\n");
    let db_path = insights_db_path(repo.path());
    fs::write(&db_path, b"NOT A SQLITE DATABASE GARBAGE BYTES").unwrap();
    let core_marker = repo.path().join(".engram").join("derived_symbols.db");
    fs::write(&core_marker, b"CORE_DB_SENTINEL").unwrap();

    // Direct open fails explicitly with CorruptedDatabase and preserves file.
    let err = match InsightsStore::open(repo.path()) {
        Ok(_) => panic!("Expected CorruptedDatabase error"),
        Err(e) => e,
    };
    assert!(matches!(err, InsightsStoreError::CorruptedDatabase(_)));
    assert_eq!(
        fs::read(&db_path).unwrap(),
        b"NOT A SQLITE DATABASE GARBAGE BYTES"
    );
    assert_eq!(fs::read(&core_marker).unwrap(), b"CORE_DB_SENTINEL");

    // Non-fatal recorder returns None instead of failing core operations.
    assert!(InsightsRecorder::open_if_enabled(repo.path(), "mcp").is_none());

    // Write failure increments dropped_events without panicking.
    let repo2 = TempRepo::new("drop_count");
    repo2.write(".engram/config.yaml", "insights:\n  enabled: true\n");
    let rec = InsightsRecorder::open_if_enabled(repo2.path(), "test").unwrap();
    let res = rec.record_span(&SpanRecord {
        span_id: "spn_bad_fk".to_string(),
        session_id: "nonexistent_session".to_string(),
        parent_span_id: None,
        span_kind: "mcp_call".to_string(),
        logical_request_id: None,
        attempt_number: None,
        tool_name: None,
        origin: "engram_mcp".to_string(),
        status: "ok".to_string(),
        error_code: None,
        started_at: fixed_time(),
        ended_at: Some(fixed_time()),
        duration_ms: Some(1.0),
        is_engram_overhead: true,
        payload_bytes: None,
        evidence_level: EvidenceLevel::RuntimeMeasured,
        source_kind: "engram_runtime".to_string(),
        idempotency_key: None,
        metadata: None,
    });
    assert!(res.is_none());
    assert_eq!(rec.dropped_events(), 1);
    assert!(!rec.diagnostics().is_empty());
}

// 16 & 17. Privacy exclusions, retention purge, and file purge isolation
#[test]
fn test_p2_privacy_redaction_retention_and_purge_isolation() {
    let raw_meta = json!({
        "prompt": "SECRET USER PROMPT TEXT",
        "completion": "SECRET MODEL OUTPUT",
        "source_code": "fn main() { let key = 42; }",
        "file_path": "C:\\Users\\Alice\\secret.rs",
        "api_key": "sk-1234567890abcdefghij",
        "token_budget": 1200,
        "budget_status": "WITHIN_BUDGET",
        "guard_status": "C:\\Users\\Alice\\leak",
        "language_filter": "Bearer abcdefghijklmnop",
    });
    let clean = sanitize_span_metadata(&raw_meta).unwrap();
    assert!(clean.contains("\"token_budget\":1200"));
    assert!(clean.contains("\"budget_status\":\"WITHIN_BUDGET\""));
    for forbidden in [
        "SECRET USER PROMPT",
        "SECRET MODEL OUTPUT",
        "fn main()",
        "Alice",
        "sk-1234567890",
        "Bearer ",
    ] {
        assert!(!clean.contains(forbidden), "leaked {forbidden}: {clean}");
    }

    let redacted = redact_diagnostic(
        "err at C:\\Users\\Bob\\repo\\file.rs using sk-abcdefghijkl and /home/bob/.ssh/id_rsa",
    );
    assert!(!redacted.contains("Bob"));
    assert!(!redacted.contains("sk-abcdefghijkl"));
    assert!(!redacted.contains("/home/bob"));

    // Retention purge removes only expired sessions; purge_insights_files leaves core files untouched.
    let repo = TempRepo::new("purge");
    let mut store = InsightsStore::open(repo.path()).unwrap();
    let old_ts = fixed_time() - Duration::days(120);
    let new_ts = fixed_time() - Duration::days(10);
    store
        .start_session(
            "ses_old",
            repo.path(),
            None,
            "cli",
            "standalone",
            None,
            old_ts,
        )
        .unwrap();
    store
        .start_session(
            "ses_new",
            repo.path(),
            None,
            "cli",
            "standalone",
            None,
            new_ts,
        )
        .unwrap();
    let report = store.purge_expired(90, fixed_time()).unwrap();
    assert_eq!(report.deleted_sessions, 1);
    assert!(store.load_session("ses_old").unwrap().is_none());
    assert!(store.load_session("ses_new").unwrap().is_some());
    drop(store);

    // Plant sentinel core Engram files.
    repo.write(".engram/derived_symbols.db", "keep-symbols");
    repo.write(".engram/knowledge_graph.db", "keep-kg");
    repo.write(".engram/memory.yaml", "version: 1\nmemories: []\n");
    repo.write(".engram/config.yaml", "insights:\n  enabled: false\n");
    repo.write(".engram/events/events.jsonl", "{}\n");

    let purged = purge_insights_files(repo.path()).unwrap();
    assert!(
        purged
            .removed_files
            .iter()
            .any(|f| f == ".engram/insights.db")
    );
    assert!(!insights_db_path(repo.path()).exists());
    assert!(repo.path().join(".engram/derived_symbols.db").exists());
    assert!(repo.path().join(".engram/knowledge_graph.db").exists());
    assert!(repo.path().join(".engram/memory.yaml").exists());
    assert!(repo.path().join(".engram/config.yaml").exists());
    assert!(repo.path().join(".engram/events/events.jsonl").exists());
}

// 18. Git-ignore rules exclude insights DB and WAL/SHM sidecars
#[test]
fn test_p2_gitignore_excludes_insights_db_and_wal_sidecars() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for rel in [
        ".engram/insights.db",
        ".engram/insights.db-wal",
        ".engram/insights.db-shm",
    ] {
        let out = Command::new("git")
            .args(["check-ignore", rel])
            .current_dir(&manifest_dir)
            .output()
            .expect("git check-ignore");
        assert!(out.status.success(), "{rel} must be ignored by .gitignore");
    }
}

// 19 & 20 & Performance measurement: runtime hook with disabled (zero DB) vs enabled + timing
#[test]
fn test_p2_runtime_hook_disabled_vs_enabled_and_overhead_measurement() {
    let repo = TempRepo::new("runtime_hook");
    repo.write("src/lib.rs", "pub fn alpha(x: i32) -> i32 { x + 1 }\n");
    repo.write(".engram/config.yaml", "schema_version: 1\n");
    engram::analyzer::analyze(repo.path()).unwrap();

    // Disabled path: zero DB side effects and fast check.
    let disabled_start = Instant::now();
    for _ in 0..100 {
        assert!(InsightsRecorder::open_if_enabled(repo.path(), "bench").is_none());
    }
    let disabled_us = disabled_start.elapsed().as_secs_f64() * 1_000_000.0 / 100.0;
    let _ = context_scoped_optimized(
        repo.path(),
        "alpha increment",
        1200,
        None,
        None,
        DetailLevel::Contracted,
        None,
    )
    .unwrap();
    assert!(!insights_db_path(repo.path()).exists());
    assert!(!PathBuf::from(format!("{}-wal", insights_db_path(repo.path()).display())).exists());

    // Opt in -> context compilation records span + LOCALLY_TOKENIZED measurement (no provider tokens).
    repo.write(
        ".engram/config.yaml",
        "schema_version: 1\ninsights:\n  enabled: true\n",
    );
    let _ = context_scoped_optimized(
        repo.path(),
        "alpha increment",
        1200,
        None,
        None,
        DetailLevel::Contracted,
        None,
    )
    .unwrap();
    let mut store = InsightsStore::open(repo.path()).unwrap();
    let (sessions, spans, tokens, costs) = store.table_counts().unwrap();
    assert!(sessions >= 1 && spans >= 1 && tokens >= 1);
    assert_eq!(costs, 0);

    // Measure enabled durable WAL + synchronous=FULL span write latency (50 iterations).
    store
        .start_session(
            "ses_perf",
            repo.path(),
            None,
            "bench",
            "standalone",
            None,
            fixed_time(),
        )
        .unwrap();
    // Verify two concurrent live InsightsRecorder sessions do NOT clobber each other.
    let rec_a = InsightsRecorder::open_if_enabled(repo.path(), "mcp-live").unwrap();
    let rec_b = InsightsRecorder::open_if_enabled(repo.path(), "cli-live").unwrap();
    let store_chk = InsightsStore::open(repo.path()).unwrap();
    assert_eq!(
        store_chk
            .load_session(rec_a.session_id())
            .unwrap()
            .unwrap()
            .status,
        "active"
    );
    assert_eq!(
        store_chk
            .load_session(rec_b.session_id())
            .unwrap()
            .unwrap()
            .status,
        "active"
    );
    drop(store_chk);
    rec_a.finalize("completed", None);
    rec_b.finalize("completed", None);

    // Verify record_observable_span returns None when insert fails (e.g., invalid duration).
    let rec_fail = InsightsRecorder::open_if_enabled(repo.path(), "fail-test").unwrap();
    let bad_res = rec_fail.with_active(|| {
        engram::insights::record_observable_span(
            repo.path(),
            "fail-test",
            "context_build",
            "engram_compiler",
            Some("context_scoped"),
            "ok",
            None,
            fixed_time(),
            f64::NAN,
            true,
            None,
            None,
        )
    });
    assert!(bad_res.is_none());
    assert_eq!(rec_fail.dropped_events(), 1);
    rec_fail.finalize("completed", None);

    // Verify compiler tokenizer identity matches actual `analyzer::estimate_tokens` (`chars_div_ceil_4`).
    let tok_check = rusqlite::Connection::open(insights_db_path(repo.path())).unwrap();
    let tok_id: String = tok_check
        .query_row(
            "SELECT tokenizer_id FROM insights_token_measurements LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tok_id, "chars_div_ceil_4");
    drop(tok_check);

    // Verify incremental metadata allowlist accepts `tier2_relinked_files` and integer counts.
    let inc_meta = sanitize_span_metadata(&json!({
        "reparsed_files_count": 2,
        "deleted_files_count": 1,
        "renamed_files_count": 0,
        "tier2_relinked_files": 3,
    }))
    .unwrap();
    assert!(inc_meta.contains("\"tier2_relinked_files\":3"));
    assert!(inc_meta.contains("\"reparsed_files_count\":2"));

    let write_start = Instant::now();
    for i in 0..50u32 {
        store
            .record_span(&SpanRecord {
                span_id: format!("spn_perf_{i}"),
                session_id: "ses_perf".to_string(),
                parent_span_id: None,
                span_kind: "context_build".to_string(),
                logical_request_id: None,
                attempt_number: None,
                tool_name: Some("context_scoped".to_string()),
                origin: "engram_compiler".to_string(),
                status: "ok".to_string(),
                error_code: None,
                started_at: fixed_time(),
                ended_at: Some(fixed_time()),
                duration_ms: Some(1.0),
                is_engram_overhead: true,
                payload_bytes: Some(512),
                evidence_level: EvidenceLevel::RuntimeMeasured,
                source_kind: "engram_runtime".to_string(),
                idempotency_key: None,
                metadata: None,
            })
            .unwrap();
    }
    let write_ms = write_start.elapsed().as_secs_f64() * 1000.0 / 50.0;
    println!(
        "PHASE2_PERF disabled_open_check_mean_us={disabled_us:.2} enabled_span_write_mean_ms={write_ms:.3}"
    );
}
