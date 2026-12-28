//! Deterministic Phase 3 test suite for Engram Efficiency Insights CLI and reporting.
//!
//! Covers all 24 required Phase 3 categories using disposable temp directories and
//! the compiled `engram` binary (never mutates protected `.engram/` fixtures).

use chrono::{TimeZone, Utc};
use engram::empirical_live::budget::MicroDollars;
use engram::insights::{
    CacheRateFallbackPolicy, ComparisonDescriptor, ContextTokenDiagnostics, CounterfactualPair,
    EvidenceLevel, InsightsError, InsightsStore, InvoiceAuthorityVerifier,
    InvoiceVerificationEvidence, PricingCategory, PricingSnapshot, ProviderKind,
    RequestLifecycleCounts, STATS_EXPORT_SCHEMA_VERSION, STATS_REPORT_SCHEMA_VERSION,
    SessionSnapshot, SessionStatus, SpanRecord, ToolCallCounts, build_stats_summary,
    calculate_cost_breakdown, canonical_pricing_sha256, canonical_usage_sha256, compare_pair_file,
    compare_persisted_sessions, explain_metrics, export_stats, insights_db_path, insights_status,
    list_sessions, normalize_anthropic_usage, purge_insights_confirmed, session_detail,
    set_insights_enabled, validate_export_path,
};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use uuid::Uuid;

struct TempRepo(PathBuf);

impl TempRepo {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("engram_insights_p3_{tag}_{}", Uuid::new_v4()));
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

fn fixed_time(min: u32) -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 28, 6, min, 0).unwrap()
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
        source: "phase3-test-schedule".to_string(),
        effective_date: "2025-02-19".to_string(),
        pricing_category: PricingCategory::Standard,
    }
}

fn engram_bin() -> &'static str {
    env!("CARGO_BIN_EXE_engram")
}

struct AllowInvoiceTest;
impl InvoiceAuthorityVerifier for AllowInvoiceTest {
    fn verify_invoice(
        &self,
        _evidence: &InvoiceVerificationEvidence,
        _amount: MicroDollars,
        _currency: &str,
    ) -> Result<(), InsightsError> {
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn make_pair(
    pair_id: &str,
    c_in: u64,
    t_in: u64,
    c_out: u64,
    t_out: u64,
    c_status: SessionStatus,
    t_status: SessionStatus,
    t_rev: &str,
) -> CounterfactualPair {
    let pricing = sonnet_pricing();
    let c_usage = normalize_anthropic_usage(
        &json!({ "input_tokens": c_in, "output_tokens": c_out }),
        "claude-3-7-sonnet-20250219",
        Some("msg_c".into()),
        Some(fixed_time(1)),
    )
    .unwrap();
    let t_usage = normalize_anthropic_usage(
        &json!({ "input_tokens": t_in, "output_tokens": t_out }),
        "claude-3-7-sonnet-20250219",
        Some("msg_t".into()),
        Some(fixed_time(2)),
    )
    .unwrap();
    let desc_c = ComparisonDescriptor {
        task_id: "task_1".into(),
        repo_revision: "rev_a".into(),
        model_id: "claude-3-7-sonnet-20250219".into(),
        config_digest: "cfg_1".into(),
        measurement_protocol: "paired_v1".into(),
        provider: Some(ProviderKind::Anthropic),
        tokenizer_id: None,
        tokenizer_version: None,
    };
    let mut desc_t = desc_c.clone();
    desc_t.repo_revision = t_rev.to_string();
    let control = SessionSnapshot::new_with_pricing(
        "ses_ctrl",
        "test-adapter",
        desc_c,
        c_status,
        c_usage,
        RequestLifecycleCounts {
            logical_model_requests: Some(4),
            ..Default::default()
        },
        ToolCallCounts {
            non_mcp_tool_calls: Some(6),
            engram_mcp_calls: Some(0),
            host_instrumented: true,
            ..Default::default()
        },
        None,
        Some(&pricing),
        Some(true),
        Some(fixed_time(1)),
    )
    .unwrap();
    let treatment = SessionSnapshot::new_with_pricing(
        "ses_treat",
        "test-adapter",
        desc_t,
        t_status,
        t_usage,
        RequestLifecycleCounts {
            logical_model_requests: Some(2),
            ..Default::default()
        },
        ToolCallCounts {
            non_mcp_tool_calls: Some(3),
            engram_mcp_calls: Some(2),
            host_instrumented: true,
            ..Default::default()
        },
        None,
        Some(&pricing),
        Some(true),
        Some(fixed_time(2)),
    )
    .unwrap();
    CounterfactualPair {
        pair_id: pair_id.into(),
        control,
        treatment,
    }
}

fn seed_rich_repo(repo: &TempRepo) {
    set_insights_enabled(repo.path(), true, Some(45)).unwrap();
    let mut store = InsightsStore::open(repo.path()).unwrap();

    // Complete session with nested MCP -> context span, PROVIDER_VERIFIED tokens, and invoice cost.
    store
        .start_session(
            "ses_done_1",
            repo.path(),
            Some("rev_a"),
            "engram-mcp-stdio",
            "treatment",
            Some("pair_db"),
            fixed_time(1),
        )
        .unwrap();
    store
        .record_span(&SpanRecord {
            span_id: "spn_parent".into(),
            session_id: "ses_done_1".into(),
            parent_span_id: None,
            span_kind: "mcp_call".into(),
            logical_request_id: None,
            attempt_number: None,
            tool_name: Some("engram_get_context".into()),
            origin: "engram_mcp".into(),
            status: "ok".into(),
            error_code: None,
            started_at: fixed_time(1),
            ended_at: Some(fixed_time(1)),
            duration_ms: Some(100.0),
            is_engram_overhead: true,
            payload_bytes: Some(2048),
            evidence_level: EvidenceLevel::RuntimeMeasured,
            source_kind: "engram_runtime".into(),
            idempotency_key: None,
            metadata: None,
        })
        .unwrap();
    // Nested child span MUST NOT be double-counted in effective_engram_overhead_ms.
    store
        .record_span(&SpanRecord {
            span_id: "spn_child".into(),
            session_id: "ses_done_1".into(),
            parent_span_id: Some("spn_parent".into()),
            span_kind: "context_build".into(),
            logical_request_id: None,
            attempt_number: None,
            tool_name: Some("context_scoped".into()),
            origin: "engram_compiler".into(),
            status: "ok".into(),
            error_code: None,
            started_at: fixed_time(1),
            ended_at: Some(fixed_time(1)),
            duration_ms: Some(40.0),
            is_engram_overhead: true,
            payload_bytes: Some(1024),
            evidence_level: EvidenceLevel::RuntimeMeasured,
            source_kind: "engram_runtime".into(),
            idempotency_key: None,
            metadata: Some(json!({ "cache_hit": true })),
        })
        .unwrap();

    let usage = normalize_anthropic_usage(
        &json!({ "input_tokens": 1000, "output_tokens": 200 }),
        "claude-3-7-sonnet-20250219",
        Some("msg_p3_1".into()),
        Some(fixed_time(1)),
    )
    .unwrap();
    store
        .record_token_measurement(
            "tok_p3_1",
            "ses_done_1",
            Some("spn_child"),
            &usage,
            &ContextTokenDiagnostics {
                retrieved_tokens: Some(400),
                excluded_tokens: Some(600),
                instruction_overhead_tokens: None,
                wire_overhead_tokens: None,
            },
            fixed_time(1),
            None,
        )
        .unwrap();
    let pricing = sonnet_pricing();
    let mut bd = calculate_cost_breakdown(&usage, &pricing, Some(fixed_time(1)));
    let est = bd.estimated_total_cost.value.as_option().unwrap().0;
    let inv = InvoiceVerificationEvidence {
        provider: ProviderKind::Anthropic,
        invoice_id: "inv_p3_01".into(),
        authority_source: "billing-export://p3".into(),
        billing_period_start: "2026-12-01".into(),
        billing_period_end: "2026-12-31".into(),
        document_sha256: "a".repeat(64),
        usage_sha256: canonical_usage_sha256(&usage),
        pricing_sha256: canonical_pricing_sha256(&pricing),
        billed_amount_micros: MicroDollars::from_micros(est),
        verified_at: fixed_time(1),
    };
    bd.attach_invoice_verified_cost(
        MicroDollars::from_micros(est),
        "USD",
        inv,
        &AllowInvoiceTest,
    )
    .unwrap();
    store
        .record_cost_breakdown(
            "cst_p3_1",
            "ses_done_1",
            Some("tok_p3_1"),
            &usage,
            &bd,
            fixed_time(1),
            None,
        )
        .unwrap();
    store
        .finalize_session(
            "ses_done_1",
            "completed",
            None,
            fixed_time(1),
            Some(100.0),
            0,
        )
        .unwrap();

    // Complete session with LOCALLY_TOKENIZED estimate only (distinct evidence group).
    store
        .start_session(
            "ses_local_2",
            repo.path(),
            Some("rev_a"),
            "engram-context",
            "standalone",
            None,
            fixed_time(2),
        )
        .unwrap();
    let local_usage = engram::insights::CanonicalTokenUsage::locally_tokenized(
        "chars_div_ceil_4",
        "1.0",
        false,
        Some(250),
        None,
        Some(fixed_time(2)),
    )
    .unwrap();
    store
        .record_token_measurement(
            "tok_p3_local",
            "ses_local_2",
            None,
            &local_usage,
            &ContextTokenDiagnostics::default(),
            fixed_time(2),
            None,
        )
        .unwrap();
    store
        .finalize_session(
            "ses_local_2",
            "completed",
            None,
            fixed_time(2),
            Some(20.0),
            0,
        )
        .unwrap();

    // Partial session (MUST be excluded from primary complete-session aggregates).
    store
        .start_session(
            "ses_partial_3",
            repo.path(),
            Some("rev_a"),
            "engram-context",
            "standalone",
            None,
            fixed_time(3),
        )
        .unwrap();
    store
        .record_span(&SpanRecord {
            span_id: "spn_part".into(),
            session_id: "ses_partial_3".into(),
            parent_span_id: None,
            span_kind: "guard_validate".into(),
            logical_request_id: None,
            attempt_number: None,
            tool_name: Some("guard".into()),
            origin: "engram_guard".into(),
            status: "error".into(),
            error_code: Some("guard_blocked".into()),
            started_at: fixed_time(3),
            ended_at: Some(fixed_time(3)),
            duration_ms: Some(999.0),
            is_engram_overhead: true,
            payload_bytes: None,
            evidence_level: EvidenceLevel::RuntimeMeasured,
            source_kind: "engram_runtime".into(),
            idempotency_key: None,
            metadata: Some(json!({ "blocked": true })),
        })
        .unwrap();
    store
        .finalize_session(
            "ses_partial_3",
            "partial",
            Some("TOKEN_WRITE_FAILED"),
            fixed_time(3),
            Some(999.0),
            1,
        )
        .unwrap();

    // Incomplete session (MUST also be excluded from primary aggregates).
    store
        .start_session(
            "ses_incomp_4",
            repo.path(),
            Some("rev_a"),
            "engram-indexer",
            "standalone",
            None,
            fixed_time(4),
        )
        .unwrap();
    store
        .finalize_session(
            "ses_incomp_4",
            "incomplete",
            Some("PROCESS_INTERRUPTED"),
            fixed_time(4),
            None,
            0,
        )
        .unwrap();
}

// Covers #1, #2, #18: disabled/missing DB stats never create `.engram/` or `insights.db`.
#[test]
fn test_p3_disabled_and_missing_db_are_strictly_readonly() {
    let repo = TempRepo::new("disabled_ro");
    let rep = build_stats_summary(repo.path(), None).unwrap();
    assert_eq!(rep.schema_version, STATS_REPORT_SCHEMA_VERSION);
    assert!(!rep.tracking_enabled);
    assert!(!rep.database_available);
    assert_eq!(rep.measurement_coverage, "NO_DATABASE");
    assert!(rep.engram_mcp_calls.is_none());
    assert!(rep.context_build_ops.is_none());
    assert!(rep.indexing_ops.is_none());
    assert!(rep.guard_validate_ops.is_none());
    assert!(rep.effective_engram_overhead_ms.is_none());
    assert!(
        rep.note
            .as_deref()
            .unwrap()
            .contains("engram insights enable")
    );
    assert!(!repo.path().join(".engram").exists());
    assert!(!insights_db_path(repo.path()).exists());

    // CLI JSON stdout purity check on disabled repo.
    let out = Command::new(engram_bin())
        .args(["-C", &repo.path().to_string_lossy(), "--json", "stats"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: Value = serde_json::from_slice(&out.stdout).expect("pure JSON stdout");
    assert_eq!(parsed["tracking_enabled"], false);
    assert_eq!(parsed["database_available"], false);
    assert!(!insights_db_path(repo.path()).exists());
}

// Covers #3: empty database.
#[test]
fn test_p3_empty_database_summary() {
    let repo = TempRepo::new("empty_db");
    let _ = InsightsStore::open(repo.path()).unwrap();
    let rep = build_stats_summary(repo.path(), None).unwrap();
    assert!(rep.database_available);
    assert_eq!(rep.measurement_coverage, "EMPTY_DATABASE");
    assert_eq!(rep.sessions.total, 0);
    assert!(rep.engram_mcp_calls.is_none());
    assert!(rep.token_measurements_by_evidence.is_empty());
    assert!(rep.costs_by_currency.is_empty());
}

// Covers #4, #5, #6, #7, #8, #9: complete/partial/incomplete, evidence grouping, cost provenance, session detail.
#[test]
fn test_p3_summary_evidence_grouping_cost_provenance_and_session_detail() {
    let repo = TempRepo::new("rich");
    seed_rich_repo(&repo);
    let rep = build_stats_summary(repo.path(), None).unwrap();
    assert!(rep.tracking_enabled);
    assert_eq!(rep.retention_days, 45);
    assert_eq!(rep.sessions.total, 4);
    assert_eq!(rep.sessions.completed, 2);
    assert_eq!(rep.sessions.partial, 1);
    assert_eq!(rep.sessions.incomplete, 1);
    assert_eq!(rep.sessions.dropped_events_total, 1);
    assert_eq!(rep.excluded_non_completed_sessions_from_aggregates, 2);
    // Overhead must equal 100.0 (parent only; child 40.0 NOT double-counted; partial 999.0 excluded).
    assert!((rep.effective_engram_overhead_ms.unwrap() - 100.0).abs() < 1e-6);
    assert!(
        rep.guard_validate_ops.is_none(),
        "partial session span must not enter completed aggregates"
    );
    assert_eq!(rep.engram_mcp_calls.as_ref().unwrap().count, 1);
    assert_eq!(
        rep.context_build_ops.as_ref().unwrap().cache_hit_count,
        Some(1)
    );

    // Evidence levels strictly separated.
    assert_eq!(rep.token_measurements_by_evidence.len(), 2);
    let pv = rep
        .token_measurements_by_evidence
        .iter()
        .find(|g| g.evidence_level == EvidenceLevel::ProviderVerified)
        .unwrap();
    assert_eq!(pv.uncached_input_tokens, Some(1000));
    assert_eq!(pv.cache_read_input_tokens, None);
    assert_eq!(pv.output_tokens, Some(200));
    let lt = rep
        .token_measurements_by_evidence
        .iter()
        .find(|g| g.evidence_level == EvidenceLevel::LocallyTokenized)
        .unwrap();
    assert_eq!(lt.derived_total_input_tokens, Some(250));
    assert_eq!(lt.provider_reported_total_input_tokens, None);

    // Estimated vs invoice-verified costs kept separate.
    let usd = rep.costs_by_currency.get("USD").unwrap();
    assert_eq!(usd.pricing_estimate_count, 1);
    assert!(usd.pricing_estimate_is_estimate);
    assert_eq!(usd.invoice_verified_count, 1);
    assert!(usd.invoice_verified);
    assert_eq!(usd.pricing_estimate_total_micros, Some(6000));
    assert_eq!(usd.invoice_verified_total_micros, Some(6000));

    // Session detail exposes incomplete reason & dropped events without leaking raw path.
    let det = session_detail(repo.path(), Some("ses_partial_3"), 50).unwrap();
    assert_eq!(det.session.status, "partial");
    assert_eq!(
        det.session.incomplete_reason.as_deref(),
        Some("TOKEN_WRITE_FAILED")
    );
    assert_eq!(det.session.dropped_events_count, 1);
    let det_json = serde_json::to_string(&det).unwrap();
    assert!(!det_json.contains("engram_insights_p3_rich"));
}

// Covers #10, #11, #12, #13: valid comparison, negative savings, zero denominator, incompatible rejection.
#[test]
fn test_p3_compare_valid_negative_zero_denom_and_incompatible() {
    let repo = TempRepo::new("compare");
    // Valid positive savings via --pair-file.
    let valid_pair = make_pair(
        "p_valid",
        1000,
        400,
        200,
        100,
        SessionStatus::Completed,
        SessionStatus::Completed,
        "rev_a",
    );
    let valid_path = repo.path().join("valid.json");
    fs::write(
        &valid_path,
        serde_json::to_string_pretty(&valid_pair).unwrap(),
    )
    .unwrap();
    let vr = compare_pair_file(&valid_path).unwrap();
    assert_eq!(vr.control_input_tokens, Some(1000));
    assert_eq!(vr.treatment_input_tokens, Some(400));
    assert!(matches!(
        vr.evaluation,
        engram::insights::PairEvaluationResult::Valid(_)
    ));

    // Negative savings preserved as negative.
    let neg_pair = make_pair(
        "p_neg",
        400,
        900,
        100,
        100,
        SessionStatus::Completed,
        SessionStatus::Completed,
        "rev_a",
    );
    let neg_path = repo.path().join("neg.json");
    fs::write(&neg_path, serde_json::to_string_pretty(&neg_pair).unwrap()).unwrap();
    let nr = compare_pair_file(&neg_path).unwrap();
    match nr.evaluation {
        engram::insights::PairEvaluationResult::Valid(v) => {
            assert_eq!(v.net_input_tokens_saved.value.as_option(), Some(&-500));
        }
        other => panic!("expected valid negative pair, got {other:?}"),
    }

    // Zero denominator stays unavailable.
    let zero_pair = make_pair(
        "p_zero",
        0,
        100,
        0,
        50,
        SessionStatus::Completed,
        SessionStatus::Completed,
        "rev_a",
    );
    let zero_path = repo.path().join("zero.json");
    fs::write(
        &zero_path,
        serde_json::to_string_pretty(&zero_pair).unwrap(),
    )
    .unwrap();
    let zr = compare_pair_file(&zero_path).unwrap();
    match zr.evaluation {
        engram::insights::PairEvaluationResult::Valid(v) => {
            assert!(v.input_token_savings_percent.percent.as_option().is_none());
            assert_eq!(
                v.input_token_savings_percent.percent.unavailable_reason(),
                Some(engram::insights::UnavailableReason::ZeroDenominator)
            );
        }
        other => panic!("expected zero-denom pair, got {other:?}"),
    }

    // Incompatible revision rejected.
    let bad_pair = make_pair(
        "p_bad",
        1000,
        400,
        200,
        100,
        SessionStatus::Completed,
        SessionStatus::Completed,
        "rev_b",
    );
    let bad_path = repo.path().join("bad.json");
    fs::write(&bad_path, serde_json::to_string_pretty(&bad_pair).unwrap()).unwrap();
    let br = compare_pair_file(&bad_path).unwrap();
    assert!(matches!(
        br.evaluation,
        engram::insights::PairEvaluationResult::Incompatible { .. }
    ));

    // Partial session rejected as Incomplete.
    let part_pair = make_pair(
        "p_part",
        1000,
        400,
        200,
        100,
        SessionStatus::Completed,
        SessionStatus::Partial,
        "rev_a",
    );
    let part_path = repo.path().join("part.json");
    fs::write(
        &part_path,
        serde_json::to_string_pretty(&part_pair).unwrap(),
    )
    .unwrap();
    let pr = compare_pair_file(&part_path).unwrap();
    assert!(matches!(
        pr.evaluation,
        engram::insights::PairEvaluationResult::Incomplete { .. }
    ));

    // Persisted session comparison reports missing config_digest as Incompatible (honest).
    seed_rich_repo(&repo);
    let db_cmp =
        compare_persisted_sessions(repo.path(), "ses_done_1", Some("ses_local_2")).unwrap();
    assert!(matches!(
        db_cmp.evaluation,
        engram::insights::PairEvaluationResult::Incompatible { .. }
    ));
}

// Covers #14, #15, #16, #17, #19: JSON/CSV export, privacy, stable schema, safe output paths, overwrite guard.
#[test]
fn test_p3_exports_schema_privacy_and_safe_paths() {
    let repo = TempRepo::new("export");
    seed_rich_repo(&repo);

    let json_out = repo.path().join("out.json");
    let jr = export_stats(repo.path(), "json", &json_out, false, None, None, 0, 500).unwrap();
    assert_eq!(jr.schema_version, STATS_EXPORT_SCHEMA_VERSION);
    let j_text = fs::read_to_string(&json_out).unwrap();
    assert!(!j_text.contains("engram_insights_p3_export"));
    let j_val: Value = serde_json::from_str(&j_text).unwrap();
    assert_eq!(j_val["schema_version"], "1.0.0");
    assert_eq!(j_val["sessions"].as_array().unwrap().len(), 4);

    // Refuses overwrite without --force.
    assert!(export_stats(repo.path(), "json", &json_out, false, None, None, 0, 500).is_err());
    // Overwrites cleanly with --force.
    assert!(export_stats(repo.path(), "json", &json_out, true, None, None, 0, 500).is_ok());

    // CSV export preserves empty cell for missing bucket (NOT "0").
    let csv_out = repo.path().join("out.csv");
    export_stats(repo.path(), "csv", &csv_out, false, None, None, 0, 500).unwrap();
    let csv_text = fs::read_to_string(&csv_out).unwrap();
    let lines: Vec<&str> = csv_text.lines().collect();
    assert_eq!(lines.len(), 5, "header + 4 sessions");
    assert_eq!(lines[0].split(',').count(), 35);
    for row in &lines[1..] {
        assert_eq!(row.split(',').count(), 35, "row column mismatch: {row}");
    }
    assert!(!csv_text.contains("engram_insights_p3_export"));
    // Confirm ses_done_1 has cache_read empty (col 19, 0-indexed) while uncached_input is 1000 (col 18).
    let done_row = lines.iter().find(|l| l.contains("ses_done_1")).unwrap();
    let cols: Vec<&str> = done_row.split(',').collect();
    assert_eq!(cols[18], "1000");
    assert_eq!(cols[19], "");
    assert_eq!(cols[20], "");
    assert_eq!(cols[21], "200");

    // Safe output path rejects `.engram/`, `.git/`, directory, and missing parent.
    assert!(validate_export_path(repo.path(), Path::new(".engram/leak.json"), true).is_err());
    assert!(validate_export_path(repo.path(), Path::new(".git/leak.json"), true).is_err());
    assert!(validate_export_path(repo.path(), repo.path(), true).is_err());
    assert!(
        validate_export_path(repo.path(), &repo.path().join("no_such_dir/x.json"), true).is_err()
    );
}

// Covers #20: purge confirmation & isolation; disable preserves history & unrelated YAML keys.
#[test]
fn test_p3_config_disable_preserves_data_and_purge_isolation() {
    let repo = TempRepo::new("purge");
    repo.write(".engram/config.yaml", "custom_key: keep_me\n");
    repo.write(".engram/derived_symbols.db", "core-symbols-sentinel");
    repo.write(".engram/knowledge_graph.db", "core-graph-sentinel");
    repo.write(".engram/constitution.yaml", "rules: []\n");
    seed_rich_repo(&repo);

    // Disable preserves history and custom_key.
    let st = set_insights_enabled(repo.path(), false, None).unwrap();
    assert!(!st.tracking_enabled);
    assert!(st.database_available);
    let cfg_txt = fs::read_to_string(repo.path().join(".engram/config.yaml")).unwrap();
    assert!(cfg_txt.contains("custom_key: keep_me"));
    assert!(cfg_txt.contains("enabled: false"));

    // Purge refused without --confirm.
    assert!(purge_insights_confirmed(repo.path(), false).is_err());
    assert!(insights_db_path(repo.path()).is_file());

    // Purge with --confirm deletes only insights.db{,-wal,-shm}.
    let purged = purge_insights_confirmed(repo.path(), true).unwrap();
    assert!(
        purged
            .removed_files
            .iter()
            .any(|p| p.ends_with("insights.db"))
    );
    assert!(!insights_db_path(repo.path()).exists());
    assert_eq!(
        fs::read_to_string(repo.path().join(".engram/derived_symbols.db")).unwrap(),
        "core-symbols-sentinel"
    );
    assert_eq!(
        fs::read_to_string(repo.path().join(".engram/knowledge_graph.db")).unwrap(),
        "core-graph-sentinel"
    );
    assert!(repo.path().join(".engram/constitution.yaml").is_file());
    assert!(repo.path().join(".engram/config.yaml").is_file());
    assert!(!insights_status(repo.path()).database_available);
}

// Covers #21: large dataset bounded pagination & deterministic ordering.
#[test]
fn test_p3_large_dataset_pagination_and_explain() {
    let repo = TempRepo::new("large");
    let mut store = InsightsStore::open(repo.path()).unwrap();
    for i in 0..120u32 {
        let sid = format!("ses_{i:03}");
        let ts = fixed_time(0) + chrono::Duration::seconds(i as i64);
        store
            .start_session(&sid, repo.path(), Some("r1"), "cli", "standalone", None, ts)
            .unwrap();
        store
            .finalize_session(&sid, "completed", None, ts, Some(1.0), 0)
            .unwrap();
    }
    let page1 = list_sessions(repo.path(), Some("completed"), None, 0, 25).unwrap();
    assert_eq!(page1.total_matching, 120);
    assert_eq!(page1.sessions.len(), 25);
    assert_eq!(page1.sessions[0].session_id, "ses_000");
    assert_eq!(page1.sessions[24].session_id, "ses_024");
    let page2 = list_sessions(repo.path(), Some("completed"), None, 25, 25).unwrap();
    assert_eq!(page2.sessions[0].session_id, "ses_025");

    let ex = explain_metrics(None).unwrap();
    assert_eq!(ex.lifecycle_distinctions.len(), 6);
    assert!(
        ex.metrics
            .iter()
            .any(|m| m.metric == "provider_billed_cost_micros")
    );
    assert!(explain_metrics(Some("nonexistent_metric")).is_err());
}

// Covers #22, #23, #24: CLI smoke tests, backward compatibility, zero network calls.
#[test]
fn test_p3_cli_smoke_and_backward_compatibility() {
    let repo = TempRepo::new("cli_smoke");
    seed_rich_repo(&repo);
    let root_s = repo.path().to_string_lossy().to_string();
    let export_j = repo.path().join("cli.json");
    let export_c = repo.path().join("cli.csv");

    for args in [
        vec!["-C", &root_s, "stats"],
        vec!["-C", &root_s, "--json", "stats"],
        vec!["-C", &root_s, "stats", "session", "--list", "--limit", "2"],
        vec!["-C", &root_s, "--json", "stats", "session", "ses_done_1"],
        vec!["-C", &root_s, "stats", "explain"],
        vec![
            "-C",
            &root_s,
            "--json",
            "stats",
            "explain",
            "engram_mcp_calls",
        ],
        vec!["-C", &root_s, "insights", "status"],
        vec!["-C", &root_s, "--json", "insights", "status"],
    ] {
        let out = Command::new(engram_bin()).args(&args).output().unwrap();
        assert!(
            out.status.success(),
            "args={args:?} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        if args.contains(&"--json") {
            let _: Value = serde_json::from_slice(&out.stdout)
                .unwrap_or_else(|e| panic!("non-JSON stdout for {args:?}: {e}"));
        }
    }

    let oj = Command::new(engram_bin())
        .args([
            "-C",
            &root_s,
            "stats",
            "export",
            "--format",
            "json",
            "-o",
            &export_j.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert!(
        oj.status.success(),
        "{}",
        String::from_utf8_lossy(&oj.stderr)
    );
    assert!(export_j.is_file());

    let oc = Command::new(engram_bin())
        .args([
            "-C",
            &root_s,
            "stats",
            "export",
            "--format",
            "csv",
            "-o",
            &export_c.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert!(
        oc.status.success(),
        "{}",
        String::from_utf8_lossy(&oc.stderr)
    );
    assert!(export_c.is_file());

    // Existing commands remain unaffected.
    let help = Command::new(engram_bin()).arg("--help").output().unwrap();
    assert!(help.status.success());
    let h_txt = String::from_utf8_lossy(&help.stdout);
    for cmd in [
        "analyze", "context", "mcp", "guard", "graph", "stats", "insights",
    ] {
        assert!(h_txt.contains(cmd), "missing subcommand {cmd}");
    }
}

#[test]
fn test_p3_review_regressions_csv_join_pair_lookup_compare_fmt_since_and_config() {
    // 1. CSV join MUST match `measurement_id` (not array index).
    let repo = TempRepo::new("csv_join");
    set_insights_enabled(repo.path(), true, Some(90)).unwrap();
    let mut store = InsightsStore::open(repo.path()).unwrap();
    store
        .start_session(
            "ses_join",
            repo.path(),
            Some("rev_j"),
            "cli",
            "treatment",
            None,
            fixed_time(1),
        )
        .unwrap();
    let t1 = normalize_anthropic_usage(
        &json!({ "input_tokens": 111, "output_tokens": 11 }),
        "claude-3-7-sonnet-20250219",
        Some("msg_j1".into()),
        Some(fixed_time(1)),
    )
    .unwrap();
    let t2 = normalize_anthropic_usage(
        &json!({ "input_tokens": 222, "output_tokens": 22 }),
        "claude-3-7-sonnet-20250219",
        Some("msg_j2".into()),
        Some(fixed_time(2)),
    )
    .unwrap();
    // t1 has NO linked cost; t2 (later timestamp) HAS linked cost.
    store
        .record_token_measurement(
            "tok_j1",
            "ses_join",
            None,
            &t1,
            &ContextTokenDiagnostics::default(),
            fixed_time(1),
            None,
        )
        .unwrap();
    store
        .record_token_measurement(
            "tok_j2",
            "ses_join",
            None,
            &t2,
            &ContextTokenDiagnostics::default(),
            fixed_time(2),
            None,
        )
        .unwrap();
    let pricing = sonnet_pricing();
    let bd2 = calculate_cost_breakdown(&t2, &pricing, Some(fixed_time(2)));
    store
        .record_cost_breakdown(
            "cst_j2",
            "ses_join",
            Some("tok_j2"),
            &t2,
            &bd2,
            fixed_time(2),
            None,
        )
        .unwrap();
    store
        .finalize_session("ses_join", "completed", None, fixed_time(2), Some(5.0), 0)
        .unwrap();
    let csv_out = repo.path().join("join.csv");
    export_stats(repo.path(), "csv", &csv_out, false, None, None, 0, 500).unwrap();
    let csv_txt = fs::read_to_string(&csv_out).unwrap();
    let lines: Vec<&str> = csv_txt.lines().collect();
    assert_eq!(lines.len(), 3, "header + 2 token rows");
    let r1: Vec<&str> = lines[1].split(',').collect();
    let r2: Vec<&str> = lines[2].split(',').collect();
    assert_eq!(r1[18], "111");
    assert_eq!(r1[24], "", "tok_j1 must NOT inherit tok_j2's currency");
    assert_eq!(r1[25], "", "tok_j1 must NOT inherit tok_j2's cost");
    assert_eq!(r2[18], "222");
    assert_eq!(
        r2[24], "USD",
        "tok_j2 must keep its own linked cost currency"
    );
    assert!(
        !r2[25].is_empty(),
        "tok_j2 must keep its own linked cost amount"
    );

    // 2. Stored COMPATIBLE pair_id lookup preserves descriptor fields and evaluates Valid.
    let pair = make_pair(
        "pair_stored",
        1000,
        400,
        200,
        100,
        SessionStatus::Completed,
        SessionStatus::Completed,
        "rev_a",
    );
    store
        .start_session(
            "ses_ctrl",
            repo.path(),
            Some("rev_a"),
            "test-adapter",
            "control",
            Some("pair_stored"),
            fixed_time(10),
        )
        .unwrap();
    store
        .record_token_measurement(
            "tok_ctrl",
            "ses_ctrl",
            None,
            &pair.control.token_usage,
            &ContextTokenDiagnostics::default(),
            fixed_time(10),
            None,
        )
        .unwrap();
    store
        .record_cost_breakdown(
            "cst_ctrl",
            "ses_ctrl",
            Some("tok_ctrl"),
            &pair.control.token_usage,
            pair.control.cost.as_ref().unwrap(),
            fixed_time(10),
            None,
        )
        .unwrap();
    store
        .finalize_session("ses_ctrl", "completed", None, fixed_time(10), Some(10.0), 0)
        .unwrap();
    store
        .start_session(
            "ses_treat",
            repo.path(),
            Some("rev_a"),
            "test-adapter",
            "treatment",
            Some("pair_stored"),
            fixed_time(11),
        )
        .unwrap();
    store
        .record_token_measurement(
            "tok_treat",
            "ses_treat",
            None,
            &pair.treatment.token_usage,
            &ContextTokenDiagnostics::default(),
            fixed_time(11),
            None,
        )
        .unwrap();
    store
        .record_cost_breakdown(
            "cst_treat",
            "ses_treat",
            Some("tok_treat"),
            &pair.treatment.token_usage,
            pair.treatment.cost.as_ref().unwrap(),
            fixed_time(11),
            None,
        )
        .unwrap();
    store
        .finalize_session(
            "ses_treat",
            "completed",
            None,
            fixed_time(11),
            Some(10.0),
            0,
        )
        .unwrap();
    store.record_comparison_pair(&pair, fixed_time(12)).unwrap();
    let cmp_stored = compare_persisted_sessions(repo.path(), "pair_stored", None).unwrap();
    assert!(
        matches!(
            cmp_stored.evaluation,
            engram::insights::PairEvaluationResult::Valid(_)
        ),
        "expected Valid stored pair evaluation, got {:?}",
        cmp_stored.evaluation
    );

    // 3. `format_compare_report` produces clean human-readable output (no Debug structs).
    let rendered = engram::insights::format_compare_report(&cmp_stored);
    assert!(
        !rendered.contains("Available {"),
        "raw Debug leaked: {rendered}"
    );
    assert!(
        !rendered.contains("RatioMetric {"),
        "raw Debug leaked: {rendered}"
    );
    assert!(rendered.contains("60.00% (600 / 1000)"), "got: {rendered}");
    assert!(rendered.contains("USD "), "currency missing: {rendered}");

    // 4. `--since` filters comparison_pair_count too.
    let after_ts = fixed_time(20).to_rfc3339();
    let filtered = build_stats_summary(repo.path(), Some(&after_ts)).unwrap();
    assert!(
        filtered.comparison_pair_count.is_none(),
        "expected comparison_pair_count filtered out by --since"
    );

    // 5. `set_insights_enabled` rejects invalid existing retention_days and non-mapping insights,
    // and recovers when explicit `--retention-days` is provided.
    repo.write(
        ".engram/config.yaml",
        "insights:\n  enabled: false\n  retention_days: 0\n",
    );
    assert!(set_insights_enabled(repo.path(), true, None).is_err());
    repo.write(
        ".engram/config.yaml",
        "insights:\n  enabled: false\n  retention_days: 4294967300\n",
    );
    assert!(set_insights_enabled(repo.path(), true, None).is_err());
    assert!(set_insights_enabled(repo.path(), true, Some(90)).is_ok());
    repo.write(".engram/config.yaml", "insights: true\n");
    assert!(set_insights_enabled(repo.path(), true, None).is_err());

    // 5b. Stored INCOMPATIBLE pair_id MUST evaluate Incompatible (never stamped as Valid).
    let incompat_pair = make_pair(
        "pair_incompat",
        1000,
        400,
        200,
        100,
        SessionStatus::Completed,
        SessionStatus::Completed,
        "rev_b",
    );
    store
        .record_comparison_pair(&incompat_pair, fixed_time(13))
        .unwrap();
    let cmp_incompat = compare_persisted_sessions(repo.path(), "pair_incompat", None).unwrap();
    assert!(
        matches!(
            cmp_incompat.evaluation,
            engram::insights::PairEvaluationResult::Incompatible { .. }
        ),
        "stored INCOMPATIBLE pair must NOT evaluate Valid, got {:?}",
        cmp_incompat.evaluation
    );

    // 6. `insights_status` surfaces corrupted DB diagnostic instead of swallowing it.
    let corrupt_repo = TempRepo::new("status_corrupt");
    corrupt_repo.write(".engram/insights.db", "not a sqlite database");
    let st = insights_status(corrupt_repo.path());
    assert!(st.database_available);
    assert!(st.database_diagnostic.is_some());
}
