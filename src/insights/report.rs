//! Read-only Efficiency Insights reporting, comparison, explanation, export,
//! and configuration management helpers (Phase 3).
//!
//! # Guarantees
//! - All reporting functions open `.engram/insights.db` with `SQLITE_OPEN_READ_ONLY`
//!   and NEVER create `.engram/`, create `insights.db`, or mutate database state.
//! - Unavailable measurements remain explicit `None` (`null` in JSON, empty cell in CSV),
//!   never fabricated as `0`.
//! - Primary operational aggregates include `completed` sessions only; `partial`,
//!   `incomplete`, `active`, `infrastructure_failure`, and `cancelled` sessions are
//!   counted separately and excluded with explicit counts.
//! - Nested Engram spans are never double-counted in overhead duration totals.
//! - Counterfactual comparisons reuse Phase 1/1.1 [`CounterfactualPair::evaluate`] verbatim.
//! - Exports never contain prompts, completions, source code, credentials, or raw paths.

use crate::empirical_live::budget::MicroDollars;
use crate::insights::comparison::{CounterfactualPair, PairEvaluationResult, SessionSnapshot};
use crate::insights::config::{
    DEFAULT_RETENTION_DAYS, InsightsConfig, MAX_RETENTION_DAYS, MIN_RETENTION_DAYS,
};
use crate::insights::evidence::EvidenceLevel;
use crate::insights::privacy::redact_diagnostic;
use crate::insights::schema::SessionStatus;
use crate::insights::store::{
    CURRENT_INSIGHTS_SCHEMA_VERSION, ENGRAM_MCP_CALL_SQL_PREDICATE, InsightsStoreError,
    PurgeFilesReport, StoredSessionSummary, insights_db_path, purge_insights_files,
    query_completed_effective_overhead_ms, query_session_effective_overhead_ms,
};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_yaml::Value as YamlValue;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use uuid::Uuid;

pub const STATS_REPORT_SCHEMA_VERSION: &str = "1.0.0";
pub const STATS_EXPORT_SCHEMA_VERSION: &str = "1.0.0";
pub const OFFLINE_INVOICE_TRUST_BOUNDARY: &str =
    "EXTERNALLY_ASSERTED_STRUCTURALLY_VALIDATED_OFFLINE";

/// Configuration status snapshot for `engram insights status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InsightsStatusReport {
    pub schema_version: String,
    pub tracking_enabled: bool,
    pub retention_days: u32,
    pub config_source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_diagnostic: Option<String>,
    pub database_available: bool,
    pub database_relative_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub database_size_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub db_schema_version: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub database_diagnostic: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enable_hint: Option<String>,
}

/// Latency statistics for directly observed runtime spans (never fabricated when empty).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OperationSummary {
    pub span_kind: String,
    pub count: u64,
    pub error_count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_hit_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_count: Option<u64>,
    pub evidence_level: EvidenceLevel,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_duration_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mean_duration_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub p50_duration_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub p95_duration_ms: Option<f64>,
}

/// Summed token buckets grouped strictly by one [`EvidenceLevel`].
/// Every optional field is `None` when zero rows at this level reported that bucket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenEvidenceGroup {
    pub evidence_level: EvidenceLevel,
    pub measurement_count: u64,
    pub uncached_input_tokens: Option<u64>,
    pub cache_read_input_tokens: Option<u64>,
    pub cache_write_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub provider_reported_total_input_tokens: Option<u64>,
    pub derived_total_input_tokens: Option<u64>,
    pub provider_reported_total_tokens: Option<u64>,
    pub context_retrieved_tokens: Option<u64>,
    pub context_excluded_tokens: Option<u64>,
}

/// Currency-isolated cost summary preserving estimate vs invoice-verified separation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrencyCostSummary {
    pub currency: String,
    pub pricing_estimate_count: u64,
    pub pricing_estimate_unavailable_count: u64,
    pub pricing_estimate_total_micros: Option<u64>,
    pub pricing_estimate_is_estimate: bool,
    pub invoice_verified_count: u64,
    pub invoice_verified_total_micros: Option<u64>,
    pub invoice_verified: bool,
    pub invoice_evidence_trust_boundary: String,
}

/// Session-status breakdown counts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCounts {
    pub total: u64,
    pub completed: u64,
    pub partial: u64,
    pub incomplete: u64,
    pub active: u64,
    pub infrastructure_failure: u64,
    pub cancelled: u64,
    pub dropped_events_total: u64,
}

/// Top-level `engram stats` summary report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatsSummaryReport {
    pub schema_version: String,
    pub tracking_enabled: bool,
    pub config_source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_diagnostic: Option<String>,
    pub database_available: bool,
    pub retention_days: u32,
    pub measurement_coverage: String,
    pub invoice_evidence_trust_boundary: String,
    pub sessions: SessionCounts,
    pub excluded_non_completed_sessions_from_aggregates: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_engram_overhead_ms: Option<f64>,
    pub engram_mcp_calls: Option<OperationSummary>,
    pub context_build_ops: Option<OperationSummary>,
    pub indexing_ops: Option<OperationSummary>,
    pub guard_validate_ops: Option<OperationSummary>,
    pub token_measurements_by_evidence: Vec<TokenEvidenceGroup>,
    pub costs_by_currency: BTreeMap<String, CurrencyCostSummary>,
    pub comparison_pair_count: Option<u64>,
    pub missing_telemetry_categories: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Persisted span row projected safely for session inspection and export.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpanSummary {
    pub span_id: String,
    pub parent_span_id: Option<String>,
    pub span_kind: String,
    pub tool_name: Option<String>,
    pub origin: String,
    pub status: String,
    pub error_code: Option<String>,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub duration_ms: Option<f64>,
    pub is_engram_overhead: bool,
    pub payload_bytes: Option<u64>,
    pub evidence_level: String,
    pub source_kind: String,
}

/// Persisted token measurement row projected safely without raw payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenMeasurementSummary {
    pub measurement_id: String,
    pub span_id: Option<String>,
    pub evidence_level: String,
    pub provider: Option<String>,
    pub model_id: Option<String>,
    pub response_id: Option<String>,
    pub tokenizer_id: Option<String>,
    pub tokenizer_version: Option<String>,
    pub tokenizer_is_exact: Option<bool>,
    pub uncached_input_tokens: Option<u64>,
    pub cache_read_input_tokens: Option<u64>,
    pub cache_write_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub provider_reported_total_input_tokens: Option<u64>,
    pub derived_total_input_tokens: Option<u64>,
    pub provider_reported_total_tokens: Option<u64>,
    pub context_retrieved_tokens: Option<u64>,
    pub context_excluded_tokens: Option<u64>,
    pub usage_sha256: String,
    pub measured_at: String,
}

/// Persisted cost row projected safely with explicit provenance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostRecordSummary {
    pub cost_id: String,
    pub measurement_id: Option<String>,
    pub currency: String,
    pub input_cost_micros: Option<u64>,
    pub cache_read_cost_micros: Option<u64>,
    pub cache_write_cost_micros: Option<u64>,
    pub output_cost_micros: Option<u64>,
    pub estimated_total_cost_micros: Option<u64>,
    pub estimated_unavailable_reason: Option<String>,
    pub cost_evidence: String,
    pub is_estimate: bool,
    pub invoice_verified: bool,
    pub input_usage_evidence_level: String,
    pub provider_billed_cost_micros: Option<u64>,
    pub billing_amount_trust_boundary: Option<String>,
    pub pricing_source: Option<String>,
    pub pricing_effective_date: Option<String>,
    pub usage_sha256: String,
    pub pricing_sha256: String,
    pub measured_at: String,
}

/// Detailed view returned by `engram stats session`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionDetailReport {
    pub schema_version: String,
    pub session: StoredSessionSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_engram_overhead_ms: Option<f64>,
    pub spans_total: u64,
    pub mcp_call_count: u64,
    pub spans_truncated: bool,
    pub spans: Vec<SpanSummary>,
    pub token_measurements: Vec<TokenMeasurementSummary>,
    pub cost_records: Vec<CostRecordSummary>,
}

/// Bounded session listing returned by `engram stats session --list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionListReport {
    pub schema_version: String,
    pub total_matching: u64,
    pub offset: usize,
    pub limit: usize,
    pub sessions: Vec<StoredSessionSummary>,
}

/// Export payload schema (`v1.0.0`) for `engram stats export --format json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatsExportBundle {
    pub schema_version: String,
    pub exported_at_utc: String,
    pub tracking_enabled: bool,
    pub retention_days: u32,
    pub total_matching_sessions: u64,
    pub offset: usize,
    pub limit: usize,
    pub sessions: Vec<SessionDetailReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_events: Option<Vec<crate::insights::agent::AgentTelemetryEvent>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_events_truncated: Option<bool>,
}

/// Output of `engram stats compare`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatsCompareReport {
    pub schema_version: String,
    pub pair_id: String,
    pub control_session_id: String,
    pub treatment_session_id: String,
    pub evidence_level_control: String,
    pub evidence_level_treatment: String,
    pub control_input_tokens: Option<u64>,
    pub treatment_input_tokens: Option<u64>,
    pub control_output_tokens: Option<u64>,
    pub treatment_output_tokens: Option<u64>,
    pub control_cache_read_tokens: Option<u64>,
    pub treatment_cache_read_tokens: Option<u64>,
    pub control_cache_write_tokens: Option<u64>,
    pub treatment_cache_write_tokens: Option<u64>,
    pub control_currency: Option<String>,
    pub treatment_currency: Option<String>,
    pub control_estimated_cost_micros: Option<u64>,
    pub treatment_estimated_cost_micros: Option<u64>,
    pub evaluation: PairEvaluationResult,
    pub disclaimer: String,
}

/// Entry returned by `engram stats explain`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetricExplanation {
    pub metric: String,
    pub meaning: String,
    pub source: String,
    pub evidence_level: String,
    pub classification: String,
    pub formula: String,
    pub limitations: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatsExplainReport {
    pub schema_version: String,
    pub billing_verification_note: String,
    pub lifecycle_distinctions: Vec<String>,
    pub metrics: Vec<MetricExplanation>,
}

/// Result of exporting stats to JSON or CSV.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportResult {
    pub schema_version: String,
    pub format: String,
    pub output_path: String,
    pub sessions_exported: usize,
    pub bytes_written: u64,
}

pub(crate) fn open_readonly(root: &Path) -> Result<Option<Connection>, InsightsStoreError> {
    let db_path = insights_db_path(root);
    if !db_path.is_file() {
        return Ok(None);
    }
    let conn = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let check: String = conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
    if check != "ok" {
        return Err(InsightsStoreError::CorruptedDatabase(redact_diagnostic(
            &check,
        )));
    }
    let has_mig: bool = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'insights_schema_migrations'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .map(|c| c > 0)?;
    if has_mig {
        let max_ver: u32 = conn.query_row(
            "SELECT COALESCE(MAX(version), 0) FROM insights_schema_migrations",
            [],
            |r| r.get(0),
        )?;
        if max_ver > CURRENT_INSIGHTS_SCHEMA_VERSION {
            return Err(InsightsStoreError::IncompatibleSchema {
                found: max_ver,
                supported: CURRENT_INSIGHTS_SCHEMA_VERSION,
            });
        }
    }
    Ok(Some(conn))
}

fn u64_from_i64(v: i64, field: &str) -> Result<u64, InsightsStoreError> {
    u64::try_from(v).map_err(|_| {
        InsightsStoreError::CorruptedDatabase(format!("Negative value ({v}) in {field}"))
    })
}

fn parse_ev(s: &str) -> Result<EvidenceLevel, InsightsStoreError> {
    match s {
        "PROVIDER_VERIFIED" => Ok(EvidenceLevel::ProviderVerified),
        "RUNTIME_MEASURED" => Ok(EvidenceLevel::RuntimeMeasured),
        "LOCALLY_TOKENIZED" => Ok(EvidenceLevel::LocallyTokenized),
        "COUNTERFACTUAL_BENCHMARK" => Ok(EvidenceLevel::CounterfactualBenchmark),
        other => Err(InsightsStoreError::CorruptedDatabase(format!(
            "Unknown evidence_level '{other}'"
        ))),
    }
}

fn is_valid_lower_sha256_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn validate_status_filter(
    status_filter: Option<&str>,
) -> Result<(), InsightsStoreError> {
    if let Some(st) = status_filter
        && !matches!(
            st,
            "all"
                | "completed"
                | "partial"
                | "incomplete"
                | "active"
                | "infrastructure_failure"
                | "cancelled"
        )
    {
        return Err(InsightsStoreError::Validation(format!(
            "Invalid --status filter '{st}'"
        )));
    }
    Ok(())
}

fn add_opt_u64(
    acc: &mut Option<u64>,
    val: Option<u64>,
    field: &str,
) -> Result<(), InsightsStoreError> {
    if let Some(v) = val {
        let next = acc.unwrap_or(0).checked_add(v).ok_or_else(|| {
            InsightsStoreError::CorruptedDatabase(format!("Integer overflow summing {field}"))
        })?;
        *acc = Some(next);
    }
    Ok(())
}

const COST_RECORD_SELECT_COLS: &str = "c.cost_id, c.session_id, c.measurement_id, c.currency,
                c.input_cost_micros, c.cache_read_cost_micros, c.cache_write_cost_micros,
                c.output_cost_micros, c.estimated_total_cost_micros,
                c.estimated_unavailable_reason, c.cost_evidence, c.is_estimate,
                c.invoice_verified, c.input_usage_evidence_level,
                c.provider_reported_cost_micros, c.provider_billed_cost_micros,
                c.pricing_snapshot_json, c.usage_sha256, c.pricing_sha256,
                c.invoice_evidence_json, c.measured_at";

struct RawCostRow {
    cost_id: String,
    session_id: String,
    measurement_id: Option<String>,
    currency: String,
    input_cost_micros: Option<i64>,
    cache_read_cost_micros: Option<i64>,
    cache_write_cost_micros: Option<i64>,
    output_cost_micros: Option<i64>,
    estimated_total_cost_micros: Option<i64>,
    estimated_unavailable_reason: Option<String>,
    cost_evidence: String,
    is_estimate: i64,
    invoice_verified: i64,
    input_usage_evidence_level: String,
    provider_reported_cost_micros: Option<i64>,
    provider_billed_cost_micros: Option<i64>,
    pricing_snapshot_json: String,
    usage_sha256: String,
    pricing_sha256: String,
    invoice_evidence_json: Option<String>,
    measured_at: String,
}

fn read_raw_cost_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RawCostRow> {
    Ok(RawCostRow {
        cost_id: r.get(0)?,
        session_id: r.get(1)?,
        measurement_id: r.get(2)?,
        currency: r.get(3)?,
        input_cost_micros: r.get(4)?,
        cache_read_cost_micros: r.get(5)?,
        cache_write_cost_micros: r.get(6)?,
        output_cost_micros: r.get(7)?,
        estimated_total_cost_micros: r.get(8)?,
        estimated_unavailable_reason: r.get(9)?,
        cost_evidence: r.get(10)?,
        is_estimate: r.get(11)?,
        invoice_verified: r.get(12)?,
        input_usage_evidence_level: r.get(13)?,
        provider_reported_cost_micros: r.get(14)?,
        provider_billed_cost_micros: r.get(15)?,
        pricing_snapshot_json: r.get(16)?,
        usage_sha256: r.get(17)?,
        pricing_sha256: r.get(18)?,
        invoice_evidence_json: r.get(19)?,
        measured_at: r.get(20)?,
    })
}

/// Shared strict validator & safe projector for BOTH linked and orphan cost rows,
/// called identically by summary, session detail, compare, and export paths.
fn validate_and_project_cost_row(
    conn: &Connection,
    row: RawCostRow,
    seen_invoice_bindings: &mut BTreeSet<(String, String, String)>,
) -> Result<CostRecordSummary, InsightsStoreError> {
    let cost_id = row.cost_id;
    let session_id = row.session_id;
    if row.cost_evidence != "PRICING_TABLE_ESTIMATE"
        || row.is_estimate != 1
        || row.invoice_verified != 0
    {
        return Err(InsightsStoreError::CorruptedDatabase(format!(
            "Stored cost record '{cost_id}' has invalid estimate/invoice_verified provenance flags"
        )));
    }
    if row.provider_reported_cost_micros.is_some() {
        return Err(InsightsStoreError::CorruptedDatabase(format!(
            "Stored cost record '{cost_id}' contains provider_reported_cost_micros without provenance columns"
        )));
    }
    if !is_valid_lower_sha256_hex(&row.usage_sha256)
        || !is_valid_lower_sha256_hex(&row.pricing_sha256)
    {
        return Err(InsightsStoreError::CorruptedDatabase(format!(
            "Stored cost record '{cost_id}' has invalid lowercase SHA-256 hex digest"
        )));
    }
    DateTime::parse_from_rfc3339(&row.measured_at).map_err(|e| {
        InsightsStoreError::CorruptedDatabase(format!(
            "Stored cost record '{cost_id}' has invalid RFC-3339 measured_at: {e}"
        ))
    })?;
    let input_ev = parse_ev(&row.input_usage_evidence_level)?;

    let pricing: crate::insights::schema::PricingSnapshot =
        serde_json::from_str(&row.pricing_snapshot_json).map_err(|e| {
            InsightsStoreError::CorruptedDatabase(format!(
                "Invalid pricing_snapshot_json in cost record '{cost_id}': {e}"
            ))
        })?;
    pricing.validate().map_err(|e| {
        InsightsStoreError::CorruptedDatabase(format!(
            "Invalid pricing_snapshot in cost record '{cost_id}': {e}"
        ))
    })?;
    if pricing.currency != row.currency {
        return Err(InsightsStoreError::CorruptedDatabase(format!(
            "Cost record '{cost_id}' currency ({}) does not match pricing snapshot currency ({})",
            row.currency, pricing.currency
        )));
    }
    if crate::insights::schema::canonical_pricing_sha256(&pricing) != row.pricing_sha256 {
        return Err(InsightsStoreError::CorruptedDatabase(format!(
            "Cost record '{cost_id}' pricing_sha256 mismatch"
        )));
    }

    let in_m = row
        .input_cost_micros
        .map(|v| u64_from_i64(v, "input_cost_micros"))
        .transpose()?;
    let cr_m = row
        .cache_read_cost_micros
        .map(|v| u64_from_i64(v, "cache_read_cost_micros"))
        .transpose()?;
    let cw_m = row
        .cache_write_cost_micros
        .map(|v| u64_from_i64(v, "cache_write_cost_micros"))
        .transpose()?;
    let out_m = row
        .output_cost_micros
        .map(|v| u64_from_i64(v, "output_cost_micros"))
        .transpose()?;
    let est_m = row
        .estimated_total_cost_micros
        .map(|v| u64_from_i64(v, "estimated_total_cost_micros"))
        .transpose()?;

    match row.measurement_id {
        Some(ref mid) => {
            let linked_ses: Option<(String, String)> = conn
                .query_row(
                    "SELECT session_id, usage_sha256 FROM insights_token_measurements WHERE measurement_id = ?1",
                    params![mid],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            match linked_ses {
                Some((m_ses, m_sha)) if m_ses == session_id && m_sha == row.usage_sha256 => {}
                _ => {
                    return Err(InsightsStoreError::CorruptedDatabase(format!(
                        "Cost record '{cost_id}' measurement_id '{mid}' does not match session '{session_id}' or usage_sha256"
                    )));
                }
            }
            let usage =
                crate::insights::store::InsightsStore::open_readonly_load_usage_for_compare(
                    conn, mid,
                )?;
            if input_ev != usage.evidence_level {
                return Err(InsightsStoreError::CorruptedDatabase(format!(
                    "Cost record '{cost_id}' input_usage_evidence_level ({}) does not match measurement '{mid}' ({})",
                    input_ev.as_str(),
                    usage.evidence_level.as_str()
                )));
            }
            let _ = crate::insights::store::InsightsStore::open_readonly_load_cost_for_compare(
                conn, &cost_id, &usage,
            )?;
        }
        None => {
            // Orphan row: enforce token-eligible evidence level, mandatory input/output cost
            // bucket contract when total is available, and non-empty unavailable reason when NULL.
            if !matches!(
                input_ev,
                EvidenceLevel::ProviderVerified | EvidenceLevel::LocallyTokenized
            ) {
                return Err(InsightsStoreError::CorruptedDatabase(format!(
                    "Orphan cost record '{cost_id}' has non-token input_usage_evidence_level '{}'",
                    input_ev.as_str()
                )));
            }
            match est_m {
                Some(est) => {
                    if row.estimated_unavailable_reason.is_some() {
                        return Err(InsightsStoreError::CorruptedDatabase(format!(
                            "Orphan cost record '{cost_id}' has both estimated_total_cost_micros and estimated_unavailable_reason"
                        )));
                    }
                    if in_m.is_none() || out_m.is_none() {
                        return Err(InsightsStoreError::CorruptedDatabase(format!(
                            "Orphan cost record '{cost_id}' has estimated_total_cost_micros ({est}) without both input_cost_micros and output_cost_micros"
                        )));
                    }
                    let mut sum: Option<u64> = None;
                    for (b, label) in [
                        (in_m, "input_cost_micros"),
                        (cr_m, "cache_read_cost_micros"),
                        (cw_m, "cache_write_cost_micros"),
                        (out_m, "output_cost_micros"),
                    ] {
                        add_opt_u64(&mut sum, b, label)?;
                    }
                    if sum != Some(est) {
                        return Err(InsightsStoreError::CorruptedDatabase(format!(
                            "Orphan cost record '{cost_id}' estimated_total_cost_micros ({est}) does not match bucket sum ({sum:?})"
                        )));
                    }
                }
                None => {
                    let has_reason = row
                        .estimated_unavailable_reason
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty());
                    if !has_reason {
                        return Err(InsightsStoreError::CorruptedDatabase(format!(
                            "Orphan cost record '{cost_id}' lacks estimated_unavailable_reason when estimated_total_cost_micros is NULL"
                        )));
                    }
                }
            }
        }
    }

    // Bidirectional & structural invoice evidence validation (cross-session replay rejected).
    let validated_billed_micros: Option<u64> = match (
        row.provider_billed_cost_micros,
        row.invoice_evidence_json,
    ) {
        (None, None) => None,
        (Some(_), None) => {
            return Err(InsightsStoreError::CorruptedDatabase(format!(
                "Stored cost record '{cost_id}' has provider_billed_cost_micros without invoice_evidence_json"
            )));
        }
        (None, Some(_)) => {
            return Err(InsightsStoreError::CorruptedDatabase(format!(
                "Stored cost record '{cost_id}' has invoice_evidence_json without provider_billed_cost_micros"
            )));
        }
        (Some(b_i64), Some(inv_j)) => {
            let billed_u64 = u64_from_i64(b_i64, "provider_billed_cost_micros")?;
            if inv_j.trim().is_empty() {
                return Err(InsightsStoreError::CorruptedDatabase(format!(
                    "Stored cost record '{cost_id}' has empty invoice_evidence_json"
                )));
            }
            let ev: crate::insights::schema::InvoiceVerificationEvidence =
                serde_json::from_str(&inv_j).map_err(|e| {
                    InsightsStoreError::CorruptedDatabase(format!(
                        "Invalid invoice_evidence_json in cost record '{cost_id}': {e}"
                    ))
                })?;
            ev.validate().map_err(|e| {
                InsightsStoreError::CorruptedDatabase(format!(
                    "Invalid invoice_evidence in cost record '{cost_id}': {e}"
                ))
            })?;
            if !is_valid_lower_sha256_hex(&ev.document_sha256)
                || ev.provider != pricing.provider
                || ev.billed_amount_micros.0 != billed_u64
                || ev.usage_sha256 != row.usage_sha256
                || ev.pricing_sha256 != row.pricing_sha256
            {
                return Err(InsightsStoreError::CorruptedDatabase(format!(
                    "Stored cost record '{cost_id}' invoice_evidence does not match provider, amount, document digest, usage_sha256, or pricing_sha256"
                )));
            }
            let dup_key = (
                ev.provider.as_str().trim().to_ascii_lowercase(),
                ev.invoice_id.trim().to_ascii_lowercase(),
                row.usage_sha256.clone(),
            );
            if !seen_invoice_bindings.insert(dup_key) {
                return Err(InsightsStoreError::CorruptedDatabase(format!(
                    "Duplicate invoice evidence binding detected for invoice '{}' and usage_sha256 '{}'",
                    ev.invoice_id, row.usage_sha256
                )));
            }
            Some(billed_u64)
        }
    };

    let billing_amount_trust_boundary =
        validated_billed_micros.map(|_| OFFLINE_INVOICE_TRUST_BOUNDARY.to_string());
    Ok(CostRecordSummary {
        cost_id,
        measurement_id: row.measurement_id,
        currency: row.currency,
        input_cost_micros: in_m,
        cache_read_cost_micros: cr_m,
        cache_write_cost_micros: cw_m,
        output_cost_micros: out_m,
        estimated_total_cost_micros: est_m,
        estimated_unavailable_reason: row
            .estimated_unavailable_reason
            .as_deref()
            .map(redact_diagnostic),
        cost_evidence: row.cost_evidence,
        is_estimate: true,
        invoice_verified: false,
        input_usage_evidence_level: input_ev.as_str().to_string(),
        provider_billed_cost_micros: validated_billed_micros,
        billing_amount_trust_boundary,
        pricing_source: Some(redact_diagnostic(&pricing.source)),
        pricing_effective_date: Some(pricing.effective_date),
        usage_sha256: row.usage_sha256,
        pricing_sha256: row.pricing_sha256,
        measured_at: row.measured_at,
    })
}

fn percentile_sorted(sorted: &[f64], p: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let idx = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted.get(idx.min(sorted.len() - 1)).copied()
}

fn standard_missing_categories(
    has_provider_verified_tokens: bool,
    has_invoice_verified: bool,
    has_pairs: bool,
) -> Vec<String> {
    let mut missing = Vec::new();
    if !has_provider_verified_tokens {
        missing.push("provider_verified_tokens".to_string());
    }
    missing.push("conversation_turns".to_string());
    missing.push("logical_model_requests".to_string());
    missing.push("network_attempts_and_retries".to_string());
    missing.push("model_round_trips".to_string());
    missing.push("external_agent_tool_calls".to_string());
    if !has_invoice_verified {
        missing.push("invoice_verified_billing".to_string());
    }
    if !has_pairs {
        missing.push("counterfactual_baseline_pairs".to_string());
    }
    missing
}

/// Inspect effective configuration and DB presence without creating or modifying anything.
pub fn insights_status(root: &Path) -> InsightsStatusReport {
    let res = InsightsConfig::load(root);
    let db_path = insights_db_path(root);
    let db_exists = db_path.is_file();
    let db_size = if db_exists {
        fs::metadata(&db_path).ok().map(|m| m.len())
    } else {
        None
    };
    let mut database_diagnostic: Option<String> = None;
    let db_schema_version = if db_exists {
        match open_readonly(root) {
            Ok(Some(conn)) => conn
                .query_row(
                    "SELECT COALESCE(MAX(version), 0) FROM insights_schema_migrations",
                    [],
                    |r| r.get::<_, u32>(0),
                )
                .ok(),
            Ok(None) => None,
            Err(e) => {
                database_diagnostic = Some(redact_diagnostic(&e.to_string()));
                None
            }
        }
    } else {
        None
    };
    let enable_hint = if !res.config.enabled {
        Some("Run `engram insights enable` or set `insights.enabled: true` in `.engram/config.yaml`.".to_string())
    } else {
        None
    };
    InsightsStatusReport {
        schema_version: STATS_REPORT_SCHEMA_VERSION.to_string(),
        tracking_enabled: res.config.enabled,
        retention_days: res.config.retention_days,
        config_source: res.source.to_string(),
        config_diagnostic: res.diagnostic,
        database_available: db_exists,
        database_relative_path: ".engram/insights.db".to_string(),
        database_size_bytes: db_size,
        db_schema_version,
        database_diagnostic,
        enable_hint,
    }
}

fn build_operation_summary(
    conn: &Connection,
    span_kind: &str,
    since: Option<&str>,
) -> Result<Option<OperationSummary>, InsightsStoreError> {
    let kind_predicate = if span_kind == "mcp_call" {
        "sp.span_kind = 'mcp_call' AND sp.origin = 'engram_mcp'".to_string()
    } else {
        "sp.span_kind = ?1".to_string()
    };
    let since_dt = match since {
        Some(s_ts) => Some(
            DateTime::parse_from_rfc3339(s_ts)
                .map_err(|e| {
                    InsightsStoreError::Validation(format!(
                        "Invalid RFC-3339 --since timestamp: {e}"
                    ))
                })?
                .with_timezone(&Utc),
        ),
        None => None,
    };
    let sql = format!(
        "SELECT sp.status, sp.duration_ms, sp.metadata_json, s.started_at, s.session_id
         FROM insights_spans sp
         JOIN insights_sessions s ON s.session_id = sp.session_id
         WHERE s.status = 'completed' AND {kind_predicate}"
    );
    let mut rows_data: Vec<(String, Option<f64>, Option<String>)> = Vec::new();
    let mut stmt = conn.prepare(&sql)?;
    let bind_vals: Vec<rusqlite::types::Value> = if span_kind == "mcp_call" {
        Vec::new()
    } else {
        vec![rusqlite::types::Value::Text(span_kind.to_string())]
    };
    let raw_iter = stmt.query_map(rusqlite::params_from_iter(bind_vals), |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<f64>>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
        ))
    })?;
    for row in raw_iter {
        let (st, dur, meta_opt, started_at, sid) = row?;
        if let Some(sdt) = since_dt {
            let st_dt = DateTime::parse_from_rfc3339(&started_at)
                .map_err(|e| {
                    InsightsStoreError::CorruptedDatabase(format!(
                        "Invalid RFC-3339 started_at on session '{sid}': {e}"
                    ))
                })?
                .with_timezone(&Utc);
            if st_dt < sdt {
                continue;
            }
        }
        rows_data.push((st, dur, meta_opt));
    }
    if rows_data.is_empty() {
        return Ok(None);
    }
    let count = rows_data.len() as u64;
    let mut error_count = 0u64;
    let mut cache_hits = 0u64;
    let mut blocked_count = 0u64;
    let mut durations: Vec<f64> = Vec::new();
    for (st, dur, meta_opt) in rows_data {
        if st == "error" {
            error_count += 1;
        }
        if let Some(d) = dur
            && d.is_finite()
            && d >= 0.0
        {
            durations.push(d);
        }
        if let Some(meta_s) = meta_opt
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(&meta_s)
        {
            if v.get("cache_hit").and_then(|b| b.as_bool()) == Some(true) {
                cache_hits += 1;
            }
            if v.get("blocked").and_then(|b| b.as_bool()) == Some(true) {
                blocked_count += 1;
            }
        }
    }
    durations.sort_by(|a, b| a.total_cmp(b));
    let total_duration_ms = if durations.is_empty() {
        None
    } else {
        Some(durations.iter().sum())
    };
    let mean_duration_ms = total_duration_ms.map(|t| t / durations.len() as f64);
    Ok(Some(OperationSummary {
        span_kind: span_kind.to_string(),
        count,
        error_count,
        cache_hit_count: if span_kind == "context_build" {
            Some(cache_hits)
        } else {
            None
        },
        blocked_count: if span_kind == "guard_validate" {
            Some(blocked_count)
        } else {
            None
        },
        evidence_level: EvidenceLevel::RuntimeMeasured,
        total_duration_ms,
        mean_duration_ms,
        p50_duration_ms: percentile_sorted(&durations, 0.50),
        p95_duration_ms: percentile_sorted(&durations, 0.95),
    }))
}

pub(crate) fn validate_optional_rfc3339(
    since: Option<&str>,
) -> Result<Option<String>, InsightsStoreError> {
    match since {
        None => Ok(None),
        Some(s) => {
            let dt = DateTime::parse_from_rfc3339(s).map_err(|e| {
                InsightsStoreError::Validation(format!("Invalid RFC-3339 --since timestamp: {e}"))
            })?;
            Ok(Some(dt.with_timezone(&Utc).to_rfc3339()))
        }
    }
}

/// Produce a strictly read-only summary report for `engram stats`.
pub fn build_stats_summary(
    root: &Path,
    since: Option<&str>,
) -> Result<StatsSummaryReport, InsightsStoreError> {
    let since_norm = validate_optional_rfc3339(since)?;
    let cfg = InsightsConfig::load(root);
    let Some(conn) = open_readonly(root)? else {
        let note = if cfg.config.enabled {
            "Tracking is enabled, but no local database exists yet (.engram/insights.db). Run an Engram command (e.g. `engram context` or `engram mcp`) to record data."
        } else {
            "Tracking is disabled by default and no local database exists. No historical metrics were collected. Run `engram insights enable` to opt in."
        };
        return Ok(StatsSummaryReport {
            schema_version: STATS_REPORT_SCHEMA_VERSION.to_string(),
            tracking_enabled: cfg.config.enabled,
            config_source: cfg.source.to_string(),
            config_diagnostic: cfg.diagnostic,
            database_available: false,
            retention_days: cfg.config.retention_days,
            measurement_coverage: "NO_DATABASE".to_string(),
            invoice_evidence_trust_boundary: "NONE".to_string(),
            sessions: SessionCounts::default(),
            excluded_non_completed_sessions_from_aggregates: 0,
            effective_engram_overhead_ms: None,
            engram_mcp_calls: None,
            context_build_ops: None,
            indexing_ops: None,
            guard_validate_ops: None,
            token_measurements_by_evidence: Vec::new(),
            costs_by_currency: BTreeMap::new(),
            comparison_pair_count: None,
            missing_telemetry_categories: standard_missing_categories(false, false, false),
            note: Some(note.to_string()),
        });
    };

    // Session status counts (all matching sessions; UTC-instant comparison for `--since`).
    let since_dt = match since_norm.as_deref() {
        Some(s_ts) => Some(
            DateTime::parse_from_rfc3339(s_ts)
                .map_err(|e| {
                    InsightsStoreError::Validation(format!(
                        "Invalid RFC-3339 --since timestamp: {e}"
                    ))
                })?
                .with_timezone(&Utc),
        ),
        None => None,
    };
    let mut sessions = SessionCounts::default();
    let mut session_rows: Vec<(String, i64)> = Vec::new();
    let mut stmt = conn.prepare(
        "SELECT status, dropped_events_count, started_at, session_id FROM insights_sessions",
    )?;
    let iter = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    })?;
    for row in iter {
        let (st, dropped, started_at, sid) = row?;
        if let Some(sdt) = since_dt {
            let st_dt = DateTime::parse_from_rfc3339(&started_at)
                .map_err(|e| {
                    InsightsStoreError::CorruptedDatabase(format!(
                        "Invalid RFC-3339 started_at on session '{sid}': {e}"
                    ))
                })?
                .with_timezone(&Utc);
            if st_dt < sdt {
                continue;
            }
        }
        session_rows.push((st, dropped));
    }
    for (st, dropped_i64) in session_rows {
        sessions.total += 1;
        sessions.dropped_events_total = sessions
            .dropped_events_total
            .checked_add(u64_from_i64(dropped_i64, "dropped_events_count")?)
            .ok_or_else(|| {
                InsightsStoreError::CorruptedDatabase(
                    "Integer overflow summing dropped_events_count".into(),
                )
            })?;
        match st.as_str() {
            "completed" => sessions.completed += 1,
            "partial" => sessions.partial += 1,
            "incomplete" => sessions.incomplete += 1,
            "active" => sessions.active += 1,
            "infrastructure_failure" => sessions.infrastructure_failure += 1,
            "cancelled" => sessions.cancelled += 1,
            other => {
                return Err(InsightsStoreError::CorruptedDatabase(format!(
                    "Unknown session status '{other}' in insights_sessions"
                )));
            }
        }
    }
    let excluded = sessions.total.saturating_sub(sessions.completed);

    // Arbitrary-depth, cycle-safe, delimiter-free overhead walk across completed sessions only.
    let overhead_ms = query_completed_effective_overhead_ms(&conn, since_norm.as_deref())?;

    let engram_mcp_calls = build_operation_summary(&conn, "mcp_call", since_norm.as_deref())?;
    let context_build_ops = build_operation_summary(&conn, "context_build", since_norm.as_deref())?;
    let indexing_ops = build_operation_summary(&conn, "index", since_norm.as_deref())?;
    let guard_validate_ops =
        build_operation_summary(&conn, "guard_validate", since_norm.as_deref())?;

    // Token measurements grouped strictly by evidence_level (completed sessions only).
    let mut groups: BTreeMap<String, TokenEvidenceGroup> = BTreeMap::new();
    type RawTokenAggRow = (
        String,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Option<i64>,
    );
    let mut tok_rows: Vec<RawTokenAggRow> = Vec::new();
    if let Some(sdt) = since_dt {
        let mut stmt = conn.prepare(
            "SELECT t.evidence_level, t.uncached_input_tokens, t.cache_read_input_tokens,
                    t.cache_write_input_tokens, t.output_tokens,
                    t.provider_reported_total_input_tokens, t.derived_total_input_tokens,
                    t.provider_reported_total_tokens, t.context_retrieved_tokens,
                    t.context_excluded_tokens, s.started_at, s.session_id
             FROM insights_token_measurements t
             JOIN insights_sessions s ON s.session_id = t.session_id
             WHERE s.status = 'completed'",
        )?;
        let iter = stmt.query_map([], |r| {
            Ok((
                (
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<i64>>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                    r.get::<_, Option<i64>>(5)?,
                    r.get::<_, Option<i64>>(6)?,
                    r.get::<_, Option<i64>>(7)?,
                    r.get::<_, Option<i64>>(8)?,
                    r.get::<_, Option<i64>>(9)?,
                ),
                r.get::<_, String>(10)?,
                r.get::<_, String>(11)?,
            ))
        })?;
        for row in iter {
            let (raw, started_at, sid) = row?;
            let st_dt = DateTime::parse_from_rfc3339(&started_at)
                .map_err(|e| {
                    InsightsStoreError::CorruptedDatabase(format!(
                        "Invalid RFC-3339 started_at on session '{sid}': {e}"
                    ))
                })?
                .with_timezone(&Utc);
            if st_dt >= sdt {
                tok_rows.push(raw);
            }
        }
    } else {
        let mut stmt = conn.prepare(
            "SELECT t.evidence_level, t.uncached_input_tokens, t.cache_read_input_tokens,
                    t.cache_write_input_tokens, t.output_tokens,
                    t.provider_reported_total_input_tokens, t.derived_total_input_tokens,
                    t.provider_reported_total_tokens, t.context_retrieved_tokens,
                    t.context_excluded_tokens
             FROM insights_token_measurements t
             JOIN insights_sessions s ON s.session_id = t.session_id
             WHERE s.status = 'completed'",
        )?;
        let iter = stmt.query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
                r.get(9)?,
            ))
        })?;
        for row in iter {
            tok_rows.push(row?);
        }
    }
    let mut has_provider_verified_tokens = false;
    for row in tok_rows {
        let ev = parse_ev(&row.0)?;
        if ev == EvidenceLevel::ProviderVerified {
            has_provider_verified_tokens = true;
        }
        let g = groups.entry(row.0.clone()).or_insert(TokenEvidenceGroup {
            evidence_level: ev,
            measurement_count: 0,
            uncached_input_tokens: None,
            cache_read_input_tokens: None,
            cache_write_input_tokens: None,
            output_tokens: None,
            provider_reported_total_input_tokens: None,
            derived_total_input_tokens: None,
            provider_reported_total_tokens: None,
            context_retrieved_tokens: None,
            context_excluded_tokens: None,
        });
        g.measurement_count += 1;
        add_opt_u64(
            &mut g.uncached_input_tokens,
            row.1
                .map(|v| u64_from_i64(v, "uncached_input_tokens"))
                .transpose()?,
            "uncached_input_tokens",
        )?;
        add_opt_u64(
            &mut g.cache_read_input_tokens,
            row.2
                .map(|v| u64_from_i64(v, "cache_read_input_tokens"))
                .transpose()?,
            "cache_read_input_tokens",
        )?;
        add_opt_u64(
            &mut g.cache_write_input_tokens,
            row.3
                .map(|v| u64_from_i64(v, "cache_write_input_tokens"))
                .transpose()?,
            "cache_write_input_tokens",
        )?;
        add_opt_u64(
            &mut g.output_tokens,
            row.4
                .map(|v| u64_from_i64(v, "output_tokens"))
                .transpose()?,
            "output_tokens",
        )?;
        add_opt_u64(
            &mut g.provider_reported_total_input_tokens,
            row.5
                .map(|v| u64_from_i64(v, "provider_reported_total_input_tokens"))
                .transpose()?,
            "provider_reported_total_input_tokens",
        )?;
        add_opt_u64(
            &mut g.derived_total_input_tokens,
            row.6
                .map(|v| u64_from_i64(v, "derived_total_input_tokens"))
                .transpose()?,
            "derived_total_input_tokens",
        )?;
        add_opt_u64(
            &mut g.provider_reported_total_tokens,
            row.7
                .map(|v| u64_from_i64(v, "provider_reported_total_tokens"))
                .transpose()?,
            "provider_reported_total_tokens",
        )?;
        add_opt_u64(
            &mut g.context_retrieved_tokens,
            row.8
                .map(|v| u64_from_i64(v, "context_retrieved_tokens"))
                .transpose()?,
            "context_retrieved_tokens",
        )?;
        add_opt_u64(
            &mut g.context_excluded_tokens,
            row.9
                .map(|v| u64_from_i64(v, "context_excluded_tokens"))
                .transpose()?,
            "context_excluded_tokens",
        )?;
    }

    // Cost records grouped by currency (completed sessions only; full bidirectional provenance
    // and structural invoice validation for both linked and orphan rows; estimates strictly
    // separated from externally asserted invoices).
    let mut costs_by_currency: BTreeMap<String, CurrencyCostSummary> = BTreeMap::new();
    let cost_sql_base = format!(
        "SELECT {COST_RECORD_SELECT_COLS}
         FROM insights_cost_records c
         JOIN insights_sessions s ON s.session_id = c.session_id
         WHERE s.status = 'completed'"
    );
    let cost_sql_with_ts = format!(
        "SELECT {COST_RECORD_SELECT_COLS}, s.started_at AS __s_started_at, s.session_id AS __s_session_id
         FROM insights_cost_records c
         JOIN insights_sessions s ON s.session_id = c.session_id
         WHERE s.status = 'completed'"
    );
    let mut cost_rows: Vec<RawCostRow> = Vec::new();
    if let Some(sdt) = since_dt {
        let mut stmt = conn.prepare(&cost_sql_with_ts)?;
        let iter = stmt.query_map([], |r| {
            Ok((
                read_raw_cost_row(r)?,
                r.get::<_, String>("__s_started_at")?,
                r.get::<_, String>("__s_session_id")?,
            ))
        })?;
        for row in iter {
            let (raw, started_at, sid) = row?;
            let st_dt = DateTime::parse_from_rfc3339(&started_at)
                .map_err(|e| {
                    InsightsStoreError::CorruptedDatabase(format!(
                        "Invalid RFC-3339 started_at on session '{sid}': {e}"
                    ))
                })?
                .with_timezone(&Utc);
            if st_dt >= sdt {
                cost_rows.push(raw);
            }
        }
    } else {
        let mut stmt = conn.prepare(&cost_sql_base)?;
        let iter = stmt.query_map([], read_raw_cost_row)?;
        for row in iter {
            cost_rows.push(row?);
        }
    }
    let mut seen_invoice_bindings: BTreeSet<(String, String, String)> = BTreeSet::new();
    let mut has_invoice_verified = false;
    for raw_row in cost_rows {
        let cost = validate_and_project_cost_row(&conn, raw_row, &mut seen_invoice_bindings)?;
        let entry = costs_by_currency
            .entry(cost.currency.clone())
            .or_insert(CurrencyCostSummary {
                currency: cost.currency,
                pricing_estimate_count: 0,
                pricing_estimate_unavailable_count: 0,
                pricing_estimate_total_micros: None,
                pricing_estimate_is_estimate: true,
                invoice_verified_count: 0,
                invoice_verified_total_micros: None,
                invoice_verified: false,
                invoice_evidence_trust_boundary: "NONE".to_string(),
            });
        match cost.estimated_total_cost_micros {
            Some(v) => {
                entry.pricing_estimate_count += 1;
                add_opt_u64(
                    &mut entry.pricing_estimate_total_micros,
                    Some(v),
                    "estimated_total_cost_micros",
                )?;
            }
            None => entry.pricing_estimate_unavailable_count += 1,
        }
        if let Some(b) = cost.provider_billed_cost_micros {
            has_invoice_verified = true;
            entry.invoice_verified_count += 1;
            entry.invoice_verified = true;
            entry.invoice_evidence_trust_boundary = OFFLINE_INVOICE_TRUST_BOUNDARY.to_string();
            add_opt_u64(
                &mut entry.invoice_verified_total_micros,
                Some(b),
                "provider_billed_cost_micros",
            )?;
        }
    }

    let pair_count: u64 = if let Some(sdt) = since_dt {
        let mut stmt = conn.prepare("SELECT pair_id, created_at FROM insights_comparison_pairs")?;
        let mut cnt = 0u64;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (pid, created_at) = row?;
            let dt = DateTime::parse_from_rfc3339(&created_at)
                .map_err(|e| {
                    InsightsStoreError::CorruptedDatabase(format!(
                        "Invalid RFC-3339 created_at on pair '{pid}': {e}"
                    ))
                })?
                .with_timezone(&Utc);
            if dt >= sdt {
                cnt += 1;
            }
        }
        cnt
    } else {
        conn.query_row("SELECT COUNT(*) FROM insights_comparison_pairs", [], |r| {
            r.get::<_, i64>(0)
        })
        .map(|c| c.max(0) as u64)?
    };

    let coverage = if sessions.total == 0 {
        "EMPTY_DATABASE"
    } else if has_provider_verified_tokens && has_invoice_verified {
        "PROVIDER_TOKENS_AND_EXTERNALLY_ASSERTED_INVOICE"
    } else if has_invoice_verified {
        "EXTERNALLY_ASSERTED_INVOICE_NO_PROVIDER_TOKENS"
    } else if has_provider_verified_tokens {
        "PROVIDER_TOKENS_NO_INVOICE"
    } else if !groups.is_empty() {
        "LOCAL_RUNTIME_AND_TOKENIZER_ONLY"
    } else {
        "RUNTIME_SPANS_ONLY"
    };
    let invoice_evidence_trust_boundary = if has_invoice_verified {
        OFFLINE_INVOICE_TRUST_BOUNDARY
    } else {
        "NONE"
    };

    let mut notes: Vec<&str> = Vec::new();
    if !cfg.config.enabled {
        notes.push("Tracking is currently disabled; showing previously persisted historical records. New runs will not be recorded until `engram insights enable` is run.");
    } else if sessions.total == 0 {
        notes.push("Local insights database exists but contains no recorded sessions yet.");
    }
    if has_invoice_verified {
        notes.push("Stored invoice amounts are externally asserted records structurally validated offline against hashes, provider, and amount; offline reads cannot authenticate external billing authorities.");
    }
    let note = if notes.is_empty() {
        None
    } else {
        Some(notes.join(" "))
    };

    Ok(StatsSummaryReport {
        schema_version: STATS_REPORT_SCHEMA_VERSION.to_string(),
        tracking_enabled: cfg.config.enabled,
        config_source: cfg.source.to_string(),
        config_diagnostic: cfg.diagnostic,
        database_available: true,
        retention_days: cfg.config.retention_days,
        measurement_coverage: coverage.to_string(),
        invoice_evidence_trust_boundary: invoice_evidence_trust_boundary.to_string(),
        sessions,
        excluded_non_completed_sessions_from_aggregates: excluded,
        effective_engram_overhead_ms: overhead_ms,
        engram_mcp_calls,
        context_build_ops,
        indexing_ops,
        guard_validate_ops,
        token_measurements_by_evidence: groups.into_values().collect(),
        costs_by_currency,
        comparison_pair_count: if pair_count > 0 {
            Some(pair_count)
        } else {
            None
        },
        missing_telemetry_categories: standard_missing_categories(
            has_provider_verified_tokens,
            has_invoice_verified,
            pair_count > 0,
        ),
        note,
    })
}

fn load_session_row_from_conn(
    conn: &Connection,
    session_id: &str,
) -> Result<Option<StoredSessionSummary>, InsightsStoreError> {
    let row = conn
        .query_row(
            "SELECT session_id, repo_id, revision, runtime_id, arm, pair_id,
                    status, incomplete_reason, started_at, ended_at,
                    e2e_duration_ms, dropped_events_count
             FROM insights_sessions WHERE session_id = ?1",
            params![session_id],
            |r| {
                Ok((
                    StoredSessionSummary {
                        session_id: r.get(0)?,
                        repo_id: r.get(1)?,
                        revision: r.get(2)?,
                        runtime_id: r.get(3)?,
                        arm: r.get(4)?,
                        pair_id: r.get(5)?,
                        status: r.get(6)?,
                        incomplete_reason: r.get(7)?,
                        started_at: r.get(8)?,
                        ended_at: r.get(9)?,
                        e2e_duration_ms: r.get(10)?,
                        dropped_events_count: 0,
                    },
                    r.get::<_, i64>(11)?,
                ))
            },
        )
        .optional()?;
    match row {
        Some((mut s, d)) => {
            s.dropped_events_count = u64_from_i64(d, "dropped_events_count")?;
            Ok(Some(s))
        }
        None => Ok(None),
    }
}

fn build_session_detail_from_conn(
    conn: &Connection,
    session: StoredSessionSummary,
    span_limit: usize,
    seen_invoice_bindings: &mut BTreeSet<(String, String, String)>,
) -> Result<SessionDetailReport, InsightsStoreError> {
    let sid = session.session_id.clone();
    let overhead_ms = query_session_effective_overhead_ms(conn, &sid)?;

    let spans_total: u64 = conn
        .query_row(
            "SELECT COUNT(*) FROM insights_spans WHERE session_id = ?1",
            params![sid],
            |r| r.get::<_, i64>(0),
        )
        .map(|c| c.max(0) as u64)?;
    let mcp_sql = format!(
        "SELECT COUNT(*) FROM insights_spans WHERE session_id = ?1 AND {ENGRAM_MCP_CALL_SQL_PREDICATE}"
    );
    let mcp_call_count: u64 = conn
        .query_row(&mcp_sql, params![sid], |r| r.get::<_, i64>(0))
        .map(|c| c.max(0) as u64)?;
    if span_limit == 0 {
        return Err(InsightsStoreError::Validation("limit must be >= 1".into()));
    }
    let lim = span_limit.min(10_000) as i64;
    let mut span_stmt = conn.prepare(
        "SELECT span_id, parent_span_id, span_kind, tool_name, origin, status,
                error_code, started_at, ended_at, duration_ms, is_engram_overhead,
                payload_bytes, evidence_level, source_kind
         FROM insights_spans
         WHERE session_id = ?1
         ORDER BY started_at ASC, span_id ASC
         LIMIT ?2",
    )?;
    let spans: Vec<SpanSummary> = span_stmt
        .query_map(params![sid, lim], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, Option<String>>(8)?,
                r.get::<_, Option<f64>>(9)?,
                r.get::<_, i64>(10)? != 0,
                r.get::<_, Option<i64>>(11)?,
                r.get::<_, String>(12)?,
                r.get::<_, String>(13)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .map(|t| {
            Ok(SpanSummary {
                span_id: t.0,
                parent_span_id: t.1,
                span_kind: t.2,
                tool_name: t.3,
                origin: t.4,
                status: t.5,
                error_code: t.6.map(|c| redact_diagnostic(&c)),
                started_at: t.7,
                ended_at: t.8,
                duration_ms: t.9,
                is_engram_overhead: t.10,
                payload_bytes: t.11.map(|n| u64_from_i64(n, "payload_bytes")).transpose()?,
                evidence_level: t.12,
                source_kind: t.13,
            })
        })
        .collect::<Result<Vec<_>, InsightsStoreError>>()?;

    let mut tok_stmt = conn.prepare(
        "SELECT measurement_id, span_id, evidence_level, provider, model_id, response_id,
                tokenizer_id, tokenizer_version, tokenizer_is_exact,
                uncached_input_tokens, cache_read_input_tokens, cache_write_input_tokens,
                output_tokens, provider_reported_total_input_tokens,
                derived_total_input_tokens, provider_reported_total_tokens,
                context_retrieved_tokens, context_excluded_tokens, usage_sha256, measured_at
         FROM insights_token_measurements
         WHERE session_id = ?1
         ORDER BY measured_at ASC, measurement_id ASC",
    )?;
    let tok_raw = tok_stmt
        .query_map(params![sid], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, Option<i64>>(8)?,
                r.get::<_, Option<i64>>(9)?,
                r.get::<_, Option<i64>>(10)?,
                r.get::<_, Option<i64>>(11)?,
                r.get::<_, Option<i64>>(12)?,
                r.get::<_, Option<i64>>(13)?,
                r.get::<_, Option<i64>>(14)?,
                r.get::<_, Option<i64>>(15)?,
                r.get::<_, Option<i64>>(16)?,
                r.get::<_, Option<i64>>(17)?,
                r.get::<_, String>(18)?,
                r.get::<_, String>(19)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let token_measurements: Vec<TokenMeasurementSummary> = tok_raw
        .into_iter()
        .map(|t| {
            let exact = match t.8 {
                None => None,
                Some(0) => Some(false),
                Some(1) => Some(true),
                Some(other) => {
                    return Err(InsightsStoreError::CorruptedDatabase(format!(
                        "Invalid tokenizer_is_exact ({other})"
                    )));
                }
            };
            Ok(TokenMeasurementSummary {
                measurement_id: t.0,
                span_id: t.1,
                evidence_level: t.2,
                provider: t.3,
                model_id: t.4,
                response_id: t.5,
                tokenizer_id: t.6,
                tokenizer_version: t.7,
                tokenizer_is_exact: exact,
                uncached_input_tokens: t
                    .9
                    .map(|v| u64_from_i64(v, "uncached_input_tokens"))
                    .transpose()?,
                cache_read_input_tokens: t
                    .10
                    .map(|v| u64_from_i64(v, "cache_read_input_tokens"))
                    .transpose()?,
                cache_write_input_tokens: t
                    .11
                    .map(|v| u64_from_i64(v, "cache_write_input_tokens"))
                    .transpose()?,
                output_tokens: t.12.map(|v| u64_from_i64(v, "output_tokens")).transpose()?,
                provider_reported_total_input_tokens: t
                    .13
                    .map(|v| u64_from_i64(v, "provider_reported_total_input_tokens"))
                    .transpose()?,
                derived_total_input_tokens: t
                    .14
                    .map(|v| u64_from_i64(v, "derived_total_input_tokens"))
                    .transpose()?,
                provider_reported_total_tokens: t
                    .15
                    .map(|v| u64_from_i64(v, "provider_reported_total_tokens"))
                    .transpose()?,
                context_retrieved_tokens: t
                    .16
                    .map(|v| u64_from_i64(v, "context_retrieved_tokens"))
                    .transpose()?,
                context_excluded_tokens: t
                    .17
                    .map(|v| u64_from_i64(v, "context_excluded_tokens"))
                    .transpose()?,
                usage_sha256: t.18,
                measured_at: t.19,
            })
        })
        .collect::<Result<Vec<_>, InsightsStoreError>>()?;

    let cost_sql = format!(
        "SELECT {COST_RECORD_SELECT_COLS}
         FROM insights_cost_records c
         WHERE c.session_id = ?1
         ORDER BY c.measured_at ASC, c.cost_id ASC"
    );
    let mut cost_stmt = conn.prepare(&cost_sql)?;
    let cost_raw = cost_stmt
        .query_map(params![sid], read_raw_cost_row)?
        .collect::<Result<Vec<_>, _>>()?;
    let mut cost_records: Vec<CostRecordSummary> = Vec::with_capacity(cost_raw.len());
    for raw_row in cost_raw {
        cost_records.push(validate_and_project_cost_row(
            conn,
            raw_row,
            seen_invoice_bindings,
        )?);
    }

    let spans_truncated = (spans.len() as u64) < spans_total;
    Ok(SessionDetailReport {
        schema_version: STATS_REPORT_SCHEMA_VERSION.to_string(),
        session,
        effective_engram_overhead_ms: overhead_ms,
        spans_total,
        mcp_call_count,
        spans_truncated,
        spans,
        token_measurements,
        cost_records,
    })
}

pub(crate) fn query_sessions_bounded(
    conn: &Connection,
    session_filter: Option<&str>,
    status_filter: Option<&str>,
    since: Option<&str>,
    offset: usize,
    limit: usize,
) -> Result<(u64, Vec<StoredSessionSummary>), InsightsStoreError> {
    validate_status_filter(status_filter)?;
    if limit == 0 {
        return Err(InsightsStoreError::Validation("limit must be >= 1".into()));
    }
    let mut clauses = Vec::new();
    let mut binds: Vec<String> = Vec::new();
    if let Some(sid) = session_filter {
        binds.push(sid.to_string());
        clauses.push(format!("session_id = ?{}", binds.len()));
    }
    if let Some(st) = status_filter
        && st != "all"
    {
        binds.push(st.to_string());
        clauses.push(format!("status = ?{}", binds.len()));
    }
    let where_sql = if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    };
    let lim = limit.min(1000);

    // When `since` is supplied, filter and sort by parsed UTC instants (nanosecond-exact)
    // so mixed stored RFC-3339 forms (`+00:00`, `.000000Z`, `AutoSi`, `Nanos`) never leak
    // or misorder across SQLite lexicographical comparisons.
    if let Some(s_ts) = since {
        let since_dt = DateTime::parse_from_rfc3339(s_ts)
            .map_err(|e| {
                InsightsStoreError::Validation(format!("Invalid RFC-3339 --since timestamp: {e}"))
            })?
            .with_timezone(&Utc);
        let list_sql = format!(
            "SELECT session_id, repo_id, revision, runtime_id, arm, pair_id,
                    status, incomplete_reason, started_at, ended_at,
                    e2e_duration_ms, dropped_events_count
             FROM insights_sessions{where_sql}"
        );
        let mut stmt = conn.prepare(&list_sql)?;
        let param_vals: Vec<rusqlite::types::Value> = binds
            .into_iter()
            .map(rusqlite::types::Value::Text)
            .collect();
        let mut parsed: Vec<(DateTime<Utc>, StoredSessionSummary)> = stmt
            .query_map(rusqlite::params_from_iter(param_vals), |r| {
                Ok((
                    StoredSessionSummary {
                        session_id: r.get(0)?,
                        repo_id: r.get(1)?,
                        revision: r.get(2)?,
                        runtime_id: r.get(3)?,
                        arm: r.get(4)?,
                        pair_id: r.get(5)?,
                        status: r.get(6)?,
                        incomplete_reason: r.get(7)?,
                        started_at: r.get(8)?,
                        ended_at: r.get(9)?,
                        e2e_duration_ms: r.get(10)?,
                        dropped_events_count: 0,
                    },
                    r.get::<_, i64>(11)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .map(|(mut s, dropped)| {
                if dropped < 0 {
                    return Err(InsightsStoreError::CorruptedDatabase(format!(
                        "Negative dropped_events_count ({dropped}) on session '{}'",
                        s.session_id
                    )));
                }
                s.dropped_events_count = dropped as u64;
                let dt = DateTime::parse_from_rfc3339(&s.started_at)
                    .map_err(|e| {
                        InsightsStoreError::CorruptedDatabase(format!(
                            "Invalid RFC-3339 started_at on session '{}': {e}",
                            s.session_id
                        ))
                    })?
                    .with_timezone(&Utc);
                Ok((dt, s))
            })
            .collect::<Result<Vec<_>, InsightsStoreError>>()?;
        parsed.retain(|(dt, _)| *dt >= since_dt);
        parsed.sort_by(|(da, sa), (db, sb)| {
            da.cmp(db).then_with(|| sa.session_id.cmp(&sb.session_id))
        });
        let total = parsed.len() as u64;
        let page = parsed
            .into_iter()
            .skip(offset)
            .take(lim)
            .map(|(_, s)| s)
            .collect();
        return Ok((total, page));
    }

    let count_sql = format!("SELECT COUNT(*) FROM insights_sessions{where_sql}");
    let total: u64 = conn
        .query_row(&count_sql, rusqlite::params_from_iter(binds.iter()), |r| {
            r.get::<_, i64>(0)
        })
        .map(|c| c.max(0) as u64)?;

    let lim_sql = lim as i64;
    let off = i64::try_from(offset).unwrap_or(i64::MAX);
    let list_sql = format!(
        "SELECT session_id, repo_id, revision, runtime_id, arm, pair_id,
                status, incomplete_reason, started_at, ended_at,
                e2e_duration_ms, dropped_events_count
         FROM insights_sessions{where_sql}
         ORDER BY started_at ASC, session_id ASC
         LIMIT ?{} OFFSET ?{}",
        binds.len() + 1,
        binds.len() + 2
    );
    let mut stmt = conn.prepare(&list_sql)?;
    let mut all_params: Vec<rusqlite::types::Value> = binds
        .into_iter()
        .map(rusqlite::types::Value::Text)
        .collect();
    all_params.push(rusqlite::types::Value::Integer(lim_sql));
    all_params.push(rusqlite::types::Value::Integer(off));
    let rows = stmt
        .query_map(rusqlite::params_from_iter(all_params), |r| {
            Ok((
                StoredSessionSummary {
                    session_id: r.get(0)?,
                    repo_id: r.get(1)?,
                    revision: r.get(2)?,
                    runtime_id: r.get(3)?,
                    arm: r.get(4)?,
                    pair_id: r.get(5)?,
                    status: r.get(6)?,
                    incomplete_reason: r.get(7)?,
                    started_at: r.get(8)?,
                    ended_at: r.get(9)?,
                    e2e_duration_ms: r.get(10)?,
                    dropped_events_count: 0,
                },
                r.get::<_, i64>(11)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let sessions = rows
        .into_iter()
        .map(|(mut s, d)| {
            s.dropped_events_count = u64_from_i64(d, "dropped_events_count")?;
            Ok(s)
        })
        .collect::<Result<Vec<_>, InsightsStoreError>>()?;
    Ok((total, sessions))
}

/// List persisted sessions with deterministic ordering and bounded pagination (read-only).
pub fn list_sessions(
    root: &Path,
    status_filter: Option<&str>,
    since: Option<&str>,
    offset: usize,
    limit: usize,
) -> Result<SessionListReport, InsightsStoreError> {
    if limit == 0 {
        return Err(InsightsStoreError::Validation("limit must be >= 1".into()));
    }
    validate_status_filter(status_filter)?;
    let since_norm = validate_optional_rfc3339(since)?;
    let Some(conn) = open_readonly(root)? else {
        return Ok(SessionListReport {
            schema_version: STATS_REPORT_SCHEMA_VERSION.to_string(),
            total_matching: 0,
            offset,
            limit: limit.min(1000),
            sessions: Vec::new(),
        });
    };
    let (total_matching, sessions) = query_sessions_bounded(
        &conn,
        None,
        status_filter,
        since_norm.as_deref(),
        offset,
        limit,
    )?;
    Ok(SessionListReport {
        schema_version: STATS_REPORT_SCHEMA_VERSION.to_string(),
        total_matching,
        offset,
        limit: limit.min(1000),
        sessions,
    })
}

/// Inspect one session (or the most recent session if `session_id` is `None`). Read-only.
pub fn session_detail(
    root: &Path,
    session_id: Option<&str>,
    span_limit: usize,
) -> Result<SessionDetailReport, InsightsStoreError> {
    let conn = open_readonly(root)?.ok_or_else(|| {
        InsightsStoreError::NotFound(
            "No local insights database (.engram/insights.db). Run `engram insights enable` first."
                .to_string(),
        )
    })?;
    let session = match session_id {
        Some(id) => load_session_row_from_conn(&conn, id)?
            .ok_or_else(|| InsightsStoreError::NotFound(format!("Session '{id}'")))?,
        None => {
            let latest_id: Option<String> = conn
                .query_row(
                    "SELECT session_id FROM insights_sessions ORDER BY started_at DESC, session_id DESC LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .optional()?;
            let id = latest_id.ok_or_else(|| {
                InsightsStoreError::NotFound("No recorded sessions in .engram/insights.db".into())
            })?;
            load_session_row_from_conn(&conn, &id)?
                .ok_or_else(|| InsightsStoreError::NotFound(format!("Session '{id}'")))?
        }
    };
    let mut seen_invoice_bindings = BTreeSet::new();
    build_session_detail_from_conn(&conn, session, span_limit, &mut seen_invoice_bindings)
}

/// Build a [`StatsCompareReport`] from a Phase 1 [`CounterfactualPair`] JSON file.
pub fn compare_pair_file(pair_path: &Path) -> Result<StatsCompareReport, InsightsStoreError> {
    let raw = fs::read_to_string(pair_path)
        .map_err(|e| InsightsStoreError::Io(redact_diagnostic(&e.to_string())))?;
    let pair: CounterfactualPair = serde_json::from_str(&raw)
        .map_err(|e| InsightsStoreError::Validation(format!("Invalid pair JSON: {e}")))?;
    summarize_pair_evaluation(&pair)
}

fn summarize_pair_evaluation(
    pair: &CounterfactualPair,
) -> Result<StatsCompareReport, InsightsStoreError> {
    let evaluation = pair.evaluate()?;
    let est_cost = |s: &SessionSnapshot| -> Option<u64> {
        s.cost
            .as_ref()
            .and_then(|c| c.estimated_total_cost.value.as_option().map(|m| m.0))
    };
    Ok(StatsCompareReport {
        schema_version: STATS_REPORT_SCHEMA_VERSION.to_string(),
        pair_id: pair.pair_id.clone(),
        control_session_id: pair.control.session_id.clone(),
        treatment_session_id: pair.treatment.session_id.clone(),
        evidence_level_control: pair.control.token_usage.evidence_level.as_str().to_string(),
        evidence_level_treatment: pair.treatment.token_usage.evidence_level.as_str().to_string(),
        control_input_tokens: pair
            .control
            .token_usage
            .effective_total_input_tokens()
            .as_option()
            .copied(),
        treatment_input_tokens: pair
            .treatment
            .token_usage
            .effective_total_input_tokens()
            .as_option()
            .copied(),
        control_output_tokens: pair.control.token_usage.output_tokens,
        treatment_output_tokens: pair.treatment.token_usage.output_tokens,
        control_cache_read_tokens: pair.control.token_usage.cache_read_input_tokens,
        treatment_cache_read_tokens: pair.treatment.token_usage.cache_read_input_tokens,
        control_cache_write_tokens: pair.control.token_usage.cache_write_input_tokens,
        treatment_cache_write_tokens: pair.treatment.token_usage.cache_write_input_tokens,
        control_currency: pair.control.cost.as_ref().map(|c| c.currency.clone()),
        treatment_currency: pair.treatment.cost.as_ref().map(|c| c.currency.clone()),
        control_estimated_cost_micros: est_cost(&pair.control),
        treatment_estimated_cost_micros: est_cost(&pair.treatment),
        evaluation,
        disclaimer: "Observational before/after differences are not causal proof; valid comparisons require matched task, revision, model, config, protocol, provider/tokenizer, and complete sessions. Estimated costs are pricing-table estimates, not provider-billed invoice charges.".to_string(),
    })
}

/// Compare two persisted sessions (or look up a persisted `pair_id`) using Phase 1/1.1
/// comparability validation. Read-only.
pub fn compare_persisted_sessions(
    root: &Path,
    control_or_pair_id: &str,
    treatment_id: Option<&str>,
) -> Result<StatsCompareReport, InsightsStoreError> {
    let conn = open_readonly(root)?.ok_or_else(|| {
        InsightsStoreError::NotFound("No local insights database (.engram/insights.db)".into())
    })?;
    let stored_pair_meta: Option<(String, String, String, String)>;
    let stored_incompat_reasons: Option<Vec<crate::insights::comparison::IncompatibilityReason>>;
    let (pair_id, c_id, t_id) = match treatment_id {
        Some(t) => {
            stored_pair_meta = None;
            stored_incompat_reasons = None;
            (
                format!("cmp_{control_or_pair_id}_{t}"),
                control_or_pair_id.to_string(),
                t.to_string(),
            )
        }
        None => {
            type StoredPairRow = (
                String,
                String,
                String,
                String,
                String,
                String,
                String,
                Option<String>,
            );
            let row: Option<StoredPairRow> = conn
                .query_row(
                    "SELECT control_session_id, treatment_session_id, task_id, repo_revision,
                            model_id, config_digest, compatibility_status, incompatibility_reasons_json
                     FROM insights_comparison_pairs WHERE pair_id = ?1",
                    params![control_or_pair_id],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                            r.get(7)?,
                        ))
                    },
                )
                .optional()?;
            let (c, t, task_id, repo_rev, model_id, config_digest, compat_status, reasons_json) =
                row.ok_or_else(|| {
                    InsightsStoreError::NotFound(format!(
                        "Comparison pair '{control_or_pair_id}' (pass two session IDs or --pair-file)"
                    ))
                })?;
            stored_incompat_reasons = match (compat_status.as_str(), reasons_json) {
                ("COMPATIBLE", None) => None,
                ("INCOMPATIBLE", Some(j)) => {
                    let raw_codes: Vec<String> = serde_json::from_str(&j).map_err(|e| {
                        InsightsStoreError::CorruptedDatabase(format!(
                            "Invalid incompatibility_reasons_json for pair '{control_or_pair_id}': {e}"
                        ))
                    })?;
                    if raw_codes.is_empty() {
                        return Err(InsightsStoreError::CorruptedDatabase(format!(
                            "Empty incompatibility_reasons_json for INCOMPATIBLE pair '{control_or_pair_id}'"
                        )));
                    }
                    let mut parsed = Vec::with_capacity(raw_codes.len());
                    for code in raw_codes {
                        let r: crate::insights::comparison::IncompatibilityReason =
                            serde_json::from_value(serde_json::Value::String(code.clone()))
                                .map_err(|e| {
                                    InsightsStoreError::CorruptedDatabase(format!(
                                        "Unknown incompatibility reason '{code}' for pair '{control_or_pair_id}': {e}"
                                    ))
                                })?;
                        parsed.push(r);
                    }
                    Some(parsed)
                }
                _ => {
                    return Err(InsightsStoreError::CorruptedDatabase(format!(
                        "Invalid compatibility_status/reasons combination ('{compat_status}') for pair '{control_or_pair_id}'"
                    )));
                }
            };
            stored_pair_meta = Some((task_id, repo_rev, model_id, config_digest));
            (control_or_pair_id.to_string(), c, t)
        }
    };

    if let Some(reasons) = stored_incompat_reasons {
        return Ok(StatsCompareReport {
            schema_version: STATS_REPORT_SCHEMA_VERSION.to_string(),
            pair_id,
            control_session_id: c_id,
            treatment_session_id: t_id,
            evidence_level_control: "UNKNOWN".to_string(),
            evidence_level_treatment: "UNKNOWN".to_string(),
            control_input_tokens: None,
            treatment_input_tokens: None,
            control_output_tokens: None,
            treatment_output_tokens: None,
            control_cache_read_tokens: None,
            treatment_cache_read_tokens: None,
            control_cache_write_tokens: None,
            treatment_cache_write_tokens: None,
            control_currency: None,
            treatment_currency: None,
            control_estimated_cost_micros: None,
            treatment_estimated_cost_micros: None,
            evaluation: PairEvaluationResult::Incompatible {
                pair_id: control_or_pair_id.to_string(),
                reasons,
                excluded_from_primary: true,
            },
            disclaimer: "This stored pair was recorded as INCOMPATIBLE and is excluded from valid comparisons. Estimated costs are pricing-table estimates, not provider-billed invoice charges.".to_string(),
        });
    }

    if c_id == t_id {
        return Err(InsightsStoreError::Validation(format!(
            "Self-comparison rejected: control and treatment session_id are both '{c_id}'"
        )));
    }
    let c_ses = load_session_row_from_conn(&conn, &c_id)?
        .ok_or_else(|| InsightsStoreError::NotFound(format!("Session '{c_id}'")))?;
    let t_ses = load_session_row_from_conn(&conn, &t_id)?
        .ok_or_else(|| InsightsStoreError::NotFound(format!("Session '{t_id}'")))?;

    if c_ses.repo_id != t_ses.repo_id {
        return Err(InsightsStoreError::Validation(format!(
            "Cross-repository comparison rejected: control repo_id '{}' != treatment repo_id '{}'",
            c_ses.repo_id, t_ses.repo_id
        )));
    }
    if !matches!(
        (c_ses.arm.as_str(), t_ses.arm.as_str()),
        ("control", "treatment") | ("standalone", "standalone")
    ) {
        return Err(InsightsStoreError::Validation(format!(
            "Invalid session arm pairing rejected: control arm='{}', treatment arm='{}' (expected ('control','treatment') or ('standalone','standalone'))",
            c_ses.arm, t_ses.arm
        )));
    }

    let mut seen_invoice_bindings = BTreeSet::new();
    let c_det = build_session_detail_from_conn(&conn, c_ses, 1, &mut seen_invoice_bindings)?;
    let t_det = build_session_detail_from_conn(&conn, t_ses, 1, &mut seen_invoice_bindings)?;

    let to_status = |s: &str| -> Result<SessionStatus, InsightsStoreError> {
        serde_json::from_str(&format!("\"{s}\"")).map_err(|e| {
            InsightsStoreError::CorruptedDatabase(format!(
                "Unknown session status '{s}' in insights_sessions: {e}"
            ))
        })
    };
    let _ = to_status(&c_det.session.status)?;
    let _ = to_status(&t_det.session.status)?;

    // Enforce stored pair revision / task linkage strictly (no NULL bypass or fabrication)
    // against BOTH session rows so stale or tampered COMPATIBLE rows fail closed.
    if let Some((ref _tid, ref stored_rev, ref _mid, ref _cfg)) = stored_pair_meta {
        let mut stale_reasons: Vec<crate::insights::comparison::IncompatibilityReason> = Vec::new();
        for det in [&c_det, &t_det] {
            if det.session.revision.as_deref() != Some(stored_rev.as_str())
                && !stale_reasons
                    .contains(&crate::insights::comparison::IncompatibilityReason::RevisionMismatch)
            {
                stale_reasons
                    .push(crate::insights::comparison::IncompatibilityReason::RevisionMismatch);
            }
            if det.session.pair_id.as_deref() != Some(pair_id.as_str())
                && !stale_reasons
                    .contains(&crate::insights::comparison::IncompatibilityReason::TaskMismatch)
            {
                stale_reasons
                    .push(crate::insights::comparison::IncompatibilityReason::TaskMismatch);
            }
        }
        if !stale_reasons.is_empty() {
            return Ok(StatsCompareReport {
                schema_version: STATS_REPORT_SCHEMA_VERSION.to_string(),
                pair_id,
                control_session_id: c_id,
                treatment_session_id: t_id,
                evidence_level_control: "UNKNOWN".to_string(),
                evidence_level_treatment: "UNKNOWN".to_string(),
                control_input_tokens: None,
                treatment_input_tokens: None,
                control_output_tokens: None,
                treatment_output_tokens: None,
                control_cache_read_tokens: None,
                treatment_cache_read_tokens: None,
                control_cache_write_tokens: None,
                treatment_cache_write_tokens: None,
                control_currency: None,
                treatment_currency: None,
                control_estimated_cost_micros: None,
                treatment_estimated_cost_micros: None,
                evaluation: PairEvaluationResult::Incompatible {
                    pair_id: control_or_pair_id.to_string(),
                    reasons: stale_reasons,
                    excluded_from_primary: true,
                },
                disclaimer: "Stored pair metadata no longer matches the referenced session revision/linkage and is excluded from valid comparisons.".to_string(),
            });
        }
    }

    let build_snap = |det: &SessionDetailReport| -> Result<SessionSnapshot, InsightsStoreError> {
        if det.token_measurements.len() != 1 {
            return Err(InsightsStoreError::Validation(format!(
                "Session '{}' has {} token measurement row(s); comparing persisted DB sessions requires exactly 1 token measurement per session (use --pair-file for full aggregated snapshots).",
                det.session.session_id,
                det.token_measurements.len()
            )));
        }
        let m = &det.token_measurements[0];
        let usage = crate::insights::store::InsightsStore::open_readonly_load_usage_for_compare(
            &conn,
            &m.measurement_id,
        )?;
        let matching_costs: Vec<&CostRecordSummary> = det
            .cost_records
            .iter()
            .filter(|c| c.measurement_id.as_deref() == Some(m.measurement_id.as_str()))
            .collect();
        if matching_costs.len() > 1 {
            return Err(InsightsStoreError::Validation(format!(
                "Session '{}' measurement '{}' has {} linked cost records; ambiguous cost attribution (use --pair-file).",
                det.session.session_id,
                m.measurement_id,
                matching_costs.len()
            )));
        }
        let cost = matching_costs
            .first()
            .map(|c| {
                crate::insights::store::InsightsStore::open_readonly_load_cost_for_compare(
                    &conn, &c.cost_id, &usage,
                )
            })
            .transpose()?;
        let (task_id, repo_revision, model_id, config_digest) = match &stored_pair_meta {
            Some((tid, _rev, mid, cfg)) => {
                if usage.model_id.as_deref() != Some(mid.as_str()) {
                    return Err(InsightsStoreError::CorruptedDatabase(format!(
                        "Session '{}' token measurement model_id ({:?}) does not match stored pair model_id ('{mid}')",
                        det.session.session_id, usage.model_id
                    )));
                }
                (
                    tid.clone(),
                    det.session.revision.clone().unwrap_or_default(),
                    mid.clone(),
                    cfg.clone(),
                )
            }
            None => (
                det.session.pair_id.clone().unwrap_or_default(),
                det.session.revision.clone().unwrap_or_default(),
                usage.model_id.clone().unwrap_or_default(),
                String::new(),
            ),
        };
        let desc = crate::insights::comparison::ComparisonDescriptor {
            task_id,
            repo_revision,
            model_id,
            config_digest,
            measurement_protocol: "persisted_sqlite_v1".to_string(),
            provider: usage.provider.clone(),
            tokenizer_id: usage.tokenizer_id.clone(),
            tokenizer_version: usage.tokenizer_version.clone(),
        };
        Ok(SessionSnapshot {
            session_id: det.session.session_id.clone(),
            adapter_id: det.session.runtime_id.clone(),
            descriptor: desc,
            status: to_status(&det.session.status)?,
            token_usage: usage,
            lifecycle: crate::insights::schema::RequestLifecycleCounts::default(),
            tools: crate::insights::schema::ToolCallCounts {
                engram_mcp_calls: Some(det.mcp_call_count),
                ..Default::default()
            },
            context_breakdown: None,
            cost,
            task_passed: None,
            measured_at: Some(
                DateTime::parse_from_rfc3339(&det.session.started_at)
                    .map_err(|e| {
                        InsightsStoreError::CorruptedDatabase(format!(
                            "Session '{}' has invalid RFC-3339 started_at: {e}",
                            det.session.session_id
                        ))
                    })?
                    .with_timezone(&Utc),
            ),
        })
    };

    let pair = CounterfactualPair {
        pair_id,
        control: build_snap(&c_det)?,
        treatment: build_snap(&t_det)?,
    };
    summarize_pair_evaluation(&pair)
}

/// Explain all Efficiency Insights metrics, evidence levels, formulas, and limitations.
pub fn explain_metrics(filter: Option<&str>) -> Result<StatsExplainReport, InsightsStoreError> {
    let all = vec![
        MetricExplanation {
            metric: "net_input_tokens_saved".into(),
            meaning: "Input tokens avoided relative to a matched baseline run.".into(),
            source: "Matched CounterfactualPair token usage.".into(),
            evidence_level: "COUNTERFACTUAL_BENCHMARK (wrapping PROVIDER_VERIFIED or LOCALLY_TOKENIZED inputs)".into(),
            classification: "DERIVED_FROM_MEASURED_PAIR".into(),
            formula: "baseline_total_input_tokens - engram_total_input_tokens (negative values mean Engram used more tokens)".into(),
            limitations: "Unavailable without a valid, complete, comparable baseline session; excluded context is NOT automatically a saving.".into(),
        },
        MetricExplanation {
            metric: "input_token_savings_percent".into(),
            meaning: "Percentage input-token reduction relative to baseline input tokens.".into(),
            source: "Matched CounterfactualPair token usage.".into(),
            evidence_level: "COUNTERFACTUAL_BENCHMARK".into(),
            classification: "DERIVED_RATIO".into(),
            formula: "100 * (baseline_total_input_tokens - engram_total_input_tokens) / baseline_total_input_tokens".into(),
            limitations: "Unavailable (ZERO_DENOMINATOR) when baseline input tokens == 0; always inspect numerator and denominator alongside the percentage.".into(),
        },
        MetricExplanation {
            metric: "net_billed_tokens_saved".into(),
            meaning: "Combined input + output token delta relative to a matched baseline run.".into(),
            source: "Matched CounterfactualPair token usage.".into(),
            evidence_level: "PROVIDER_VERIFIED (required for billable totals) or LOCALLY_TOKENIZED".into(),
            classification: "DERIVED_FROM_MEASURED_PAIR".into(),
            formula: "(baseline_input + baseline_output) - (engram_input + engram_output)".into(),
            limitations: "Does NOT equal dollars saved because input, cache read, cache write, and output tokens carry different pricing weights.".into(),
        },
        MetricExplanation {
            metric: "engram_mcp_calls".into(),
            meaning: "Number of MCP `tools/call` invocations handled by Engram's stdio server.".into(),
            source: "src/mcp.rs runtime instrumentation.".into(),
            evidence_level: "RUNTIME_MEASURED".into(),
            classification: "MEASURED".into(),
            formula: "COUNT(insights_spans WHERE span_kind = 'mcp_call' AND origin = 'engram_mcp' AND session.status = 'completed')".into(),
            limitations: "Engram cannot observe external agent tool calls, shell commands, or editor reads outside its own MCP server.".into(),
        },
        MetricExplanation {
            metric: "context_build_ops".into(),
            meaning: "Scoped context compilations (`context_scoped_optimized`) and cache hit counts.".into(),
            source: "src/compiler.rs runtime instrumentation.".into(),
            evidence_level: "RUNTIME_MEASURED (duration/count); LOCALLY_TOKENIZED (chars_div_ceil_4 token estimate)".into(),
            classification: "MEASURED_DURATION_ESTIMATED_TOKENS".into(),
            formula: "COUNT/mean/p50/p95 of duration_ms for completed sessions; estimated tokens = ceil(chars / 4)".into(),
            limitations: "Local token estimator (`chars_div_ceil_4`) is approximate and never populates PROVIDER_VERIFIED fields.".into(),
        },
        MetricExplanation {
            metric: "indexing_ops".into(),
            meaning: "Two-tier incremental repository analysis runs and duration.".into(),
            source: "src/incremental.rs runtime instrumentation.".into(),
            evidence_level: "RUNTIME_MEASURED".into(),
            classification: "MEASURED".into(),
            formula: "COUNT/mean/p50/p95 of duration_ms for span_kind = 'index' in completed sessions".into(),
            limitations: "Fallback full-analysis branch is currently uninstrumented.".into(),
        },
        MetricExplanation {
            metric: "guard_validate_ops".into(),
            meaning: "Change Guard validation runs, blocked count, and duration.".into(),
            source: "src/ci_guard.rs runtime instrumentation.".into(),
            evidence_level: "RUNTIME_MEASURED".into(),
            classification: "MEASURED".into(),
            formula: "COUNT/mean/p50/p95 of duration_ms for span_kind = 'guard_validate' in completed sessions".into(),
            limitations: "Early pre-execution guard errors before span capture are uninstrumented.".into(),
        },
        MetricExplanation {
            metric: "estimated_total_cost_micros".into(),
            meaning: "Deterministic integer micro-dollar estimate computed from a versioned pricing table.".into(),
            source: "src/insights/accounting.rs using PricingSnapshot.".into(),
            evidence_level: "Pricing-table estimate (input usage level tracked separately)".into(),
            classification: "ESTIMATED".into(),
            formula: "sum(bucket_tokens * bucket_rate_micros_per_million / 1_000_000) rounded up per contract".into(),
            limitations: "NOT provider-billed cost. Missing cache rates fail closed as UNAVAILABLE (MISSING_PRICING_RATE) unless fallback policy allows.".into(),
        },
        MetricExplanation {
            metric: "provider_billed_cost_micros".into(),
            meaning: "Authoritative invoice/billing-export amount verified by an external InvoiceAuthorityVerifier.".into(),
            source: "External authoritative billing document + verifier.".into(),
            evidence_level: "PROVIDER_VERIFIED (invoice_verified = true)".into(),
            classification: "UNAVAILABLE_WITHOUT_INVOICE".into(),
            formula: "Direct authoritative billed amount in integer micro-dollars".into(),
            limitations: "Engram ships NO built-in always-true invoice verifier; offline SQLite reads only structurally validate externally asserted invoice_evidence_json against stored hashes, provider, and amount (and cannot verify external billing authority signatures). Provider-reported API token counts alone do NOT prove invoice billing.".into(),
        },
        MetricExplanation {
            metric: "effective_engram_overhead_ms".into(),
            meaning: "Total Engram runtime overhead across completed sessions without double-counting nested overhead spans at any tree depth.".into(),
            source: "insights_spans session-scoped arbitrary-depth cycle-safe iterative walk.".into(),
            evidence_level: "RUNTIME_MEASURED".into(),
            classification: "MEASURED".into(),
            formula: "SUM(duration_ms) for overhead spans having no overhead ancestor at any depth in the same session (inclusive span durations; exclusive duration is not stored separately; wall-clock session duration is e2e_duration_ms; per-kind totals are aggregated operation durations)".into(),
            limitations: "Covers completed sessions only unless inspecting a specific session. Rootless pure cycles terminate cleanly and are excluded from the sum.".into(),
        },
    ];
    let metrics = match filter {
        None => all,
        Some(name) => {
            let needle = name.trim().to_ascii_lowercase();
            let filtered: Vec<_> = all
                .into_iter()
                .filter(|m| m.metric.to_ascii_lowercase() == needle)
                .collect();
            if filtered.is_empty() {
                return Err(InsightsStoreError::NotFound(format!(
                    "Unknown metric '{name}' (run `engram stats explain` for full list)"
                )));
            }
            filtered
        }
    };
    Ok(StatsExplainReport {
        schema_version: STATS_REPORT_SCHEMA_VERSION.to_string(),
        billing_verification_note: "Provider-billed savings cannot be verified without authoritative invoice or billing-export evidence checked by an external verifier. Provider-reported API token counts (`PROVIDER_VERIFIED`) confirm token quantities only — not final billed charges after discounts, credits, or tiering. Pricing-table calculations are always labeled `is_estimate: true, invoice_verified: false`.".to_string(),
        lifecycle_distinctions: vec![
            "1. conversation_turns — human/assistant exchanges (NOT observed by Engram MCP)".into(),
            "2. logical_model_requests — unique LLM invocations excluding retries (NOT observed by Engram MCP)".into(),
            "3. network_attempts & retries — physical HTTP attempts including retries (NOT observed by Engram MCP)".into(),
            "4. model_round_trips — full request -> tool call -> follow-up cycles (NOT observed by Engram MCP)".into(),
            "5. agent_tool_calls — total tools invoked by host agent (NOT observed by Engram MCP)".into(),
            "6. engram_mcp_calls — MCP tool calls handled inside Engram's server (RUNTIME_MEASURED)".into(),
        ],
        metrics,
    })
}

fn path_has_internal_dir(path: &Path) -> bool {
    let mut lower_parts: BTreeSet<String> = BTreeSet::new();
    for c in path.components() {
        if let Component::Normal(s) = c {
            lower_parts.insert(s.to_string_lossy().to_ascii_lowercase());
        }
    }
    lower_parts.contains(".engram") || lower_parts.contains(".git")
}

/// Validate a user-supplied export output path safely (lexical AND canonicalized parent).
pub fn validate_export_path(
    root: &Path,
    output: &Path,
    force: bool,
) -> Result<PathBuf, InsightsStoreError> {
    let raw_str = output.to_string_lossy();
    if raw_str.trim().is_empty() || raw_str.contains('\0') {
        return Err(InsightsStoreError::Validation(
            "Export output path must be non-empty and contain no NUL bytes".into(),
        ));
    }
    let resolved = if output.is_absolute() {
        output.to_path_buf()
    } else {
        root.join(output)
    };

    if path_has_internal_dir(&resolved) {
        return Err(InsightsStoreError::Validation(
            "Refusing to write export inside `.engram/` or `.git/` internal state directory".into(),
        ));
    }

    let parent = resolved.parent().ok_or_else(|| {
        InsightsStoreError::Validation("Export output path must have a parent directory".into())
    })?;
    if !parent.is_dir() {
        return Err(InsightsStoreError::Validation(
            "Export parent directory does not exist".into(),
        ));
    }

    // Canonicalize parent directory so symlinked parents pointing into `.engram/` or `.git/`
    // cannot bypass the internal state directory refusal.
    let canon_parent = fs::canonicalize(parent)
        .map_err(|e| InsightsStoreError::Io(redact_diagnostic(&e.to_string())))?;
    let file_name = resolved.file_name().ok_or_else(|| {
        InsightsStoreError::Validation("Export output path must name a file".into())
    })?;
    let canon_target = canon_parent.join(file_name);
    if path_has_internal_dir(&canon_target) {
        return Err(InsightsStoreError::Validation(
            "Refusing to write export through symlink into `.engram/` or `.git/` directory".into(),
        ));
    }

    if let Ok(meta) = fs::symlink_metadata(&resolved) {
        if meta.file_type().is_symlink() {
            return Err(InsightsStoreError::Validation(
                "Refusing to overwrite symlink export target".into(),
            ));
        }
        if meta.is_dir() {
            return Err(InsightsStoreError::Validation(
                "Export output path points to an existing directory".into(),
            ));
        }
        if !force {
            return Err(InsightsStoreError::Validation(
                "Export target already exists; pass --force to overwrite".into(),
            ));
        }
    }

    Ok(canon_target)
}

pub(crate) fn atomic_write_bytes(
    target: &Path,
    bytes: &[u8],
    force: bool,
) -> Result<(), InsightsStoreError> {
    let parent = target.parent().ok_or_else(|| {
        InsightsStoreError::Validation("Target path has no parent directory".into())
    })?;
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("export");
    let tmp_path = parent.join(format!(".{name}.engram_tmp_{}", Uuid::new_v4().simple()));
    let write_res = (|| -> Result<(), std::io::Error> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(InsightsStoreError::Io(redact_diagnostic(&e.to_string())));
    }

    // Check symlink_metadata (not `.exists()`) to avoid replacing a concurrently swapped symlink.
    let mut backup: Option<PathBuf> = None;
    match fs::symlink_metadata(target) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                let _ = fs::remove_file(&tmp_path);
                return Err(InsightsStoreError::Validation(
                    "Refusing to overwrite symlink target".into(),
                ));
            }
            if meta.is_dir() {
                let _ = fs::remove_file(&tmp_path);
                return Err(InsightsStoreError::Validation(
                    "Refusing to overwrite directory target".into(),
                ));
            }
            if !force {
                let _ = fs::remove_file(&tmp_path);
                return Err(InsightsStoreError::Validation(
                    "Target file appeared concurrently; pass --force to overwrite".into(),
                ));
            }
            let bak = parent.join(format!(".{name}.engram_bak_{}", Uuid::new_v4().simple()));
            if let Err(e) = fs::rename(target, &bak) {
                let _ = fs::remove_file(&tmp_path);
                return Err(InsightsStoreError::Io(redact_diagnostic(&e.to_string())));
            }
            backup = Some(bak);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(InsightsStoreError::Io(redact_diagnostic(&e.to_string())));
        }
    }

    if let Err(e) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        if let Some(ref bak) = backup {
            let _ = fs::rename(bak, target);
        }
        return Err(InsightsStoreError::Io(redact_diagnostic(&e.to_string())));
    }
    if let Some(bak) = backup {
        let _ = fs::remove_file(bak);
    }
    Ok(())
}

pub(crate) fn csv_escape_text(val: &str) -> String {
    let trimmed = val.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{FEFF}');
    let is_plain_negative_num = trimmed.starts_with('-') && {
        let rest = &trimmed[1..];
        let mut parts = rest.split('.');
        match (parts.next(), parts.next(), parts.next()) {
            (Some(int_p), None, None) => {
                !int_p.is_empty() && int_p.bytes().all(|b| b.is_ascii_digit())
            }
            (Some(int_p), Some(frac_p), None) => {
                !int_p.is_empty()
                    && !frac_p.is_empty()
                    && int_p.bytes().all(|b| b.is_ascii_digit())
                    && frac_p.bytes().all(|b| b.is_ascii_digit())
            }
            _ => false,
        }
    };
    let needs_prefix = val
        .chars()
        .next()
        .map(|c| matches!(c, '\t' | '\r' | '\n'))
        .unwrap_or(false)
        || trimmed
            .chars()
            .next()
            .map(|c| matches!(c, '=' | '+' | '@') || (c == '-' && !is_plain_negative_num))
            .unwrap_or(false);
    let safe = if needs_prefix {
        format!("'{val}")
    } else {
        val.to_string()
    };
    if safe.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", safe.replace('"', "\"\""))
    } else {
        safe
    }
}

pub(crate) fn csv_opt_text(val: &Option<String>) -> String {
    match val {
        Some(s) => csv_escape_text(s),
        None => String::new(),
    }
}

pub(crate) fn csv_opt_u64(val: Option<u64>) -> String {
    match val {
        Some(n) => n.to_string(),
        None => String::new(),
    }
}

pub(crate) fn csv_opt_f64(val: Option<f64>) -> String {
    match val {
        Some(n) if n.is_finite() => format!("{n:.3}"),
        _ => String::new(),
    }
}

pub(crate) fn csv_opt_bool(val: Option<bool>) -> String {
    match val {
        Some(true) => "true".to_string(),
        Some(false) => "false".to_string(),
        None => String::new(),
    }
}

/// Export persisted sessions in stable JSON or CSV format without mutating the DB.
#[allow(clippy::too_many_arguments)]
pub fn export_stats(
    root: &Path,
    format: &str,
    output: &Path,
    force: bool,
    status_filter: Option<&str>,
    since: Option<&str>,
    offset: usize,
    limit: usize,
) -> Result<ExportResult, InsightsStoreError> {
    export_stats_filtered(
        root,
        format,
        output,
        force,
        None,
        status_filter,
        since,
        offset,
        limit,
    )
}

/// Export persisted sessions filtered consistently by session, status, start time, and page window.
/// Embedded `agent_events` in JSON exports are restricted strictly to the selected `sessions` page.
#[allow(clippy::too_many_arguments)]
pub fn export_stats_filtered(
    root: &Path,
    format: &str,
    output: &Path,
    force: bool,
    session_filter: Option<&str>,
    status_filter: Option<&str>,
    since: Option<&str>,
    offset: usize,
    limit: usize,
) -> Result<ExportResult, InsightsStoreError> {
    let fmt = format.trim().to_ascii_lowercase();
    if fmt != "json" && fmt != "csv" {
        return Err(InsightsStoreError::Validation(format!(
            "Unsupported export format '{format}'; expected 'json' or 'csv'"
        )));
    }
    if limit == 0 {
        return Err(InsightsStoreError::Validation("limit must be >= 1".into()));
    }
    validate_status_filter(status_filter)?;
    let target = validate_export_path(root, output, force)?;
    let since_norm = validate_optional_rfc3339(since)?;
    let cfg = InsightsConfig::load(root);

    let (total_matching, details, agent_events, agent_events_truncated) = match open_readonly(root)?
    {
        None => (0u64, Vec::new(), None, None),
        Some(conn) => {
            let (total, rows) = query_sessions_bounded(
                &conn,
                session_filter,
                status_filter,
                since_norm.as_deref(),
                offset,
                limit,
            )?;
            let mut seen_invoice_bindings = BTreeSet::new();
            let mut dets = Vec::with_capacity(rows.len());
            for row in rows {
                dets.push(build_session_detail_from_conn(
                    &conn,
                    row,
                    10_000,
                    &mut seen_invoice_bindings,
                )?);
            }
            const MAX_EXPORT_AGENT_EVENTS: usize = 100_000;
            let (opt_agent, opt_trunc) = if fmt == "json" {
                let selected_ids: BTreeSet<&str> =
                    dets.iter().map(|d| d.session.session_id.as_str()).collect();
                let mut a_events =
                    crate::insights::agent_report::load_validated_agent_events_for_sessions(
                        &conn,
                        &selected_ids,
                        Some(MAX_EXPORT_AGENT_EVENTS + 1),
                    )?;
                let truncated = a_events.len() > MAX_EXPORT_AGENT_EVENTS;
                if truncated {
                    a_events.truncate(MAX_EXPORT_AGENT_EVENTS);
                }
                if a_events.is_empty() {
                    (None, None)
                } else {
                    (Some(a_events), Some(truncated))
                }
            } else {
                (None, None)
            };
            (total, dets, opt_agent, opt_trunc)
        }
    };

    let bytes = if fmt == "json" {
        let bundle = StatsExportBundle {
            schema_version: STATS_EXPORT_SCHEMA_VERSION.to_string(),
            exported_at_utc: Utc::now().to_rfc3339(),
            tracking_enabled: cfg.config.enabled,
            retention_days: cfg.config.retention_days,
            total_matching_sessions: total_matching,
            offset,
            limit: limit.clamp(1, 1000),
            sessions: details.clone(),
            agent_events,
            agent_events_truncated,
        };
        serde_json::to_vec_pretty(&bundle)
            .map_err(|e| InsightsStoreError::Validation(e.to_string()))?
    } else {
        let mut csv = String::from(
            "schema_version,record_type,session_id,repo_id,runtime_id,status,incomplete_reason,started_at,ended_at,e2e_duration_ms,dropped_events_count,effective_engram_overhead_ms,span_count,mcp_call_count,evidence_level,source_kind,provider,model_id,uncached_input_tokens,cache_read_input_tokens,cache_write_input_tokens,output_tokens,derived_total_input_tokens,provider_reported_total_tokens,currency,estimated_total_cost_micros,estimated_unavailable_reason,cost_evidence,is_estimate,invoice_verified,provider_billed_cost_micros,billing_amount_trust_boundary,pricing_source,usage_sha256,pricing_sha256,measured_at\n",
        );
        for d in &details {
            // Use SQL-counted `mcp_call_count` (never derived from truncated `spans` slice).
            let base_prefix = format!(
                "{},session,{},{},{},{},{},{},{},{},{},{},{},{}",
                STATS_EXPORT_SCHEMA_VERSION,
                csv_escape_text(&d.session.session_id),
                csv_escape_text(&d.session.repo_id),
                csv_escape_text(&d.session.runtime_id),
                csv_escape_text(&d.session.status),
                csv_opt_text(&d.session.incomplete_reason),
                csv_escape_text(&d.session.started_at),
                csv_opt_text(&d.session.ended_at),
                csv_opt_f64(d.session.e2e_duration_ms),
                d.session.dropped_events_count,
                csv_opt_f64(d.effective_engram_overhead_ms),
                d.spans_total,
                d.mcp_call_count,
            );
            let write_csv_row = |csv: &mut String,
                                 tm: Option<&TokenMeasurementSummary>,
                                 cr: Option<&CostRecordSummary>| {
                csv.push_str(&base_prefix);
                csv.push(',');
                csv.push_str(
                    &tm.map(|m| csv_escape_text(&m.evidence_level))
                        .or_else(|| cr.map(|c| csv_escape_text(&c.input_usage_evidence_level)))
                        .unwrap_or_default(),
                );
                csv.push(',');
                csv.push_str(match (tm.is_some(), cr.is_some()) {
                    (true, true) => "insights_token_and_cost",
                    (true, false) => "insights_token_measurements",
                    (false, true) => "insights_cost_records",
                    (false, false) => "",
                });
                csv.push(',');
                csv.push_str(&tm.map(|m| csv_opt_text(&m.provider)).unwrap_or_default());
                csv.push(',');
                csv.push_str(&tm.map(|m| csv_opt_text(&m.model_id)).unwrap_or_default());
                csv.push(',');
                csv.push_str(
                    &tm.map(|m| csv_opt_u64(m.uncached_input_tokens))
                        .unwrap_or_default(),
                );
                csv.push(',');
                csv.push_str(
                    &tm.map(|m| csv_opt_u64(m.cache_read_input_tokens))
                        .unwrap_or_default(),
                );
                csv.push(',');
                csv.push_str(
                    &tm.map(|m| csv_opt_u64(m.cache_write_input_tokens))
                        .unwrap_or_default(),
                );
                csv.push(',');
                csv.push_str(&tm.map(|m| csv_opt_u64(m.output_tokens)).unwrap_or_default());
                csv.push(',');
                csv.push_str(
                    &tm.map(|m| csv_opt_u64(m.derived_total_input_tokens))
                        .unwrap_or_default(),
                );
                csv.push(',');
                csv.push_str(
                    &tm.map(|m| csv_opt_u64(m.provider_reported_total_tokens))
                        .unwrap_or_default(),
                );
                csv.push(',');
                csv.push_str(&cr.map(|c| csv_escape_text(&c.currency)).unwrap_or_default());
                csv.push(',');
                csv.push_str(
                    &cr.map(|c| csv_opt_u64(c.estimated_total_cost_micros))
                        .unwrap_or_default(),
                );
                csv.push(',');
                csv.push_str(
                    &cr.map(|c| csv_opt_text(&c.estimated_unavailable_reason))
                        .unwrap_or_default(),
                );
                csv.push(',');
                csv.push_str(
                    &cr.map(|c| csv_escape_text(&c.cost_evidence))
                        .unwrap_or_default(),
                );
                csv.push(',');
                csv.push_str(
                    &cr.map(|c| csv_opt_bool(Some(c.is_estimate)))
                        .unwrap_or_default(),
                );
                csv.push(',');
                csv.push_str(
                    &cr.map(|c| csv_opt_bool(Some(c.invoice_verified)))
                        .unwrap_or_default(),
                );
                csv.push(',');
                csv.push_str(
                    &cr.map(|c| csv_opt_u64(c.provider_billed_cost_micros))
                        .unwrap_or_default(),
                );
                csv.push(',');
                csv.push_str(
                    &cr.map(|c| csv_opt_text(&c.billing_amount_trust_boundary))
                        .unwrap_or_default(),
                );
                csv.push(',');
                csv.push_str(
                    &cr.map(|c| csv_opt_text(&c.pricing_source))
                        .unwrap_or_default(),
                );
                csv.push(',');
                csv.push_str(
                    &tm.map(|m| csv_escape_text(&m.usage_sha256))
                        .or_else(|| cr.map(|c| csv_escape_text(&c.usage_sha256)))
                        .unwrap_or_default(),
                );
                csv.push(',');
                csv.push_str(
                    &cr.map(|c| csv_escape_text(&c.pricing_sha256))
                        .unwrap_or_default(),
                );
                csv.push(',');
                csv.push_str(
                    &tm.map(|m| csv_escape_text(&m.measured_at))
                        .or_else(|| cr.map(|c| csv_escape_text(&c.measured_at)))
                        .unwrap_or_default(),
                );
                csv.push('\n');
            };

            if d.token_measurements.is_empty() && d.cost_records.is_empty() {
                csv.push_str(&base_prefix);
                csv.push_str(",,,,,,,,,,,,,,,,,,,,,,\n");
            } else {
                // Join strictly by `measurement_id` (NEVER by array index) so unlinked costs
                // cannot be misattributed to unrelated token measurements.
                let tok_ids: BTreeSet<&str> = d
                    .token_measurements
                    .iter()
                    .map(|m| m.measurement_id.as_str())
                    .collect();
                let mut costs_by_mid: BTreeMap<&str, Vec<&CostRecordSummary>> = BTreeMap::new();
                let mut orphan_costs: Vec<&CostRecordSummary> = Vec::new();
                for cr in &d.cost_records {
                    match cr.measurement_id.as_deref() {
                        Some(mid) if tok_ids.contains(mid) => {
                            costs_by_mid.entry(mid).or_default().push(cr);
                        }
                        _ => orphan_costs.push(cr),
                    }
                }
                for tm in &d.token_measurements {
                    match costs_by_mid.get(tm.measurement_id.as_str()) {
                        Some(linked) => {
                            for cr in linked {
                                write_csv_row(&mut csv, Some(tm), Some(*cr));
                            }
                        }
                        None => write_csv_row(&mut csv, Some(tm), None),
                    }
                }
                for cr in orphan_costs {
                    write_csv_row(&mut csv, None, Some(cr));
                }
            }
        }
        csv.into_bytes()
    };

    let bytes_written = bytes.len() as u64;
    atomic_write_bytes(&target, &bytes, force)?;
    Ok(ExportResult {
        schema_version: STATS_EXPORT_SCHEMA_VERSION.to_string(),
        format: fmt,
        output_path: target.display().to_string(),
        sessions_exported: details.len(),
        bytes_written,
    })
}

/// Atomically set `insights.enabled` (and optionally `retention_days`) in `.engram/config.yaml`,
/// preserving all unrelated top-level YAML keys. Disabling preserves historical `insights.db`.
pub fn set_insights_enabled(
    root: &Path,
    enabled: bool,
    retention_days: Option<u32>,
) -> Result<InsightsStatusReport, InsightsStoreError> {
    if let Some(days) = retention_days
        && !(MIN_RETENTION_DAYS..=MAX_RETENTION_DAYS).contains(&days)
    {
        return Err(InsightsStoreError::Validation(format!(
            "retention_days ({days}) must be within {MIN_RETENTION_DAYS}..={MAX_RETENTION_DAYS}"
        )));
    }
    let dir = root.join(".engram");
    fs::create_dir_all(&dir)
        .map_err(|e| InsightsStoreError::Io(redact_diagnostic(&e.to_string())))?;
    let yaml_path = if dir.join("config.yaml").is_file() {
        dir.join("config.yaml")
    } else if dir.join("config.yml").is_file() {
        dir.join("config.yml")
    } else {
        dir.join("config.yaml")
    };

    let mut doc = if yaml_path.is_file() {
        let content = fs::read_to_string(&yaml_path)
            .map_err(|e| InsightsStoreError::Io(redact_diagnostic(&e.to_string())))?;
        if content.trim().is_empty() {
            YamlValue::Mapping(serde_yaml::Mapping::new())
        } else {
            serde_yaml::from_str::<YamlValue>(&content).map_err(|e| {
                InsightsStoreError::Validation(format!(
                    "Existing config YAML is invalid; refusing to overwrite: {}",
                    redact_diagnostic(&e.to_string())
                ))
            })?
        }
    } else {
        YamlValue::Mapping(serde_yaml::Mapping::new())
    };

    let root_map = doc.as_mapping_mut().ok_or_else(|| {
        InsightsStoreError::Validation("Existing config YAML root must be a mapping".into())
    })?;
    let final_days = match retention_days {
        Some(explicit) => {
            if let Some(v) = root_map.get(YamlValue::String("insights".into()))
                && !v.is_mapping()
            {
                return Err(InsightsStoreError::Validation(
                    "Existing `insights` section in config YAML is not a mapping; refusing to overwrite"
                        .into(),
                ));
            }
            explicit
        }
        None => match root_map.get(YamlValue::String("insights".into())) {
            None => DEFAULT_RETENTION_DAYS,
            Some(v) => {
                let map = v.as_mapping().ok_or_else(|| {
                    InsightsStoreError::Validation(
                        "Existing `insights` section in config YAML is not a mapping; refusing to overwrite"
                            .into(),
                    )
                })?;
                match map.get(YamlValue::String("retention_days".into())) {
                    None => DEFAULT_RETENTION_DAYS,
                    Some(rv) => {
                        let raw = rv.as_u64().ok_or_else(|| {
                            InsightsStoreError::Validation(
                                "Existing `insights.retention_days` is not a valid positive integer; pass --retention-days to fix"
                                    .into(),
                            )
                        })?;
                        let parsed = u32::try_from(raw).map_err(|_| {
                            InsightsStoreError::Validation(format!(
                                "Existing `insights.retention_days` ({raw}) is out of range ({MIN_RETENTION_DAYS}..={MAX_RETENTION_DAYS}); pass --retention-days to fix"
                            ))
                        })?;
                        if !(MIN_RETENTION_DAYS..=MAX_RETENTION_DAYS).contains(&parsed) {
                            return Err(InsightsStoreError::Validation(format!(
                                "Existing `insights.retention_days` ({parsed}) is out of range ({MIN_RETENTION_DAYS}..={MAX_RETENTION_DAYS}); pass --retention-days to fix"
                            )));
                        }
                        parsed
                    }
                }
            }
        },
    };
    let existing_adapters = root_map
        .get(YamlValue::String("insights".into()))
        .and_then(|v| v.as_mapping())
        .and_then(|m| m.get(YamlValue::String("adapters".into())))
        .cloned();
    let mut insights_map = serde_yaml::Mapping::new();
    insights_map.insert(
        YamlValue::String("enabled".into()),
        YamlValue::Bool(enabled),
    );
    insights_map.insert(
        YamlValue::String("retention_days".into()),
        YamlValue::Number(serde_yaml::Number::from(final_days)),
    );
    if let Some(adapters_val) = existing_adapters {
        insights_map.insert(YamlValue::String("adapters".into()), adapters_val);
    }
    root_map.insert(
        YamlValue::String("insights".into()),
        YamlValue::Mapping(insights_map),
    );

    let out =
        serde_yaml::to_string(&doc).map_err(|e| InsightsStoreError::Validation(e.to_string()))?;
    atomic_write_bytes(&yaml_path, out.as_bytes(), true)?;
    Ok(insights_status(root))
}

/// Purge only `.engram/insights.db` and its WAL/SHM sidecars; requires explicit confirmation.
pub fn purge_insights_confirmed(
    root: &Path,
    confirm: bool,
) -> Result<PurgeFilesReport, InsightsStoreError> {
    if !confirm {
        return Err(InsightsStoreError::Validation(
            "Purge is destructive and requires explicit `--confirm` to delete `.engram/insights.db`{,-wal,-shm}".into(),
        ));
    }
    purge_insights_files(root)
}

fn fmt_opt_u64(v: Option<u64>) -> String {
    v.map(|n| n.to_string())
        .unwrap_or_else(|| "UNAVAILABLE".into())
}

fn fmt_opt_ms(v: Option<f64>) -> String {
    v.map(|n| format!("{n:.2} ms"))
        .unwrap_or_else(|| "UNAVAILABLE".into())
}

fn fmt_micros(v: Option<u64>, currency: &str) -> String {
    match v {
        Some(m) => format!(
            "{currency} {:.6}",
            MicroDollars::from_micros(m).0 as f64 / 1_000_000.0
        ),
        None => "UNAVAILABLE".into(),
    }
}

/// Human-readable renderer for `engram stats`.
pub fn format_stats_summary(report: &StatsSummaryReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Engram Efficiency Insights (schema v{})\n",
        report.schema_version
    ));
    out.push_str(&format!(
        "  Tracking:   {} (source: {})\n",
        if report.tracking_enabled {
            "ENABLED"
        } else {
            "DISABLED"
        },
        report.config_source
    ));
    if let Some(ref d) = report.config_diagnostic {
        out.push_str(&format!("  Config err: {d}\n"));
    }
    out.push_str(&format!(
        "  Database:   {}\n",
        if report.database_available {
            ".engram/insights.db (available)"
        } else {
            "not created"
        }
    ));
    out.push_str(&format!("  Coverage:   {}\n", report.measurement_coverage));
    if report.invoice_evidence_trust_boundary != "NONE" {
        out.push_str(&format!(
            "  Invoice TB: {}\n",
            report.invoice_evidence_trust_boundary
        ));
    }
    out.push_str(&format!("  Retention:  {} days\n", report.retention_days));
    if report.database_available {
        let s = &report.sessions;
        out.push_str(&format!(
            "  Sessions:   {} total | {} completed | {} partial | {} incomplete | {} active | {} failed | {} cancelled | {} dropped events\n",
            s.total,
            s.completed,
            s.partial,
            s.incomplete,
            s.active,
            s.infrastructure_failure,
            s.cancelled,
            s.dropped_events_total
        ));
        if report.excluded_non_completed_sessions_from_aggregates > 0 {
            out.push_str(&format!(
                "  Note:       {} non-completed session(s) excluded from primary aggregates\n",
                report.excluded_non_completed_sessions_from_aggregates
            ));
        }
        out.push_str(&format!(
            "  Overhead:   {}\n",
            fmt_opt_ms(report.effective_engram_overhead_ms)
        ));
        out.push_str("\nOperations (completed sessions, RUNTIME_MEASURED):\n");
        for (label, op) in [
            ("MCP calls", &report.engram_mcp_calls),
            ("Context build", &report.context_build_ops),
            ("Indexing", &report.indexing_ops),
            ("Change Guard", &report.guard_validate_ops),
        ] {
            match op {
                Some(o) => {
                    let mut extra = String::new();
                    if let Some(ch) = o.cache_hit_count {
                        extra.push_str(&format!(", cache_hits={ch}"));
                    }
                    if let Some(bk) = o.blocked_count {
                        extra.push_str(&format!(", blocked={bk}"));
                    }
                    out.push_str(&format!(
                        "  - {label:<14} count={}, errors={}{extra}, mean={}, p50={}, p95={}\n",
                        o.count,
                        o.error_count,
                        fmt_opt_ms(o.mean_duration_ms),
                        fmt_opt_ms(o.p50_duration_ms),
                        fmt_opt_ms(o.p95_duration_ms)
                    ));
                }
                None => out.push_str(&format!("  - {label:<14} UNAVAILABLE (none recorded)\n")),
            }
        }
        out.push_str("\nToken Measurements (by evidence level, completed sessions):\n");
        if report.token_measurements_by_evidence.is_empty() {
            out.push_str("  - UNAVAILABLE (none recorded)\n");
        } else {
            for g in &report.token_measurements_by_evidence {
                out.push_str(&format!(
                    "  - {} (n={}): uncached_in={}, cache_read={}, cache_write={}, output={}, derived_in={}, provider_total={}, ctx_retrieved={}, ctx_excluded={}\n",
                    g.evidence_level,
                    g.measurement_count,
                    fmt_opt_u64(g.uncached_input_tokens),
                    fmt_opt_u64(g.cache_read_input_tokens),
                    fmt_opt_u64(g.cache_write_input_tokens),
                    fmt_opt_u64(g.output_tokens),
                    fmt_opt_u64(g.derived_total_input_tokens),
                    fmt_opt_u64(g.provider_reported_total_tokens),
                    fmt_opt_u64(g.context_retrieved_tokens),
                    fmt_opt_u64(g.context_excluded_tokens),
                ));
            }
        }
        out.push_str("\nCosts (by currency, estimates separate from invoices):\n");
        if report.costs_by_currency.is_empty() {
            out.push_str("  - UNAVAILABLE (none recorded)\n");
        } else {
            for c in report.costs_by_currency.values() {
                out.push_str(&format!(
                    "  - {}: pricing_estimate={} (n={}, unavail={}, is_estimate=true, invoice_verified=false) | externally_asserted_invoice={} (n={}; structurally validated offline only)\n",
                    c.currency,
                    fmt_micros(c.pricing_estimate_total_micros, &c.currency),
                    c.pricing_estimate_count,
                    c.pricing_estimate_unavailable_count,
                    fmt_micros(c.invoice_verified_total_micros, &c.currency),
                    c.invoice_verified_count,
                ));
            }
        }
    }
    if !report.missing_telemetry_categories.is_empty() {
        out.push_str(&format!(
            "\nMissing telemetry categories: {}\n",
            report.missing_telemetry_categories.join(", ")
        ));
    }
    if let Some(ref note) = report.note {
        out.push_str(&format!("\n{note}\n"));
    }
    out
}

/// Human-readable renderer for `engram stats session`.
pub fn format_session_detail(report: &SessionDetailReport) -> String {
    let s = &report.session;
    let mut out = String::new();
    out.push_str(&format!(
        "Session {} (schema v{})\n",
        s.session_id, report.schema_version
    ));
    out.push_str(&format!(
        "  Runtime:     {} | Arm: {}\n",
        s.runtime_id, s.arm
    ));
    out.push_str(&format!("  Status:      {}\n", s.status));
    if let Some(ref r) = s.incomplete_reason {
        out.push_str(&format!("  Reason:      {r}\n"));
    }
    out.push_str(&format!(
        "  Started:     {} | Ended: {}\n",
        s.started_at,
        s.ended_at.as_deref().unwrap_or("UNAVAILABLE")
    ));
    out.push_str(&format!(
        "  Duration:    {} | Overhead: {} | Dropped: {}\n",
        fmt_opt_ms(s.e2e_duration_ms),
        fmt_opt_ms(report.effective_engram_overhead_ms),
        s.dropped_events_count
    ));
    out.push_str(&format!(
        "  Spans:       {} (shown {}{})\n",
        report.spans_total,
        report.spans.len(),
        if report.spans_truncated {
            ", truncated"
        } else {
            ""
        }
    ));
    for sp in &report.spans {
        out.push_str(&format!(
            "    - [{}] {} tool={} status={} dur={}\n",
            sp.span_kind,
            sp.origin,
            sp.tool_name.as_deref().unwrap_or("-"),
            sp.status,
            fmt_opt_ms(sp.duration_ms)
        ));
    }
    out.push_str(&format!(
        "  Tokens:      {} row(s)\n",
        report.token_measurements.len()
    ));
    for t in &report.token_measurements {
        out.push_str(&format!(
            "    - [{}] model={} uncached_in={} cache_read={} cache_write={} out={} derived_in={}\n",
            t.evidence_level,
            t.model_id.as_deref().unwrap_or("-"),
            fmt_opt_u64(t.uncached_input_tokens),
            fmt_opt_u64(t.cache_read_input_tokens),
            fmt_opt_u64(t.cache_write_input_tokens),
            fmt_opt_u64(t.output_tokens),
            fmt_opt_u64(t.derived_total_input_tokens),
        ));
    }
    out.push_str(&format!(
        "  Costs:       {} row(s)\n",
        report.cost_records.len()
    ));
    for c in &report.cost_records {
        let tb = c
            .billing_amount_trust_boundary
            .as_deref()
            .map(|t| format!(" trust_boundary={t}"))
            .unwrap_or_default();
        out.push_str(&format!(
            "    - [{} | is_estimate={} | invoice_verified={}] est={} billed={}{tb} source={}\n",
            c.cost_evidence,
            c.is_estimate,
            c.invoice_verified,
            fmt_micros(c.estimated_total_cost_micros, &c.currency),
            fmt_micros(c.provider_billed_cost_micros, &c.currency),
            c.pricing_source.as_deref().unwrap_or("-"),
        ));
    }
    out
}

fn fmt_signed_metric(m: &crate::insights::evidence::MetricValue<i128>) -> String {
    match m {
        crate::insights::evidence::MetricValue::Available { value } => {
            if *value > 0 {
                format!("+{value}")
            } else {
                value.to_string()
            }
        }
        crate::insights::evidence::MetricValue::Unavailable { reason, .. } => {
            format!("UNAVAILABLE ({reason})")
        }
    }
}

fn fmt_ratio(r: &crate::insights::evidence::RatioMetric) -> String {
    let num = r
        .numerator
        .map(|n| n.to_string())
        .unwrap_or_else(|| "UNAVAILABLE".into());
    let den = r
        .denominator
        .map(|d| d.to_string())
        .unwrap_or_else(|| "UNAVAILABLE".into());
    match &r.percent {
        crate::insights::evidence::MetricValue::Available { value } => {
            format!("{value:.2}% ({num} / {den})")
        }
        crate::insights::evidence::MetricValue::Unavailable { reason, .. } => {
            format!("UNAVAILABLE ({reason}, {num} / {den})")
        }
    }
}

fn fmt_session_status(s: &SessionStatus) -> &'static str {
    match s {
        SessionStatus::Active => "active",
        SessionStatus::Completed => "completed",
        SessionStatus::Partial => "partial",
        SessionStatus::Incomplete => "incomplete",
        SessionStatus::InfrastructureFailure => "infrastructure_failure",
        SessionStatus::Cancelled => "cancelled",
    }
}

/// Human-readable renderer for `engram stats compare`.
pub fn format_compare_report(report: &StatsCompareReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Counterfactual Comparison '{}' (schema v{})\n",
        report.pair_id, report.schema_version
    ));
    out.push_str(&format!(
        "  Control:    {} ({})\n  Treatment:  {} ({})\n",
        report.control_session_id,
        report.evidence_level_control,
        report.treatment_session_id,
        report.evidence_level_treatment
    ));
    match &report.evaluation {
        PairEvaluationResult::Valid(v) => {
            out.push_str("  Outcome:    VALID\n");
            out.push_str(&format!(
                "  Input tok:  control={} -> treatment={} | saved={} | pct={}\n",
                fmt_opt_u64(report.control_input_tokens),
                fmt_opt_u64(report.treatment_input_tokens),
                fmt_signed_metric(&v.net_input_tokens_saved.value),
                fmt_ratio(&v.input_token_savings_percent)
            ));
            out.push_str(&format!(
                "  Billed tok: output(c={}, t={}), cache_read(c={}, t={}), cache_write(c={}, t={}) | saved={} | pct={}\n",
                fmt_opt_u64(report.control_output_tokens),
                fmt_opt_u64(report.treatment_output_tokens),
                fmt_opt_u64(report.control_cache_read_tokens),
                fmt_opt_u64(report.treatment_cache_read_tokens),
                fmt_opt_u64(report.control_cache_write_tokens),
                fmt_opt_u64(report.treatment_cache_write_tokens),
                fmt_signed_metric(&v.net_billed_tokens_saved.value),
                fmt_ratio(&v.billed_token_savings_percent)
            ));
            let c_cur = report.control_currency.as_deref().unwrap_or("USD");
            let t_cur = report.treatment_currency.as_deref().unwrap_or(c_cur);
            let est_tag = if report.control_estimated_cost_micros.is_some()
                || report.treatment_estimated_cost_micros.is_some()
            {
                " (is_estimate=true, NOT invoice-verified)"
            } else {
                ""
            };
            out.push_str(&format!(
                "  Est cost:   control={} -> treatment={} | delta_micros={}{est_tag}\n",
                fmt_micros(report.control_estimated_cost_micros, c_cur),
                fmt_micros(report.treatment_estimated_cost_micros, t_cur),
                fmt_signed_metric(&v.estimated_cost_savings_micros.value)
            ));
        }
        PairEvaluationResult::Incomplete {
            control_status,
            treatment_status,
            reason,
            ..
        } => {
            out.push_str(&format!(
                "  Outcome:    EXCLUDED (INCOMPLETE) — control={}, treatment={}, reason={reason}\n",
                fmt_session_status(control_status),
                fmt_session_status(treatment_status)
            ));
        }
        PairEvaluationResult::Incompatible { reasons, .. } => {
            let list: Vec<String> = reasons.iter().map(ToString::to_string).collect();
            out.push_str(&format!(
                "  Outcome:    EXCLUDED (INCOMPATIBLE) — reasons: {}\n",
                list.join(", ")
            ));
        }
    }
    out.push_str(&format!("\n{}\n", report.disclaimer));
    out
}

/// Human-readable renderer for `engram stats explain`.
pub fn format_explain_report(report: &StatsExplainReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Engram Efficiency Insights Metric Reference (schema v{})\n\n",
        report.schema_version
    ));
    out.push_str(&format!("{}\n\n", report.billing_verification_note));
    out.push_str("Disjoint Request & Tool Lifecycle Counts:\n");
    for line in &report.lifecycle_distinctions {
        out.push_str(&format!("  {line}\n"));
    }
    out.push_str("\nMetrics:\n");
    for m in &report.metrics {
        out.push_str(&format!(
            "\n  {}\n    Meaning:     {}\n    Source:      {}\n    Evidence:    {} ({})\n    Formula:     {}\n    Limitations: {}\n",
            m.metric, m.meaning, m.source, m.evidence_level, m.classification, m.formula, m.limitations
        ));
    }
    out
}
