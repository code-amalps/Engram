//! Independent Phase 3.1 Accounting & CLI Acceptance Audit suite.
//!
//! # Oracle Independence Guarantee
//! Expected counts, durations, token sums, costs, and CSV/JSON reconciliation values in
//! this file are computed strictly from raw fixture specifications and independent
//! test-only arithmetic / RFC-4180 CSV parsing — NEVER by calling Engram's reporting or
//! aggregation functions (`build_stats_summary`, `session_detail`, `export_stats`, etc.)
//! to derive expected results.

use chrono::{TimeZone, Utc};
use engram::empirical_live::budget::MicroDollars;
use engram::insights::{
    CacheRateFallbackPolicy, ComparisonDescriptor, ContextTokenDiagnostics, CounterfactualPair,
    EvidenceLevel, InsightsError, InsightsStore, InvoiceAuthorityVerifier,
    InvoiceVerificationEvidence, PricingCategory, PricingSnapshot, ProviderKind,
    RequestLifecycleCounts, SessionSnapshot, SessionStatus, SpanRecord, ToolCallCounts,
    calculate_cost_breakdown, canonical_pricing_sha256, canonical_usage_sha256, insights_db_path,
    normalize_anthropic_usage, set_insights_enabled,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use uuid::Uuid;

struct TempRepo(PathBuf);

impl TempRepo {
    fn new(tag: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("engram_insights_p3_1_{tag}_{}", Uuid::new_v4()));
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

fn engram_bin() -> &'static str {
    env!("CARGO_BIN_EXE_engram")
}

fn ts(min: u32) -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 28, 9, min, 0).unwrap()
}

/// Independent RFC-4180 CSV parser (handles quoted commas, doubled quotes, embedded newlines,
/// and distinguishes empty fields from `"0"`). Does not rely on string splitting.
fn parse_csv_rfc4180(input: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
        } else {
            match ch {
                '"' => in_quotes = true,
                ',' => {
                    row.push(std::mem::take(&mut field));
                }
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
                other => field.push(other),
            }
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    assert!(!in_quotes, "unterminated CSV quote");
    rows
}

fn oracle_ceil_div_million(tokens: u64, rate_per_million: u64) -> u64 {
    let prod = (tokens as u128) * (rate_per_million as u128);
    prod.div_ceil(1_000_000) as u64
}

fn run_cli(root: &Path, args: &[&str]) -> std::process::Output {
    let root_s = root.to_string_lossy().to_string();
    let mut cmd = Command::new(engram_bin());
    cmd.arg("-C").arg(root_s);
    cmd.args(args);
    cmd.output().unwrap()
}

#[allow(clippy::too_many_arguments)]
fn insert_raw_span(
    conn: &Connection,
    span_id: &str,
    session_id: &str,
    parent_span_id: Option<&str>,
    span_kind: &str,
    tool_name: Option<&str>,
    origin: &str,
    status: &str,
    duration_ms: Option<f64>,
    is_overhead: i64,
    started_at: &str,
) {
    conn.execute(
        "INSERT INTO insights_spans (
            span_id, session_id, parent_span_id, span_kind, logical_request_id,
            attempt_number, tool_name, origin, status, error_code,
            started_at, ended_at, duration_ms, is_engram_overhead, payload_bytes,
            evidence_level, source_kind, idempotency_key, metadata_json
        ) VALUES (?1,?2,?3,?4,NULL,NULL,?5,?6,?7,NULL,?8,?8,?9,?10,NULL,'RUNTIME_MEASURED','audit_fixture',NULL,NULL)",
        params![
            span_id,
            session_id,
            parent_span_id,
            span_kind,
            tool_name,
            origin,
            status,
            started_at,
            duration_ms,
            is_overhead
        ],
    )
    .unwrap();
}

fn sonnet_usd_pricing() -> PricingSnapshot {
    PricingSnapshot {
        provider: ProviderKind::Anthropic,
        model_id: "claude-3-7-sonnet-20250219".into(),
        currency: "USD".into(),
        input_cost_per_million: MicroDollars::from_micros(3_000_000),
        output_cost_per_million: MicroDollars::from_micros(15_000_000),
        cache_read_cost_per_million: Some(MicroDollars::from_micros(300_000)),
        cache_write_cost_per_million: Some(MicroDollars::from_micros(3_750_000)),
        cache_rate_fallback: CacheRateFallbackPolicy::RequireExplicitRate,
        source: "audit-usd-schedule".into(),
        effective_date: "2026-01-01".into(),
        pricing_category: PricingCategory::Standard,
    }
}

fn sonnet_eur_pricing() -> PricingSnapshot {
    PricingSnapshot {
        currency: "EUR".into(),
        input_cost_per_million: MicroDollars::from_micros(2_500_000),
        output_cost_per_million: MicroDollars::from_micros(12_000_000),
        cache_read_cost_per_million: Some(MicroDollars::from_micros(250_000)),
        cache_write_cost_per_million: Some(MicroDollars::from_micros(3_000_000)),
        source: "audit-eur-schedule".into(),
        ..sonnet_usd_pricing()
    }
}

struct TestVerifier;
impl InvoiceAuthorityVerifier for TestVerifier {
    fn verify_invoice(
        &self,
        _evidence: &InvoiceVerificationEvidence,
        _amount: MicroDollars,
        _currency: &str,
    ) -> Result<(), InsightsError> {
        Ok(())
    }
}

// Audit A: Canonical MCP call definition reconciled identically across every surface.
#[test]
fn test_audit_a_mcp_call_accounting_reconciliation() {
    let repo = TempRepo::new("audit_a");
    set_insights_enabled(repo.path(), true, Some(90)).unwrap();
    let mut store = InsightsStore::open(repo.path()).unwrap();
    store
        .start_session(
            "ses_a",
            repo.path(),
            Some("r1"),
            "engram-mcp-stdio",
            "standalone",
            None,
            ts(1),
        )
        .unwrap();
    let raw = Connection::open(insights_db_path(repo.path())).unwrap();
    let t = ts(1).to_rfc3339();
    // 3 canonical Engram MCP calls (2 known tools + 1 `<unknown>` recorded by Engram's server).
    insert_raw_span(
        &raw,
        "sp_m1",
        "ses_a",
        None,
        "mcp_call",
        Some("engram_get_context"),
        "engram_mcp",
        "ok",
        Some(10.0),
        1,
        &t,
    );
    insert_raw_span(
        &raw,
        "sp_m2",
        "ses_a",
        None,
        "mcp_call",
        Some("engram_doctor"),
        "engram_mcp",
        "error",
        Some(5.0),
        1,
        &t,
    );
    insert_raw_span(
        &raw,
        "sp_m3",
        "ses_a",
        None,
        "mcp_call",
        Some("<unknown>"),
        "engram_mcp",
        "ok",
        Some(2.0),
        1,
        &t,
    );
    // MUST BE EXCLUDED from Engram MCP call count:
    insert_raw_span(
        &raw,
        "sp_other",
        "ses_a",
        None,
        "mcp_call",
        Some("external_tool"),
        "other_mcp",
        "ok",
        Some(8.0),
        0,
        &t,
    );
    insert_raw_span(
        &raw,
        "sp_noorig",
        "ses_a",
        None,
        "mcp_call",
        Some("mystery"),
        "",
        "ok",
        Some(1.0),
        0,
        &t,
    );
    insert_raw_span(
        &raw,
        "sp_ctx",
        "ses_a",
        Some("sp_m1"),
        "context_build",
        Some("context_scoped"),
        "engram_compiler",
        "ok",
        Some(4.0),
        1,
        &t,
    );
    insert_raw_span(
        &raw,
        "sp_idx",
        "ses_a",
        None,
        "index",
        Some("analyze_incremental"),
        "engram_indexer",
        "ok",
        Some(7.0),
        1,
        &t,
    );
    insert_raw_span(
        &raw,
        "sp_grd",
        "ses_a",
        None,
        "guard_validate",
        Some("guard"),
        "engram_guard",
        "ok",
        Some(6.0),
        1,
        &t,
    );
    // Duplicate idempotency_key write ignored.
    let dup = SpanRecord {
        span_id: "sp_dup_1".into(),
        session_id: "ses_a".into(),
        parent_span_id: None,
        span_kind: "mcp_call".into(),
        logical_request_id: None,
        attempt_number: None,
        tool_name: Some("engram_why".into()),
        origin: "engram_mcp".into(),
        status: "ok".into(),
        error_code: None,
        started_at: ts(1),
        ended_at: Some(ts(1)),
        duration_ms: Some(3.0),
        is_engram_overhead: true,
        payload_bytes: None,
        evidence_level: EvidenceLevel::RuntimeMeasured,
        source_kind: "engram_runtime".into(),
        idempotency_key: Some("idem_mcp".into()),
        metadata: None,
    };
    store.record_span(&dup).unwrap();
    let mut dup2 = dup.clone();
    dup2.span_id = "sp_dup_2".into();
    store.record_span(&dup2).unwrap();
    store
        .finalize_session("ses_a", "completed", None, ts(2), Some(50.0), 0)
        .unwrap();

    // Independent oracle: sp_m1 + sp_m2 + sp_m3 + sp_dup_1 = 4 canonical Engram MCP calls (1 error).
    let expected_mcp = 4u64;
    let raw_sql_cnt: u64 = raw
        .query_row(
            "SELECT COUNT(*) FROM insights_spans WHERE session_id = 'ses_a' AND span_kind = 'mcp_call' AND origin = 'engram_mcp'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(raw_sql_cnt, expected_mcp);
    assert_eq!(
        store.session_mcp_call_counts("ses_a").unwrap(),
        (expected_mcp, 1)
    );

    let stats_out = run_cli(repo.path(), &["stats", "--format", "json"]);
    assert!(
        stats_out.status.success(),
        "{}",
        String::from_utf8_lossy(&stats_out.stderr)
    );
    let stats_j: Value = serde_json::from_slice(&stats_out.stdout).unwrap();
    assert_eq!(stats_j["engram_mcp_calls"]["count"], expected_mcp);
    assert_eq!(stats_j["engram_mcp_calls"]["error_count"], 1);

    let ses_out = run_cli(
        repo.path(),
        &["stats", "session", "ses_a", "--format", "json"],
    );
    assert!(ses_out.status.success());
    let ses_j: Value = serde_json::from_slice(&ses_out.stdout).unwrap();
    assert_eq!(ses_j["mcp_call_count"], expected_mcp);

    let exp_j = repo.path().join("a.json");
    let exp_c = repo.path().join("a.csv");
    assert!(
        run_cli(
            repo.path(),
            &[
                "stats",
                "export",
                "--format",
                "json",
                "-o",
                &exp_j.to_string_lossy()
            ]
        )
        .status
        .success()
    );
    assert!(
        run_cli(
            repo.path(),
            &[
                "stats",
                "export",
                "--format",
                "csv",
                "-o",
                &exp_c.to_string_lossy()
            ]
        )
        .status
        .success()
    );
    let ej: Value = serde_json::from_str(&fs::read_to_string(&exp_j).unwrap()).unwrap();
    assert_eq!(ej["sessions"][0]["mcp_call_count"], expected_mcp);
    let ec = parse_csv_rfc4180(&fs::read_to_string(&exp_c).unwrap());
    assert_eq!(ec[1][13], expected_mcp.to_string());

    let ex_out = run_cli(
        repo.path(),
        &["stats", "explain", "engram_mcp_calls", "--format", "json"],
    );
    assert!(ex_out.status.success());
    let ex_j: Value = serde_json::from_slice(&ex_out.stdout).unwrap();
    let formula = ex_j["metrics"][0]["formula"].as_str().unwrap();
    assert!(
        formula.contains("origin = 'engram_mcp'"),
        "explain formula missing origin predicate: {formula}"
    );
}

// Audit B: Cost math, currency isolation, bidirectional & adversarial invoice evidence checks.
#[test]
fn test_audit_b_cost_and_invoice_evidence_integrity() {
    let repo = TempRepo::new("audit_b");
    set_insights_enabled(repo.path(), true, Some(90)).unwrap();
    let mut store = InsightsStore::open(repo.path()).unwrap();
    store
        .start_session(
            "ses_b",
            repo.path(),
            Some("r1"),
            "harness",
            "standalone",
            None,
            ts(1),
        )
        .unwrap();

    // Independent oracle math for USD record:
    // uncached=1000 @ $3/M = 3000, cache_read=500 @ $0.30/M = 150, cache_write=100 @ $3.75/M = 375, output=200 @ $15/M = 3000 -> total=6525
    let expected_usd = oracle_ceil_div_million(1000, 3_000_000)
        + oracle_ceil_div_million(500, 300_000)
        + oracle_ceil_div_million(100, 3_750_000)
        + oracle_ceil_div_million(200, 15_000_000);
    assert_eq!(expected_usd, 6525);

    let usage_usd = normalize_anthropic_usage(
        &json!({
            "input_tokens": 1000,
            "cache_read_input_tokens": 500,
            "cache_creation_input_tokens": 100,
            "output_tokens": 200
        }),
        "claude-3-7-sonnet-20250219",
        Some("msg_b_usd".into()),
        Some(ts(1)),
    )
    .unwrap();
    store
        .record_token_measurement(
            "tok_b_usd",
            "ses_b",
            None,
            &usage_usd,
            &ContextTokenDiagnostics::default(),
            ts(1),
            None,
        )
        .unwrap();
    let usd_pricing = sonnet_usd_pricing();
    let bd_usd = calculate_cost_breakdown(&usage_usd, &usd_pricing, Some(ts(1)));
    store
        .record_cost_breakdown(
            "cst_b_usd",
            "ses_b",
            Some("tok_b_usd"),
            &usage_usd,
            &bd_usd,
            ts(1),
            None,
        )
        .unwrap();

    // Second measurement in SAME session with EUR pricing + valid structurally bound invoice evidence.
    // uncached=1000 @ 2.5/M = 2500, output=100 @ 12/M = 1200 -> 3700 EUR micros
    let expected_eur =
        oracle_ceil_div_million(1000, 2_500_000) + oracle_ceil_div_million(100, 12_000_000);
    assert_eq!(expected_eur, 3700);
    let usage_eur = normalize_anthropic_usage(
        &json!({ "input_tokens": 1000, "output_tokens": 100 }),
        "claude-3-7-sonnet-20250219",
        Some("msg_b_eur".into()),
        Some(ts(2)),
    )
    .unwrap();
    store
        .record_token_measurement(
            "tok_b_eur",
            "ses_b",
            None,
            &usage_eur,
            &ContextTokenDiagnostics::default(),
            ts(2),
            None,
        )
        .unwrap();
    let eur_pricing = sonnet_eur_pricing();
    let mut bd_eur = calculate_cost_breakdown(&usage_eur, &eur_pricing, Some(ts(2)));
    let inv_eur = InvoiceVerificationEvidence {
        provider: ProviderKind::Anthropic,
        invoice_id: "inv_eur_01".into(),
        authority_source: "billing-export://eur".into(),
        billing_period_start: "2026-12-01".into(),
        billing_period_end: "2026-12-31".into(),
        document_sha256: "e".repeat(64),
        usage_sha256: canonical_usage_sha256(&usage_eur),
        pricing_sha256: canonical_pricing_sha256(&eur_pricing),
        billed_amount_micros: MicroDollars::from_micros(3600),
        verified_at: ts(2),
    };
    bd_eur
        .attach_invoice_verified_cost(
            MicroDollars::from_micros(3600),
            "EUR",
            inv_eur.clone(),
            &TestVerifier,
        )
        .unwrap();
    store
        .record_cost_breakdown(
            "cst_b_eur",
            "ses_b",
            Some("tok_b_eur"),
            &usage_eur,
            &bd_eur,
            ts(2),
            None,
        )
        .unwrap();
    store
        .finalize_session("ses_b", "completed", None, ts(3), Some(20.0), 0)
        .unwrap();

    // Baseline clean reconciliation: USD and EUR stay strictly separate.
    let out = run_cli(repo.path(), &["stats", "--format", "json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let j: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        j["costs_by_currency"]["USD"]["pricing_estimate_total_micros"],
        expected_usd
    );
    assert!(j["costs_by_currency"]["USD"]["invoice_verified_total_micros"].is_null());
    assert_eq!(
        j["costs_by_currency"]["EUR"]["pricing_estimate_total_micros"],
        expected_eur
    );
    assert_eq!(
        j["costs_by_currency"]["EUR"]["invoice_verified_total_micros"],
        3600
    );
    assert_eq!(
        j["costs_by_currency"]["EUR"]["invoice_evidence_trust_boundary"],
        "EXTERNALLY_ASSERTED_STRUCTURALLY_VALIDATED_OFFLINE"
    );
    assert_eq!(
        j["costs_by_currency"]["USD"]["invoice_evidence_trust_boundary"],
        "NONE"
    );
    assert_eq!(
        j["measurement_coverage"],
        "PROVIDER_TOKENS_AND_EXTERNALLY_ASSERTED_INVOICE"
    );
    assert_eq!(
        j["invoice_evidence_trust_boundary"],
        "EXTERNALLY_ASSERTED_STRUCTURALLY_VALIDATED_OFFLINE"
    );
    assert!(
        j["note"]
            .as_str()
            .unwrap()
            .contains("structurally validated offline"),
        "summary note missing offline invoice trust boundary: {:?}",
        j["note"]
    );
    let txt_out = run_cli(repo.path(), &["stats"]);
    assert!(txt_out.status.success());
    let txt = String::from_utf8_lossy(&txt_out.stdout);
    assert!(
        txt.contains("externally_asserted_invoice="),
        "text stats missing externally_asserted_invoice label: {txt}"
    );
    let ses_out = run_cli(
        repo.path(),
        &["stats", "session", "ses_b", "--format", "json"],
    );
    assert!(ses_out.status.success());
    let ses_j: Value = serde_json::from_slice(&ses_out.stdout).unwrap();
    let costs = ses_j["cost_records"].as_array().unwrap();
    let eur_c = costs.iter().find(|c| c["cost_id"] == "cst_b_eur").unwrap();
    let usd_c = costs.iter().find(|c| c["cost_id"] == "cst_b_usd").unwrap();
    assert_eq!(
        eur_c["billing_amount_trust_boundary"],
        "EXTERNALLY_ASSERTED_STRUCTURALLY_VALIDATED_OFFLINE"
    );
    assert!(usd_c["billing_amount_trust_boundary"].is_null());

    let exp_b_csv = repo.path().join("b.csv");
    assert!(
        run_cli(
            repo.path(),
            &[
                "stats",
                "export",
                "--format",
                "csv",
                "-o",
                &exp_b_csv.to_string_lossy()
            ]
        )
        .status
        .success()
    );
    let b_rows = parse_csv_rfc4180(&fs::read_to_string(&exp_b_csv).unwrap());
    assert_eq!(b_rows[0][31], "billing_amount_trust_boundary");
    let eur_r = b_rows[1..].iter().find(|r| r[24] == "EUR").unwrap();
    let usd_r = b_rows[1..].iter().find(|r| r[24] == "USD").unwrap();
    assert_eq!(
        eur_r[31],
        "EXTERNALLY_ASSERTED_STRUCTURALLY_VALIDATED_OFFLINE"
    );
    assert_eq!(usd_r[31], "");
}

#[test]
fn test_audit_b_all_adversarial_mutations_rejected() {
    // Run every adversarial SQL case in its own isolated temp DB so WAL state never leaks.
    let make_clean = || {
        let repo = TempRepo::new("adv_b");
        set_insights_enabled(repo.path(), true, Some(90)).unwrap();
        let mut store = InsightsStore::open(repo.path()).unwrap();
        store
            .start_session(
                "ses_b",
                repo.path(),
                Some("r1"),
                "harness",
                "standalone",
                None,
                ts(1),
            )
            .unwrap();
        let usage_usd = normalize_anthropic_usage(
            &json!({"input_tokens": 1000, "output_tokens": 200}),
            "claude-3-7-sonnet-20250219",
            Some("m1".into()),
            Some(ts(1)),
        )
        .unwrap();
        let usage_eur = normalize_anthropic_usage(
            &json!({"input_tokens": 1000, "output_tokens": 100}),
            "claude-3-7-sonnet-20250219",
            Some("m2".into()),
            Some(ts(2)),
        )
        .unwrap();
        store
            .record_token_measurement(
                "tok_u",
                "ses_b",
                None,
                &usage_usd,
                &ContextTokenDiagnostics::default(),
                ts(1),
                None,
            )
            .unwrap();
        store
            .record_token_measurement(
                "tok_e",
                "ses_b",
                None,
                &usage_eur,
                &ContextTokenDiagnostics::default(),
                ts(2),
                None,
            )
            .unwrap();
        let up = sonnet_usd_pricing();
        let ep = sonnet_eur_pricing();
        let bu = calculate_cost_breakdown(&usage_usd, &up, Some(ts(1)));
        let mut be = calculate_cost_breakdown(&usage_eur, &ep, Some(ts(2)));
        let inv = InvoiceVerificationEvidence {
            provider: ProviderKind::Anthropic,
            invoice_id: "inv_e".into(),
            authority_source: "billing-export://e".into(),
            billing_period_start: "2026-12-01".into(),
            billing_period_end: "2026-12-31".into(),
            document_sha256: "a".repeat(64),
            usage_sha256: canonical_usage_sha256(&usage_eur),
            pricing_sha256: canonical_pricing_sha256(&ep),
            billed_amount_micros: MicroDollars::from_micros(3600),
            verified_at: ts(2),
        };
        be.attach_invoice_verified_cost(
            MicroDollars::from_micros(3600),
            "EUR",
            inv.clone(),
            &TestVerifier,
        )
        .unwrap();
        store
            .record_cost_breakdown(
                "cst_u",
                "ses_b",
                Some("tok_u"),
                &usage_usd,
                &bu,
                ts(1),
                None,
            )
            .unwrap();
        store
            .record_cost_breakdown(
                "cst_e",
                "ses_b",
                Some("tok_e"),
                &usage_eur,
                &be,
                ts(2),
                None,
            )
            .unwrap();
        store
            .start_session(
                "ses_b2",
                repo.path(),
                Some("r1"),
                "harness",
                "standalone",
                None,
                ts(2),
            )
            .unwrap();
        store
            .finalize_session("ses_b2", "completed", None, ts(3), Some(5.0), 0)
            .unwrap();
        store
            .finalize_session("ses_b", "completed", None, ts(3), Some(10.0), 0)
            .unwrap();
        (repo, store, inv)
    };

    let (_, _, sample_inv) = make_clean();
    let bad_amt = serde_json::to_string(&InvoiceVerificationEvidence {
        billed_amount_micros: MicroDollars::from_micros(9999),
        ..sample_inv.clone()
    })
    .unwrap();
    let bad_provider = serde_json::to_string(&InvoiceVerificationEvidence {
        provider: ProviderKind::OpenAi,
        ..sample_inv.clone()
    })
    .unwrap();
    let bad_usage = serde_json::to_string(&InvoiceVerificationEvidence {
        usage_sha256: "f".repeat(64),
        ..sample_inv.clone()
    })
    .unwrap();
    let bad_price = serde_json::to_string(&InvoiceVerificationEvidence {
        pricing_sha256: "1".repeat(64),
        ..sample_inv.clone()
    })
    .unwrap();
    let valid_inv = serde_json::to_string(&sample_inv).unwrap();
    let upper_case_inv = serde_json::to_string(&InvoiceVerificationEvidence {
        invoice_id: "INV_E".into(),
        ..sample_inv.clone()
    })
    .unwrap();

    // (label, sql, check_single_session_detail)
    let cases: Vec<(&str, String, bool)> = vec![
        ("billed_without_evidence", "UPDATE insights_cost_records SET invoice_evidence_json = NULL WHERE cost_id = 'cst_e'".into(), true),
        ("empty_evidence", "UPDATE insights_cost_records SET invoice_evidence_json = '  ' WHERE cost_id = 'cst_e'".into(), true),
        ("malformed_json", "UPDATE insights_cost_records SET invoice_evidence_json = '{bad' WHERE cost_id = 'cst_e'".into(), true),
        ("evidence_without_billed", "UPDATE insights_cost_records SET provider_billed_cost_micros = NULL WHERE cost_id = 'cst_e'".into(), true),
        ("wrong_amount", format!("UPDATE insights_cost_records SET invoice_evidence_json = '{}' WHERE cost_id = 'cst_e'", bad_amt.replace('\'', "''")), true),
        ("wrong_provider", format!("UPDATE insights_cost_records SET invoice_evidence_json = '{}' WHERE cost_id = 'cst_e'", bad_provider.replace('\'', "''")), true),
        ("wrong_usage_sha", format!("UPDATE insights_cost_records SET invoice_evidence_json = '{}' WHERE cost_id = 'cst_e'", bad_usage.replace('\'', "''")), true),
        ("wrong_pricing_sha", format!("UPDATE insights_cost_records SET invoice_evidence_json = '{}' WHERE cost_id = 'cst_e'", bad_price.replace('\'', "''")), true),
        ("wrong_currency", "UPDATE insights_cost_records SET currency = 'GBP' WHERE cost_id = 'cst_e'".into(), true),
        ("wrong_measurement_id", "UPDATE insights_cost_records SET measurement_id = 'tok_u' WHERE cost_id = 'cst_e'".into(), true),
        ("wrong_session_id", "UPDATE insights_cost_records SET session_id = 'ses_b2' WHERE cost_id = 'cst_e'".into(), false),
        ("bad_pricing_json", "UPDATE insights_cost_records SET pricing_snapshot_json = '{bad' WHERE cost_id = 'cst_u'".into(), true),
        ("tampered_estimate", "UPDATE insights_cost_records SET estimated_total_cost_micros = 1 WHERE cost_id = 'cst_u'".into(), true),
        ("forged_invoice_flag", "UPDATE insights_cost_records SET invoice_verified = 1 WHERE cost_id = 'cst_u'".into(), true),
        ("reported_cost_injected", "UPDATE insights_cost_records SET provider_reported_cost_micros = 500 WHERE cost_id = 'cst_u'".into(), true),
        ("tampered_orphan_cost", "INSERT INTO insights_cost_records SELECT 'cst_o1', session_id, NULL, currency, input_cost_micros, cache_read_cost_micros, cache_write_cost_micros, output_cost_micros, 999999, NULL, cost_evidence, is_estimate, invoice_verified, input_usage_evidence_level, NULL, NULL, pricing_snapshot_json, usage_sha256, pricing_sha256, NULL, measured_at, NULL FROM insights_cost_records WHERE cost_id = 'cst_u'".into(), true),
        ("tampered_orphan_missing_reason", "INSERT INTO insights_cost_records SELECT 'cst_o2', session_id, NULL, currency, input_cost_micros, cache_read_cost_micros, cache_write_cost_micros, output_cost_micros, NULL, NULL, cost_evidence, is_estimate, invoice_verified, input_usage_evidence_level, NULL, NULL, pricing_snapshot_json, usage_sha256, pricing_sha256, NULL, measured_at, NULL FROM insights_cost_records WHERE cost_id = 'cst_u'".into(), true),
        ("tampered_orphan_invoice", format!("INSERT INTO insights_cost_records SELECT 'cst_o3', session_id, NULL, currency, input_cost_micros, cache_read_cost_micros, cache_write_cost_micros, output_cost_micros, estimated_total_cost_micros, estimated_unavailable_reason, cost_evidence, is_estimate, invoice_verified, input_usage_evidence_level, NULL, provider_billed_cost_micros, pricing_snapshot_json, usage_sha256, pricing_sha256, '{}', measured_at, NULL FROM insights_cost_records WHERE cost_id = 'cst_e'", bad_amt.replace('\'', "''")), true),
        ("orphan_non_token_evidence", "INSERT INTO insights_cost_records SELECT 'cst_o_nt', session_id, NULL, currency, input_cost_micros, cache_read_cost_micros, cache_write_cost_micros, output_cost_micros, estimated_total_cost_micros, estimated_unavailable_reason, cost_evidence, is_estimate, invoice_verified, 'RUNTIME_MEASURED', NULL, NULL, pricing_snapshot_json, usage_sha256, pricing_sha256, NULL, measured_at, NULL FROM insights_cost_records WHERE cost_id = 'cst_u'".into(), true),
        ("orphan_zero_without_in_out", "INSERT INTO insights_cost_records SELECT 'cst_o_z', session_id, NULL, currency, NULL, 0, NULL, NULL, 0, NULL, cost_evidence, is_estimate, invoice_verified, input_usage_evidence_level, NULL, NULL, pricing_snapshot_json, usage_sha256, pricing_sha256, NULL, measured_at, NULL FROM insights_cost_records WHERE cost_id = 'cst_u'".into(), true),
        ("uppercase_usage_sha_orphan", "INSERT INTO insights_cost_records SELECT 'cst_o4', session_id, NULL, currency, input_cost_micros, cache_read_cost_micros, cache_write_cost_micros, output_cost_micros, estimated_total_cost_micros, estimated_unavailable_reason, cost_evidence, is_estimate, invoice_verified, input_usage_evidence_level, NULL, NULL, pricing_snapshot_json, UPPER(usage_sha256), pricing_sha256, NULL, measured_at, NULL FROM insights_cost_records WHERE cost_id = 'cst_u'".into(), true),
        ("duplicate_invoice", format!("INSERT INTO insights_cost_records SELECT 'cst_dup', session_id, measurement_id, currency, input_cost_micros, cache_read_cost_micros, cache_write_cost_micros, output_cost_micros, estimated_total_cost_micros, estimated_unavailable_reason, cost_evidence, is_estimate, invoice_verified, input_usage_evidence_level, provider_reported_cost_micros, provider_billed_cost_micros, pricing_snapshot_json, usage_sha256, pricing_sha256, '{}', measured_at, NULL FROM insights_cost_records WHERE cost_id = 'cst_e'", valid_inv.replace('\'', "''")), true),
        ("cross_session_duplicate_invoice", format!("INSERT INTO insights_token_measurements SELECT 'tok_e2', 'ses_b2', span_id, evidence_level, provider, model_id, response_id, tokenizer_id, tokenizer_version, tokenizer_is_exact, uncached_input_tokens, cache_read_input_tokens, cache_write_input_tokens, output_tokens, provider_reported_total_input_tokens, derived_total_input_tokens, provider_reported_total_tokens, context_retrieved_tokens, context_excluded_tokens, instruction_overhead_tokens, wire_overhead_tokens, usage_sha256, measured_at, NULL FROM insights_token_measurements WHERE measurement_id = 'tok_e'; INSERT INTO insights_cost_records SELECT 'cst_dup_xs', 'ses_b2', 'tok_e2', currency, input_cost_micros, cache_read_cost_micros, cache_write_cost_micros, output_cost_micros, estimated_total_cost_micros, estimated_unavailable_reason, cost_evidence, is_estimate, invoice_verified, input_usage_evidence_level, provider_reported_cost_micros, provider_billed_cost_micros, pricing_snapshot_json, usage_sha256, pricing_sha256, '{}', measured_at, NULL FROM insights_cost_records WHERE cost_id = 'cst_e';", upper_case_inv.replace('\'', "''")), false),
    ];

    for (label, sql, check_ses_b) in cases {
        let (repo, store, _) = make_clean();
        store.execute_raw_for_test(&sql).unwrap();
        drop(store);
        let out = run_cli(repo.path(), &["stats", "--format", "json"]);
        assert!(
            !out.status.success(),
            "stats unexpectedly succeeded for adversarial case '{label}'"
        );
        if check_ses_b {
            let ses_out = run_cli(
                repo.path(),
                &["stats", "session", "ses_b", "--format", "json"],
            );
            assert!(
                !ses_out.status.success(),
                "stats session unexpectedly succeeded for adversarial case '{label}'"
            );
        } else if label == "wrong_session_id" {
            let ses2_out = run_cli(
                repo.path(),
                &["stats", "session", "ses_b2", "--format", "json"],
            );
            assert!(
                !ses2_out.status.success(),
                "stats session ses_b2 unexpectedly succeeded for '{label}'"
            );
        }
        let ej = repo.path().join("adv.json");
        let ec = repo.path().join("adv.csv");
        assert!(
            !run_cli(
                repo.path(),
                &[
                    "stats",
                    "export",
                    "--format",
                    "json",
                    "-o",
                    &ej.to_string_lossy()
                ]
            )
            .status
            .success(),
            "export json unexpectedly succeeded for adversarial case '{label}'"
        );
        assert!(
            !run_cli(
                repo.path(),
                &[
                    "stats",
                    "export",
                    "--format",
                    "csv",
                    "-o",
                    &ec.to_string_lossy()
                ]
            )
            .status
            .success(),
            "export csv unexpectedly succeeded for adversarial case '{label}'"
        );
    }
}

// Audit C: 4-level nested span tree with overhead -> non-overhead -> overhead -> overhead.
#[test]
fn test_audit_c_four_level_nested_span_overhead_accounting() {
    let repo = TempRepo::new("audit_c");
    set_insights_enabled(repo.path(), true, Some(90)).unwrap();
    let mut store = InsightsStore::open(repo.path()).unwrap();
    store
        .start_session(
            "ses_other",
            repo.path(),
            Some("r1"),
            "cli",
            "standalone",
            None,
            ts(0),
        )
        .unwrap();
    store
        .start_session(
            "ses_tree",
            repo.path(),
            Some("r1"),
            "cli",
            "standalone",
            None,
            ts(1),
        )
        .unwrap();
    store
        .start_session(
            "ses_part",
            repo.path(),
            Some("r1"),
            "cli",
            "standalone",
            None,
            ts(2),
        )
        .unwrap();

    let raw = Connection::open(insights_db_path(repo.path())).unwrap();
    let t = ts(1).to_rfc3339();
    // Other session span referenced as cross-session parent (MUST NOT suppress ses_tree's overhead).
    insert_raw_span(
        &raw,
        "other_root",
        "ses_other",
        None,
        "mcp_call",
        Some("engram_doctor"),
        "engram_mcp",
        "ok",
        Some(500.0),
        1,
        &t,
    );

    // 4-level tree inside ses_tree:
    // A(1, 100) -> B(0, 60) -> C(1, 30) -> D(1, 10); A -> E(1, 20)
    insert_raw_span(
        &raw,
        "sp_A",
        "ses_tree",
        None,
        "mcp_call",
        Some("engram_get_context"),
        "engram_mcp",
        "ok",
        Some(100.0),
        1,
        &t,
    );
    insert_raw_span(
        &raw,
        "sp_B",
        "ses_tree",
        Some("sp_A"),
        "host_step",
        None,
        "host",
        "ok",
        Some(60.0),
        0,
        &t,
    );
    insert_raw_span(
        &raw,
        "sp_C",
        "ses_tree",
        Some("sp_B"),
        "context_build",
        Some("context_scoped"),
        "engram_compiler",
        "ok",
        Some(30.0),
        1,
        &t,
    );
    insert_raw_span(
        &raw,
        "sp_D",
        "ses_tree",
        Some("sp_C"),
        "index",
        Some("analyze_incremental"),
        "engram_indexer",
        "ok",
        Some(10.0),
        1,
        &t,
    );
    insert_raw_span(
        &raw,
        "sp_E",
        "ses_tree",
        Some("sp_A"),
        "guard_validate",
        Some("guard"),
        "engram_guard",
        "ok",
        Some(20.0),
        1,
        &t,
    );

    // Non-overhead root with nested overhead child + grandchild: R(0, 200) -> R_c(1, 25) -> R_gc(1, 5)
    insert_raw_span(
        &raw,
        "sp_R",
        "ses_tree",
        None,
        "host_turn",
        None,
        "host",
        "ok",
        Some(200.0),
        0,
        &t,
    );
    insert_raw_span(
        &raw,
        "sp_Rc",
        "ses_tree",
        Some("sp_R"),
        "context_build",
        None,
        "engram_compiler",
        "ok",
        Some(25.0),
        1,
        &t,
    );
    insert_raw_span(
        &raw,
        "sp_Rgc",
        "ses_tree",
        Some("sp_Rc"),
        "index",
        None,
        "engram_indexer",
        "ok",
        Some(5.0),
        1,
        &t,
    );

    // Cross-session parent reference -> treated as root in ses_tree (+15.0).
    insert_raw_span(
        &raw,
        "sp_X",
        "ses_tree",
        Some("other_root"),
        "guard_validate",
        None,
        "engram_guard",
        "ok",
        Some(15.0),
        1,
        &t,
    );
    // Zero duration root overhead (+0.0).
    insert_raw_span(
        &raw,
        "sp_Z",
        "ses_tree",
        None,
        "index",
        None,
        "engram_indexer",
        "ok",
        Some(0.0),
        1,
        &t,
    );
    // Interrupted span (NULL duration, excluded from sum).
    insert_raw_span(
        &raw,
        "sp_I",
        "ses_tree",
        None,
        "index",
        None,
        "engram_indexer",
        "incomplete",
        None,
        1,
        &t,
    );

    // Partial session overhead MUST NOT enter completed summary.
    insert_raw_span(
        &raw,
        "sp_P",
        "ses_part",
        None,
        "index",
        None,
        "engram_indexer",
        "ok",
        Some(999.0),
        1,
        &t,
    );

    store
        .finalize_session(
            "ses_other",
            "incomplete",
            Some("EXCLUDED"),
            ts(1),
            Some(500.0),
            0,
        )
        .unwrap();
    store
        .finalize_session("ses_tree", "completed", None, ts(2), Some(300.0), 0)
        .unwrap();
    store
        .finalize_session(
            "ses_part",
            "partial",
            Some("DROPPED_EVENTS"),
            ts(2),
            Some(999.0),
            1,
        )
        .unwrap();

    // Independent hand-calculated expected effective overhead: 100 (A) + 25 (R_c) + 15 (X) + 0 (Z) = 140.0 ms
    let expected = 140.0_f64;
    assert!((store.session_effective_overhead_ms("ses_tree").unwrap() - expected).abs() < 1e-9);

    let stats_j: Value =
        serde_json::from_slice(&run_cli(repo.path(), &["stats", "--format", "json"]).stdout)
            .unwrap();
    assert!((stats_j["effective_engram_overhead_ms"].as_f64().unwrap() - expected).abs() < 1e-9);
    let ses_j: Value = serde_json::from_slice(
        &run_cli(
            repo.path(),
            &["stats", "session", "ses_tree", "--format", "json"],
        )
        .stdout,
    )
    .unwrap();
    assert!((ses_j["effective_engram_overhead_ms"].as_f64().unwrap() - expected).abs() < 1e-9);

    // Cycle safety: inject a pure cycle X1 -> X2 -> X1 (bypassing FK on test connection);
    // query must terminate cleanly without hanging.
    raw.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
    insert_raw_span(
        &raw,
        "cyc1",
        "ses_tree",
        Some("cyc2"),
        "index",
        None,
        "engram_indexer",
        "ok",
        Some(7.0),
        1,
        &t,
    );
    insert_raw_span(
        &raw,
        "cyc2",
        "ses_tree",
        Some("cyc1"),
        "index",
        None,
        "engram_indexer",
        "ok",
        Some(9.0),
        1,
        &t,
    );
    raw.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    assert!((store.session_effective_overhead_ms("ses_tree").unwrap() - expected).abs() < 1e-9);

    // Depth-70 non-overhead chain ending in overhead span (+500.0 ms): proves no depth-64 cap.
    let mut prev_id: Option<String> = None;
    for i in 0..70 {
        let id = format!("d_{i}");
        insert_raw_span(
            &raw,
            &id,
            "ses_tree",
            prev_id.as_deref(),
            "host_step",
            None,
            "host",
            "ok",
            Some(1.0),
            0,
            &t,
        );
        prev_id = Some(id);
    }
    insert_raw_span(
        &raw,
        "d_70",
        "ses_tree",
        prev_id.as_deref(),
        "context_build",
        None,
        "engram_compiler",
        "ok",
        Some(500.0),
        1,
        &t,
    );
    // Delimiter collision check: span_id containing '|' ("foo|bar") must not collide with "foo" -> "bar".
    insert_raw_span(
        &raw,
        "foo|bar",
        "ses_tree",
        None,
        "index",
        None,
        "engram_indexer",
        "ok",
        Some(11.0),
        1,
        &t,
    );
    insert_raw_span(
        &raw,
        "foo_bar_child",
        "ses_tree",
        Some("foo|bar"),
        "index",
        None,
        "engram_indexer",
        "ok",
        Some(99.0),
        1,
        &t,
    );
    insert_raw_span(
        &raw,
        "foo",
        "ses_tree",
        None,
        "index",
        None,
        "engram_indexer",
        "ok",
        Some(22.0),
        1,
        &t,
    );
    insert_raw_span(
        &raw,
        "bar",
        "ses_tree",
        Some("foo"),
        "index",
        None,
        "engram_indexer",
        "ok",
        Some(77.0),
        1,
        &t,
    );
    let expected_deep = expected + 500.0 + 11.0 + 22.0;
    assert!(
        (store.session_effective_overhead_ms("ses_tree").unwrap() - expected_deep).abs() < 1e-9
    );
    let stats_deep: Value =
        serde_json::from_slice(&run_cli(repo.path(), &["stats", "--format", "json"]).stdout)
            .unwrap();
    assert!(
        (stats_deep["effective_engram_overhead_ms"].as_f64().unwrap() - expected_deep).abs() < 1e-9
    );

    // Negative duration MUST fail closed with CorruptedDatabase error.
    insert_raw_span(
        &raw,
        "neg_d",
        "ses_tree",
        None,
        "index",
        None,
        "engram_indexer",
        "ok",
        Some(-5.0),
        1,
        &t,
    );
    assert!(store.session_effective_overhead_ms("ses_tree").is_err());
    assert!(
        !run_cli(repo.path(), &["stats", "--format", "json"])
            .status
            .success()
    );
    // +Inf duration MUST also fail closed.
    raw.execute("DELETE FROM insights_spans WHERE span_id = 'neg_d'", [])
        .unwrap();
    raw.execute(
        "INSERT INTO insights_spans (
            span_id, session_id, parent_span_id, span_kind, logical_request_id,
            attempt_number, tool_name, origin, status, error_code,
            started_at, ended_at, duration_ms, is_engram_overhead, payload_bytes,
            evidence_level, source_kind, idempotency_key, metadata_json
        ) VALUES ('inf_d','ses_tree',NULL,'index',NULL,NULL,NULL,'engram_indexer','ok',NULL,?1,?1,9e999,1,NULL,'RUNTIME_MEASURED','audit_fixture',NULL,NULL)",
        params![t],
    )
    .unwrap();
    assert!(store.session_effective_overhead_ms("ses_tree").is_err());
    assert!(
        !run_cli(repo.path(), &["stats", "--format", "json"])
            .status
            .success()
    );
}

// Audit D: Strict CLI output contract across every supported & unsupported format combination.
#[test]
fn test_audit_d_cli_output_contract_matrix() {
    let repo = TempRepo::new("audit_d");
    // Missing DB: all read-only commands succeed without creating `.engram/`.
    for args in [
        vec!["stats"],
        vec!["stats", "--format", "json"],
        vec!["stats", "--json"],
        vec!["stats", "explain"],
        vec!["stats", "explain", "--format", "json"],
        vec!["insights", "status"],
        vec!["insights", "status", "--format", "json"],
    ] {
        let out = run_cli(repo.path(), &args);
        assert!(
            out.status.success(),
            "args={args:?} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        if args.contains(&"--json") || args.contains(&"json") {
            let _: Value = serde_json::from_slice(&out.stdout)
                .unwrap_or_else(|e| panic!("invalid JSON stdout for {args:?}: {e}"));
        }
    }
    assert!(!repo.path().join(".engram").exists());

    // Export stdout contract: identical human text for both `--format json` and `--format csv` unless `--json` is passed.
    let ej = repo.path().join("d.json");
    let ec = repo.path().join("d.csv");
    let rj = run_cli(
        repo.path(),
        &[
            "stats",
            "export",
            "--format",
            "json",
            "-o",
            &ej.to_string_lossy(),
        ],
    );
    let rc = run_cli(
        repo.path(),
        &[
            "stats",
            "export",
            "--format",
            "csv",
            "-o",
            &ec.to_string_lossy(),
        ],
    );
    assert!(rj.status.success() && rc.status.success());
    assert!(String::from_utf8_lossy(&rj.stdout).starts_with("Exported "));
    assert!(String::from_utf8_lossy(&rc.stdout).starts_with("Exported "));
    let _: Value = serde_json::from_str(&fs::read_to_string(&ej).unwrap()).unwrap();
    assert_eq!(
        parse_csv_rfc4180(&fs::read_to_string(&ec).unwrap()).len(),
        1
    );

    // With `--json`, export emits pure JSON ExportResult to stdout for both file formats.
    let rjj = run_cli(
        repo.path(),
        &[
            "stats",
            "export",
            "--json",
            "--format",
            "json",
            "-o",
            &ej.to_string_lossy(),
            "--force",
        ],
    );
    let rjc = run_cli(
        repo.path(),
        &[
            "stats",
            "export",
            "--json",
            "--format",
            "csv",
            "-o",
            &ec.to_string_lossy(),
            "--force",
        ],
    );
    assert!(rjj.status.success() && rjc.status.success());
    let _: Value = serde_json::from_slice(&rjj.stdout).unwrap();
    let _: Value = serde_json::from_slice(&rjc.stdout).unwrap();

    // Unsupported/conflicting format & argument combos MUST fail non-zero (never silently fall back).
    for bad in [
        vec!["stats", "--format", "csv"],
        vec!["stats", "--format", "xml"],
        vec!["stats", "--json", "--format", "text"],
        vec!["stats", "session", "--list", "ses_x"],
        vec!["stats", "session", "--status", "completed"],
        vec!["stats", "session", "--list", "--limit", "0"],
        vec!["stats", "session", "--list", "--status", "bogus"],
        vec![
            "stats",
            "--since",
            "2026-01-01T00:00:00Z",
            "session",
            "--list",
            "--since",
            "2026-02-01T00:00:00Z",
        ],
        vec![
            "stats",
            "--since",
            "2026-01-01T00:00:00Z",
            "compare",
            "a",
            "b",
        ],
        vec!["stats", "--since", "2026-01-01T00:00:00Z", "explain"],
        vec!["stats", "compare", "ses_x", "--pair-file", "p.json"],
        vec!["insights", "status", "--format", "csv"],
    ] {
        let out = run_cli(repo.path(), &bad);
        assert!(!out.status.success(), "expected non-zero exit for {bad:?}");
    }
}

// Audit E: Comparison repo identity, revision staleness, arm order, negative savings & zero denom.
#[test]
fn test_audit_e_comparison_revision_repo_arm_and_tamper_checks() {
    let repo = TempRepo::new("audit_e");
    let other_repo = TempRepo::new("audit_e_other");
    set_insights_enabled(repo.path(), true, Some(90)).unwrap();
    let mut store = InsightsStore::open(repo.path()).unwrap();
    let pricing = sonnet_usd_pricing();
    let make_ses = |store: &mut InsightsStore,
                    sid: &str,
                    rpath: &Path,
                    rev: &str,
                    arm: &str,
                    pid: Option<&str>,
                    inp: u64,
                    out: u64| {
        store
            .start_session(sid, rpath, Some(rev), "harness", arm, pid, ts(1))
            .unwrap();
        let u = normalize_anthropic_usage(
            &json!({"input_tokens": inp, "output_tokens": out}),
            "claude-3-7-sonnet-20250219",
            Some(format!("m_{sid}")),
            Some(ts(1)),
        )
        .unwrap();
        store
            .record_token_measurement(
                &format!("tok_{sid}"),
                sid,
                None,
                &u,
                &ContextTokenDiagnostics::default(),
                ts(1),
                None,
            )
            .unwrap();
        let bd = calculate_cost_breakdown(&u, &pricing, Some(ts(1)));
        store
            .record_cost_breakdown(
                &format!("cst_{sid}"),
                sid,
                Some(&format!("tok_{sid}")),
                &u,
                &bd,
                ts(1),
                None,
            )
            .unwrap();
        store
            .finalize_session(sid, "completed", None, ts(2), Some(5.0), 0)
            .unwrap();
        (u, bd)
    };
    let (uc, _) = make_ses(
        &mut store,
        "sc",
        repo.path(),
        "rev_x",
        "control",
        Some("p_stale"),
        1000,
        100,
    );
    let (ut, _) = make_ses(
        &mut store,
        "st",
        repo.path(),
        "rev_x",
        "treatment",
        Some("p_stale"),
        400,
        100,
    );
    let _ = make_ses(
        &mut store,
        "s_other_repo",
        other_repo.path(),
        "rev_x",
        "treatment",
        None,
        400,
        100,
    );

    // 1. Both sessions have rev_x, while stored COMPATIBLE pair says rev_a -> MUST fail closed as Incompatible(RevisionMismatch).
    let desc_a = ComparisonDescriptor {
        task_id: "t1".into(),
        repo_revision: "rev_a".into(),
        model_id: "claude-3-7-sonnet-20250219".into(),
        config_digest: "cfg1".into(),
        measurement_protocol: "persisted_sqlite_v1".into(),
        provider: Some(ProviderKind::Anthropic),
        tokenizer_id: None,
        tokenizer_version: None,
    };
    let stale_pair = CounterfactualPair {
        pair_id: "p_stale".into(),
        control: SessionSnapshot::new_with_pricing(
            "sc",
            "h",
            desc_a.clone(),
            SessionStatus::Completed,
            uc.clone(),
            RequestLifecycleCounts::default(),
            ToolCallCounts::default(),
            None,
            Some(&pricing),
            None,
            Some(ts(1)),
        )
        .unwrap(),
        treatment: SessionSnapshot::new_with_pricing(
            "st",
            "h",
            desc_a,
            SessionStatus::Completed,
            ut.clone(),
            RequestLifecycleCounts::default(),
            ToolCallCounts::default(),
            None,
            Some(&pricing),
            None,
            Some(ts(1)),
        )
        .unwrap(),
    };
    store.record_comparison_pair(&stale_pair, ts(3)).unwrap();
    let stale_out = run_cli(
        repo.path(),
        &["stats", "compare", "p_stale", "--format", "json"],
    );
    assert!(stale_out.status.success());
    let sj: Value = serde_json::from_slice(&stale_out.stdout).unwrap();
    assert_eq!(sj["evaluation"]["outcome"], "incompatible");
    assert_eq!(sj["evaluation"]["reasons"][0], "REVISION_MISMATCH");

    // 2. Cross-repository comparison MUST fail closed (non-zero).
    assert!(
        !run_cli(
            repo.path(),
            &["stats", "compare", "sc", "s_other_repo", "--format", "json"]
        )
        .status
        .success()
    );

    // 3. Reversed arm order (treatment passed as control, control passed as treatment) MUST fail closed.
    assert!(
        !run_cli(
            repo.path(),
            &["stats", "compare", "st", "sc", "--format", "json"]
        )
        .status
        .success()
    );

    // 4. Negative savings & zero denominator via --pair-file remain exact.
    let neg_pair = CounterfactualPair {
        pair_id: "p_neg".into(),
        control: SessionSnapshot::new_with_pricing(
            "c1",
            "h",
            ComparisonDescriptor {
                task_id: "t".into(),
                repo_revision: "r".into(),
                model_id: "claude-3-7-sonnet-20250219".into(),
                config_digest: "c".into(),
                measurement_protocol: "v1".into(),
                provider: Some(ProviderKind::Anthropic),
                tokenizer_id: None,
                tokenizer_version: None,
            },
            SessionStatus::Completed,
            ut.clone(),
            RequestLifecycleCounts::default(),
            ToolCallCounts::default(),
            None,
            Some(&pricing),
            None,
            Some(ts(1)),
        )
        .unwrap(),
        treatment: SessionSnapshot::new_with_pricing(
            "t1",
            "h",
            ComparisonDescriptor {
                task_id: "t".into(),
                repo_revision: "r".into(),
                model_id: "claude-3-7-sonnet-20250219".into(),
                config_digest: "c".into(),
                measurement_protocol: "v1".into(),
                provider: Some(ProviderKind::Anthropic),
                tokenizer_id: None,
                tokenizer_version: None,
            },
            SessionStatus::Completed,
            uc.clone(),
            RequestLifecycleCounts::default(),
            ToolCallCounts::default(),
            None,
            Some(&pricing),
            None,
            Some(ts(1)),
        )
        .unwrap(),
    };
    let pf = repo.path().join("neg.json");
    fs::write(&pf, serde_json::to_string(&neg_pair).unwrap()).unwrap();
    let neg_out = run_cli(
        repo.path(),
        &[
            "stats",
            "compare",
            "--pair-file",
            &pf.to_string_lossy(),
            "--format",
            "json",
        ],
    );
    let nj: Value = serde_json::from_slice(&neg_out.stdout).unwrap();
    assert_eq!(
        nj["evaluation"]["net_input_tokens_saved"]["value"]["value"],
        -600
    );

    let zero_u = normalize_anthropic_usage(
        &json!({"input_tokens": 0, "output_tokens": 0}),
        "claude-3-7-sonnet-20250219",
        Some("m_zero".into()),
        Some(ts(1)),
    )
    .unwrap();
    let zdesc = ComparisonDescriptor {
        task_id: "t".into(),
        repo_revision: "r".into(),
        model_id: "claude-3-7-sonnet-20250219".into(),
        config_digest: "c".into(),
        measurement_protocol: "v1".into(),
        provider: Some(ProviderKind::Anthropic),
        tokenizer_id: None,
        tokenizer_version: None,
    };
    let zero_pair = CounterfactualPair {
        pair_id: "p_zero".into(),
        control: SessionSnapshot::new_with_pricing(
            "cz",
            "h",
            zdesc.clone(),
            SessionStatus::Completed,
            zero_u,
            RequestLifecycleCounts::default(),
            ToolCallCounts::default(),
            None,
            Some(&pricing),
            None,
            Some(ts(1)),
        )
        .unwrap(),
        treatment: SessionSnapshot::new_with_pricing(
            "tz",
            "h",
            zdesc,
            SessionStatus::Completed,
            ut.clone(),
            RequestLifecycleCounts::default(),
            ToolCallCounts::default(),
            None,
            Some(&pricing),
            None,
            Some(ts(1)),
        )
        .unwrap(),
    };
    let zf = repo.path().join("zero.json");
    fs::write(&zf, serde_json::to_string(&zero_pair).unwrap()).unwrap();
    let zout = run_cli(
        repo.path(),
        &[
            "stats",
            "compare",
            "--pair-file",
            &zf.to_string_lossy(),
            "--format",
            "json",
        ],
    );
    assert!(zout.status.success());
    let zj: Value = serde_json::from_slice(&zout.stdout).unwrap();
    assert_eq!(
        zj["evaluation"]["input_token_savings_percent"]["percent"]["reason"],
        "ZERO_DENOMINATOR"
    );

    // 5. Self-comparison & mixed (control, standalone) arm pairing MUST fail closed.
    let _ = make_ses(
        &mut store,
        "s_sa",
        repo.path(),
        "rev_x",
        "standalone",
        None,
        500,
        100,
    );
    assert!(
        !run_cli(
            repo.path(),
            &["stats", "compare", "sc", "sc", "--format", "json"]
        )
        .status
        .success()
    );
    assert!(
        !run_cli(
            repo.path(),
            &["stats", "compare", "sc", "s_sa", "--format", "json"]
        )
        .status
        .success()
    );

    // 6. NULL revision, tampered pair_id, model_id mismatch, and corrupt INCOMPATIBLE rows.
    let raw = Connection::open(insights_db_path(repo.path())).unwrap();
    raw.execute(
        "UPDATE insights_comparison_pairs SET repo_revision = 'rev_x' WHERE pair_id = 'p_stale'",
        [],
    )
    .unwrap();
    raw.execute(
        "UPDATE insights_sessions SET revision = NULL WHERE session_id = 'sc'",
        [],
    )
    .unwrap();
    let null_rev_j: Value = serde_json::from_slice(
        &run_cli(
            repo.path(),
            &["stats", "compare", "p_stale", "--format", "json"],
        )
        .stdout,
    )
    .unwrap();
    assert_eq!(null_rev_j["evaluation"]["outcome"], "incompatible");
    assert_eq!(null_rev_j["evaluation"]["reasons"][0], "REVISION_MISMATCH");

    raw.execute(
        "UPDATE insights_sessions SET revision = 'rev_x', pair_id = 'other_pair' WHERE session_id = 'sc'",
        [],
    )
    .unwrap();
    let bad_pid_j: Value = serde_json::from_slice(
        &run_cli(
            repo.path(),
            &["stats", "compare", "p_stale", "--format", "json"],
        )
        .stdout,
    )
    .unwrap();
    assert_eq!(bad_pid_j["evaluation"]["outcome"], "incompatible");
    assert_eq!(bad_pid_j["evaluation"]["reasons"][0], "TASK_MISMATCH");

    raw.execute(
        "UPDATE insights_sessions SET pair_id = 'p_stale' WHERE session_id = 'sc'",
        [],
    )
    .unwrap();
    raw.execute(
        "UPDATE insights_comparison_pairs SET model_id = 'other-model' WHERE pair_id = 'p_stale'",
        [],
    )
    .unwrap();
    assert!(
        !run_cli(
            repo.path(),
            &["stats", "compare", "p_stale", "--format", "json"]
        )
        .status
        .success()
    );

    raw.execute(
        "UPDATE insights_comparison_pairs SET compatibility_status = 'INCOMPATIBLE', incompatibility_reasons_json = '[]' WHERE pair_id = 'p_stale'",
        [],
    )
    .unwrap();
    assert!(
        !run_cli(
            repo.path(),
            &["stats", "compare", "p_stale", "--format", "json"]
        )
        .status
        .success()
    );
    raw.execute(
        "UPDATE insights_comparison_pairs SET incompatibility_reasons_json = NULL WHERE pair_id = 'p_stale'",
        [],
    )
    .unwrap();
    assert!(
        !run_cli(
            repo.path(),
            &["stats", "compare", "p_stale", "--format", "json"]
        )
        .status
        .success()
    );
}

// Audit F: RFC-4180 CSV parser reconciliation, orphan cost rows, formula injection, unicode, & cross-surface matrix.
#[test]
fn test_audit_f_json_csv_export_rfc4180_and_reconciliation() {
    let repo = TempRepo::new("audit_f");
    set_insights_enabled(repo.path(), true, Some(90)).unwrap();
    let mut store = InsightsStore::open(repo.path()).unwrap();
    store
        .start_session(
            "ses_f1",
            repo.path(),
            Some("rev_f"),
            "cli",
            "standalone",
            None,
            ts(1),
        )
        .unwrap();

    // Formula-like, unicode, comma, quote, and newline values inside incomplete_reason.
    let nasty_reason = " =SUM(A1), \"quoted\"\nline2_λ";
    let u1 = normalize_anthropic_usage(
        &json!({"input_tokens": 500, "output_tokens": 50}),
        "claude-3-7-sonnet-20250219",
        Some("mf1".into()),
        Some(ts(1)),
    )
    .unwrap();
    let u2 = normalize_anthropic_usage(
        &json!({"input_tokens": 300, "output_tokens": 30}),
        "claude-3-7-sonnet-20250219",
        Some("mf2".into()),
        Some(ts(2)),
    )
    .unwrap();
    store
        .record_token_measurement(
            "tok_f1",
            "ses_f1",
            None,
            &u1,
            &ContextTokenDiagnostics::default(),
            ts(1),
            None,
        )
        .unwrap();
    store
        .record_token_measurement(
            "tok_f2",
            "ses_f1",
            None,
            &u2,
            &ContextTokenDiagnostics::default(),
            ts(2),
            None,
        )
        .unwrap();
    let pricing = sonnet_usd_pricing();
    let b2 = calculate_cost_breakdown(&u2, &pricing, Some(ts(2)));
    store
        .record_cost_breakdown("cst_f2", "ses_f1", Some("tok_f2"), &u2, &b2, ts(2), None)
        .unwrap();
    // Second cost record linked to tok_f2 (multi-cost-per-measurement CSV emission check).
    let eur_pricing = sonnet_eur_pricing();
    let b2_eur = calculate_cost_breakdown(&u2, &eur_pricing, Some(ts(2)));
    store
        .record_cost_breakdown(
            "cst_f2_eur",
            "ses_f1",
            Some("tok_f2"),
            &u2,
            &b2_eur,
            ts(2),
            None,
        )
        .unwrap();
    // Orphan cost record (measurement_id = NULL) in same session.
    let b_orphan = calculate_cost_breakdown(&u1, &pricing, Some(ts(3)));
    store
        .record_cost_breakdown("cst_orphan", "ses_f1", None, &u1, &b_orphan, ts(3), None)
        .unwrap();
    store
        .finalize_session(
            "ses_f1",
            "completed",
            Some(nasty_reason),
            ts(4),
            Some(12.5),
            0,
        )
        .unwrap();

    // Additional sessions covering `is_plain_negative_num` CSV edge cases & secret/path redaction.
    for (sid, reason) in [
        ("ses_n1", "-1.2.3"),
        ("ses_n2", "-.5"),
        ("ses_n3", "-1."),
        ("ses_n4", "-12"),
        ("ses_n5", "-12.34"),
    ] {
        store
            .start_session(
                sid,
                repo.path(),
                Some("rev_f"),
                "cli",
                "standalone",
                None,
                ts(5),
            )
            .unwrap();
        store
            .finalize_session(sid, "completed", Some(reason), ts(6), Some(1.0), 0)
            .unwrap();
    }
    let secret_pricing = PricingSnapshot {
        source: format!("sk-test-secret-1234567890abcdef {}", repo.path().display()),
        ..sonnet_usd_pricing()
    };
    let b_sec = calculate_cost_breakdown(&u1, &secret_pricing, Some(ts(7)));
    store
        .start_session(
            "ses_sec",
            repo.path(),
            Some("rev_f"),
            "cli",
            "standalone",
            None,
            ts(7),
        )
        .unwrap();
    store
        .record_cost_breakdown("cst_sec", "ses_sec", None, &u1, &b_sec, ts(7), None)
        .unwrap();
    store
        .finalize_session("ses_sec", "completed", None, ts(8), Some(1.0), 0)
        .unwrap();

    let exp_j = repo.path().join("f.json");
    let exp_c = repo.path().join("f.csv");
    assert!(
        run_cli(
            repo.path(),
            &[
                "stats",
                "export",
                "--format",
                "json",
                "-o",
                &exp_j.to_string_lossy()
            ]
        )
        .status
        .success()
    );
    assert!(
        run_cli(
            repo.path(),
            &[
                "stats",
                "export",
                "--format",
                "csv",
                "-o",
                &exp_c.to_string_lossy()
            ]
        )
        .status
        .success()
    );

    let csv_raw = fs::read_to_string(&exp_c).unwrap();
    let json_raw = fs::read_to_string(&exp_j).unwrap();
    assert!(
        !csv_raw.contains("sk-test-secret-1234567890abcdef")
            && !json_raw.contains("sk-test-secret-1234567890abcdef"),
        "secret leaked into export"
    );
    let temp_dir_name = repo.path().file_name().unwrap().to_string_lossy();
    assert!(
        !csv_raw.contains(temp_dir_name.as_ref()) && !json_raw.contains(temp_dir_name.as_ref()),
        "raw repo path leaked into export"
    );

    let csv_rows = parse_csv_rfc4180(&csv_raw);
    assert_eq!(
        csv_rows.len(),
        11,
        "header + ses_f1(tok_f1, tok_f2*2 costs, orphan) + 5 neg sessions + ses_sec"
    );
    for r in &csv_rows {
        assert_eq!(
            r.len(),
            36,
            "every RFC-4180 row must have exactly 36 columns"
        );
    }
    assert_eq!(csv_rows[0][31], "billing_amount_trust_boundary");
    // tok_f1 row: token-only, no cost.
    assert_eq!(csv_rows[1][15], "insights_token_measurements");
    assert_eq!(csv_rows[1][18], "500");
    assert_eq!(csv_rows[1][24], "");
    assert!(
        csv_rows[1][6].starts_with('\''),
        "leading-whitespace formula must be neutralized: {:?}",
        csv_rows[1][6]
    );
    // tok_f2 rows: both USD and EUR cost rows linked to tok_f2 are emitted without loss.
    let f2_rows: Vec<&Vec<String>> = csv_rows[1..]
        .iter()
        .filter(|r| r[2] == "ses_f1" && r[15] == "insights_token_and_cost")
        .collect();
    assert_eq!(f2_rows.len(), 2);
    assert_eq!(f2_rows[0][18], "300");
    assert_eq!(f2_rows[0][24], "USD");
    assert_eq!(
        f2_rows[0][25],
        (oracle_ceil_div_million(300, 3_000_000) + oracle_ceil_div_million(30, 15_000_000))
            .to_string()
    );
    assert_eq!(f2_rows[1][24], "EUR");
    assert_eq!(
        f2_rows[1][25],
        (oracle_ceil_div_million(300, 2_500_000) + oracle_ceil_div_million(30, 12_000_000))
            .to_string()
    );
    // Orphan cost row in ses_f1: cost-only, evidence_level still populated!
    assert_eq!(csv_rows[4][14], "PROVIDER_VERIFIED");
    assert_eq!(csv_rows[4][15], "insights_cost_records");
    assert_eq!(csv_rows[4][18], "");
    assert_eq!(csv_rows[4][24], "USD");
    assert_eq!(
        csv_rows[4][25],
        (oracle_ceil_div_million(500, 3_000_000) + oracle_ceil_div_million(50, 15_000_000))
            .to_string()
    );
    // Negative-number CSV escaping edge cases.
    let find_reason = |sid: &str| csv_rows[1..].iter().find(|r| r[2] == sid).unwrap()[6].as_str();
    assert_eq!(find_reason("ses_n1"), "'-1.2.3");
    assert_eq!(find_reason("ses_n2"), "'-.5");
    assert_eq!(find_reason("ses_n3"), "'-1.");
    assert_eq!(find_reason("ses_n4"), "-12");
    assert_eq!(find_reason("ses_n5"), "-12.34");

    // Full cross-surface reconciliation for ses_f1 USD + EUR (raw SQLite vs stats vs session vs JSON export vs CSV export).
    let expected_total_in = 500u64 + 300u64;
    let expected_usd_cost = oracle_ceil_div_million(300, 3_000_000)
        + oracle_ceil_div_million(30, 15_000_000)
        + (oracle_ceil_div_million(500, 3_000_000) + oracle_ceil_div_million(50, 15_000_000)) * 2;
    let expected_eur_cost =
        oracle_ceil_div_million(300, 2_500_000) + oracle_ceil_div_million(30, 12_000_000);
    let raw = Connection::open(insights_db_path(repo.path())).unwrap();
    let sql_in: u64 = raw
        .query_row(
            "SELECT SUM(derived_total_input_tokens) FROM insights_token_measurements",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let sql_usd_cost: u64 = raw.query_row("SELECT SUM(estimated_total_cost_micros) FROM insights_cost_records WHERE currency='USD'", [], |r| r.get(0)).unwrap();
    let sql_eur_cost: u64 = raw.query_row("SELECT SUM(estimated_total_cost_micros) FROM insights_cost_records WHERE currency='EUR'", [], |r| r.get(0)).unwrap();
    assert_eq!(sql_in, expected_total_in);
    assert_eq!(sql_usd_cost, expected_usd_cost);
    assert_eq!(sql_eur_cost, expected_eur_cost);

    let sj: Value =
        serde_json::from_slice(&run_cli(repo.path(), &["stats", "--format", "json"]).stdout)
            .unwrap();
    assert_eq!(
        sj["token_measurements_by_evidence"][0]["derived_total_input_tokens"],
        expected_total_in
    );
    assert_eq!(
        sj["costs_by_currency"]["USD"]["pricing_estimate_total_micros"],
        expected_usd_cost
    );
    assert_eq!(
        sj["costs_by_currency"]["EUR"]["pricing_estimate_total_micros"],
        expected_eur_cost
    );

    let ej: Value = serde_json::from_str(&json_raw).unwrap();
    let f1_j = ej["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["session"]["session_id"] == "ses_f1")
        .unwrap();
    let json_in: u64 = f1_j["token_measurements"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["derived_total_input_tokens"].as_u64().unwrap())
        .sum();
    let json_usd_cost: u64 = ej["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["cost_records"].as_array().unwrap())
        .filter(|c| c["currency"] == "USD")
        .map(|c| c["estimated_total_cost_micros"].as_u64().unwrap())
        .sum();
    let json_eur_cost: u64 = ej["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["cost_records"].as_array().unwrap())
        .filter(|c| c["currency"] == "EUR")
        .map(|c| c["estimated_total_cost_micros"].as_u64().unwrap())
        .sum();
    assert_eq!(json_in, expected_total_in);
    assert_eq!(json_usd_cost, expected_usd_cost);
    assert_eq!(json_eur_cost, expected_eur_cost);

    // Deduplicated CSV input token total (unique (session_id, usage_sha256) rows) plus USD/EUR sums.
    let mut seen_tok = std::collections::BTreeSet::new();
    let csv_in: u64 = csv_rows[1..]
        .iter()
        .filter(|r| {
            matches!(
                r[15].as_str(),
                "insights_token_measurements" | "insights_token_and_cost"
            )
        })
        .filter(|r| seen_tok.insert((r[2].clone(), r[33].clone())))
        .filter_map(|r| r[22].parse::<u64>().ok())
        .sum();
    assert_eq!(csv_in, expected_total_in);
    let csv_usd_cost: u64 = csv_rows[1..]
        .iter()
        .filter(|r| r[24] == "USD")
        .filter_map(|r| r[25].parse::<u64>().ok())
        .sum();
    let csv_eur_cost: u64 = csv_rows[1..]
        .iter()
        .filter(|r| r[24] == "EUR")
        .filter_map(|r| r[25].parse::<u64>().ok())
        .sum();
    assert_eq!(csv_usd_cost, expected_usd_cost);
    assert_eq!(csv_eur_cost, expected_eur_cost);

    // Overwrite refusal without --force.
    assert!(
        !run_cli(
            repo.path(),
            &[
                "stats",
                "export",
                "--format",
                "csv",
                "-o",
                &exp_c.to_string_lossy()
            ]
        )
        .status
        .success()
    );
}
