//! Phase 4D/4E agent telemetry adapter management, ingestion, reconciliation,
//! efficiency reporting, CSV export, and human-readable formatters.
//!
//! # Guarantees
//! - All read operations open `.engram/insights.db` strictly read-only and never create
//!   `.engram/` or `insights.db`; v1 databases (without `insights_agent_events`) degrade cleanly.
//! - Adapter enablement and ingestion are strictly opt-in (require BOTH global `insights.enabled`
//!   AND `insights.adapters.<id>.enabled`, with `ENGRAM_INSIGHTS` kill switch winning always).
//! - Missing telemetry remains `None` / `UNAVAILABLE`, never fabricated as `0`.
//! - `PROVIDER_VERIFIED` and `LOCALLY_TOKENIZED` tokens are never summed together.
//! - Estimates, host-reported costs, and externally asserted invoice amounts remain isolated.

use crate::insights::accounting::calculate_token_savings;
use crate::insights::agent::{
    AGENT_TELEMETRY_SCHEMA_VERSION, AdapterDescriptor, AdapterSupportStatus, AgentEventEvidence,
    AgentEventType, AgentIngestReport, AgentPurgeReport, AgentTelemetryEvent,
    MAX_AGENT_EVENT_BYTES, ParseLineOutcome, find_adapter_descriptor, known_adapters,
    read_bounded_line, resolve_implemented_adapter,
};
use crate::insights::config::{
    DEFAULT_RETENTION_DAYS, InsightsConfig, MAX_RETENTION_DAYS, MIN_RETENTION_DAYS,
};
use crate::insights::evidence::{
    EvidenceLevel, MeasurementSource, MetricValue, RatioMetric, UnavailableReason,
};
use crate::insights::privacy::redact_diagnostic;
use crate::insights::report::{
    ExportResult, OFFLINE_INVOICE_TRUST_BOUNDARY, STATS_EXPORT_SCHEMA_VERSION,
    STATS_REPORT_SCHEMA_VERSION, StatsCompareReport, atomic_write_bytes, compare_pair_file,
    csv_escape_text, csv_opt_bool, csv_opt_f64, csv_opt_text, csv_opt_u64, open_readonly,
    validate_export_path, validate_optional_rfc3339,
};
use crate::insights::schema::{ProviderKind, SessionStatus};
use crate::insights::store::{
    ENGRAM_MCP_CALL_SQL_PREDICATE, InsightsStore, InsightsStoreError, PersistOutcome,
    insights_db_path, query_session_effective_overhead_ms, sql_prepare, sql_query_row,
};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_yaml::Value as YamlValue;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufReader};
use std::path::Path;

/// Single adapter status combining static registry info, config enablement, and ingest counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AdapterStatusEntry {
    pub descriptor: AdapterDescriptor,
    pub global_tracking_enabled: bool,
    pub adapter_opted_in: bool,
    pub effective_enabled: bool,
    pub config_source: String,
    pub health: String,
    pub events_stored: u64,
    pub accepted_total: u64,
    pub duplicate_total: u64,
    pub ignored_total: u64,
    pub rejected_total: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_ingest_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AdaptersListReport {
    pub schema_version: String,
    pub global_tracking_enabled: bool,
    pub config_source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_diagnostic: Option<String>,
    pub adapters: Vec<AdapterStatusEntry>,
}

/// Disjoint token sums for a single evidence level (missing buckets remain `None`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTokenTotals {
    pub uncached_input_tokens: Option<u64>,
    pub cache_read_input_tokens: Option<u64>,
    pub cache_write_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cached_output_tokens: Option<u64>,
    /// Derived only when ALL responses at this evidence level reported `uncached_input_tokens`
    /// and any present cache buckets were reported across all responses (never `None -> 0`).
    pub total_input_tokens: Option<u64>,
    pub response_count: u64,
    pub incomplete_token_responses: u64,
}

/// Currency-isolated monetary sum strictly separated by provenance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCurrencyCost {
    pub currency: String,
    pub total_micros: u64,
    pub record_count: u64,
    pub is_estimate: bool,
    pub trust_boundary: String,
}

/// Reconciliation anomaly counts across persisted agent events.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconciliationSummary {
    pub missing_responses: u64,
    pub duplicate_events_logged: u64,
    #[serde(default)]
    pub rejected_lines_logged: u64,
    pub duplicate_events_scope: String,
    pub orphaned_events: u64,
    pub unmatched_retries: u64,
    pub partial_sessions: u64,
    pub inconsistent_timestamps: u64,
    pub invalid_token_accounting: u64,
    pub inconsistent_parent_child: u64,
    pub total_issues: u64,
}

/// Honest visibility coverage summary across the 6 structural telemetry dimensions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TelemetryCoverage {
    pub observed_dimensions: Vec<String>,
    pub missing_dimensions: Vec<String>,
    pub coverage_percent: f64,
    pub is_complete_telemetry: bool,
    pub note: String,
}

/// Full reconciliation report backing `engram stats agent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentStatsReport {
    pub schema_version: String,
    pub database_available: bool,
    pub agent_schema_available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_filter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since_filter: Option<String>,
    pub sessions_observed: u64,
    pub sessions_completed: u64,
    pub sessions_partial_or_incomplete: u64,
    pub events_total: u64,
    pub adapters_seen: Vec<String>,
    pub providers_seen: Vec<String>,
    pub models_seen: Vec<String>,
    // Disjoint lifecycle & request counts (never equated with conversation turns or MCP calls).
    pub model_requests: u64,
    pub successful_model_requests: u64,
    pub failed_model_requests: u64,
    pub model_retries: u64,
    pub model_round_trips: Option<u64>,
    // Disjoint tool-call counts.
    pub total_agent_tool_calls: Option<u64>,
    pub engram_mcp_calls: u64,
    pub other_mcp_calls: u64,
    pub non_mcp_tool_calls: u64,
    pub unclassified_tool_calls: u64,
    pub failed_tool_calls: u64,
    // Side-by-side Engram server-side MCP count & overhead from `insights_spans`.
    pub engram_mcp_server_recorded_calls: Option<u64>,
    pub engram_operation_events: u64,
    pub engram_context_overhead_ms: Option<f64>,
    pub engram_operation_overhead_ms: Option<f64>,
    pub observed_session_duration_ms: Option<f64>,
    // Strictly separated token buckets by evidence level.
    pub provider_verified_tokens: AgentTokenTotals,
    pub locally_tokenized_tokens: AgentTokenTotals,
    // Strictly separated per-response cost sums by currency and trust boundary.
    pub estimated_costs_by_currency: BTreeMap<String, AgentCurrencyCost>,
    pub provider_reported_costs_by_currency: BTreeMap<String, AgentCurrencyCost>,
    pub externally_asserted_costs_by_currency: BTreeMap<String, AgentCurrencyCost>,
    // Session-summary costs (`SESSION_END`) kept strictly separate from per-response costs
    // AND isolated by trust tier (matching the 3 per-response maps above).
    #[serde(default)]
    pub session_summary_estimated_costs_by_currency: BTreeMap<String, AgentCurrencyCost>,
    #[serde(default)]
    pub session_summary_provider_reported_costs_by_currency: BTreeMap<String, AgentCurrencyCost>,
    #[serde(default)]
    pub session_summary_externally_asserted_costs_by_currency: BTreeMap<String, AgentCurrencyCost>,
    // Backwards-compatible currency-keyed legacy summary view. When multiple trust tiers
    // coexist for one currency, sets `is_estimate = true` and
    // `trust_boundary = "MIXED_SESSION_SUMMARY_COSTS_NOT_INVOICE_VERIFIED"`.
    pub session_summary_costs_by_currency: BTreeMap<String, AgentCurrencyCost>,
    // Count of MODEL_RESPONSE / SESSION_END events carrying tokens not aggregated into provider/local totals.
    pub unaggregated_runtime_token_events: u64,
    pub reconciliation: ReconciliationSummary,
    pub telemetry_coverage: TelemetryCoverage,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Separate paired delta for one evidence level (zero mixing of estimates and provider usage).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvidenceTokenDelta {
    pub evidence_level: String,
    pub baseline_input_tokens: Option<u64>,
    pub treatment_input_tokens: Option<u64>,
    pub net_input_tokens_saved: MetricValue<i128>,
    pub input_token_savings_percent: RatioMetric,
    pub baseline_output_tokens: Option<u64>,
    pub treatment_output_tokens: Option<u64>,
    pub net_output_tokens_saved: MetricValue<i128>,
}

/// Baseline-versus-treatment observed agent workflow comparison.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentEfficiencyDelta {
    pub baseline_session_id: String,
    pub treatment_session_id: String,
    pub comparable: bool,
    pub incompatible_reasons: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_verified_delta: Option<EvidenceTokenDelta>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locally_tokenized_delta: Option<EvidenceTokenDelta>,
    pub model_request_delta: Option<i128>,
    pub tool_call_delta: Option<i128>,
    pub disclaimer: String,
}

/// Combined output for `engram stats efficiency`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EfficiencyReport {
    pub schema_version: String,
    pub observed: AgentStatsReport,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_comparison: Option<AgentEfficiencyDelta>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pair_file_comparison: Option<StatsCompareReport>,
    pub disclaimer: String,
}

fn has_agent_events_table(conn: &Connection) -> Result<bool, InsightsStoreError> {
    let cnt: i64 = sql_query_row(
        conn,
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'insights_agent_events'",
        [],
        |r| r.get(0),
    )?;
    Ok(cnt > 0)
}

fn has_ingest_runs_table(conn: &Connection) -> Result<bool, InsightsStoreError> {
    let cnt: i64 = sql_query_row(
        conn,
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'insights_agent_ingest_runs'",
        [],
        |r| r.get(0),
    )?;
    Ok(cnt > 0)
}

fn checked_add_opt(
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

/// Toggle `insights.adapters.<adapter>.enabled` in `.engram/config.yaml`, preserving all
/// unrelated keys. Refuses to enable unimplemented/unsupported adapters.
pub fn set_adapter_enabled(
    root: &Path,
    adapter_id: &str,
    enabled: bool,
) -> Result<AdapterStatusEntry, InsightsStoreError> {
    let id = adapter_id.trim().to_ascii_lowercase();
    let desc = find_adapter_descriptor(&id).ok_or_else(|| {
        InsightsStoreError::Validation(format!(
            "Unknown agent adapter '{adapter_id}'. Run `engram insights adapters` to inspect available adapters."
        ))
    })?;
    if enabled && !desc.implemented {
        return Err(InsightsStoreError::Validation(format!(
            "Refusing to enable adapter '{}' (status: {}; {}).",
            desc.adapter_id,
            desc.support_status.as_str(),
            desc.limitations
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
    let insights_entry = root_map
        .entry(YamlValue::String("insights".into()))
        .or_insert_with(|| YamlValue::Mapping(serde_yaml::Mapping::new()));
    let insights_map = insights_entry.as_mapping_mut().ok_or_else(|| {
        InsightsStoreError::Validation(
            "Existing `insights` section in config YAML is not a mapping; refusing to overwrite"
                .into(),
        )
    })?;
    // Validate existing retention_days if present so we never overwrite invalid config silently.
    if let Some(rv) = insights_map.get(YamlValue::String("retention_days".into())) {
        let parsed = rv
            .as_u64()
            .and_then(|u| u32::try_from(u).ok())
            .filter(|d| (MIN_RETENTION_DAYS..=MAX_RETENTION_DAYS).contains(d))
            .ok_or_else(|| {
                InsightsStoreError::Validation(format!(
                    "Existing `insights.retention_days` is invalid; expected {MIN_RETENTION_DAYS}..={MAX_RETENTION_DAYS}"
                ))
            })?;
        let _ = parsed;
    } else {
        insights_map.insert(
            YamlValue::String("retention_days".into()),
            YamlValue::Number(serde_yaml::Number::from(DEFAULT_RETENTION_DAYS)),
        );
    }
    let adapters_entry = insights_map
        .entry(YamlValue::String("adapters".into()))
        .or_insert_with(|| YamlValue::Mapping(serde_yaml::Mapping::new()));
    let adapters_map = adapters_entry.as_mapping_mut().ok_or_else(|| {
        InsightsStoreError::Validation(
            "Existing `insights.adapters` section is not a mapping; refusing to overwrite".into(),
        )
    })?;
    let mut a_cfg = serde_yaml::Mapping::new();
    a_cfg.insert(
        YamlValue::String("enabled".into()),
        YamlValue::Bool(enabled),
    );
    adapters_map.insert(YamlValue::String(id.clone()), YamlValue::Mapping(a_cfg));

    let out =
        serde_yaml::to_string(&doc).map_err(|e| InsightsStoreError::Validation(e.to_string()))?;
    atomic_write_bytes(&yaml_path, out.as_bytes(), true)?;
    crate::insights::config::InsightsConfig::invalidate_cache(root);

    let rep = list_adapters(root, Some(&id))?;
    rep.adapters
        .into_iter()
        .next()
        .ok_or_else(|| InsightsStoreError::NotFound(format!("Adapter '{id}'")))
}

/// Inspect registered adapters, opt-in configuration, and ingest health strictly read-only.
pub fn list_adapters(
    root: &Path,
    adapter_filter: Option<&str>,
) -> Result<AdaptersListReport, InsightsStoreError> {
    let cfg = InsightsConfig::load(root);
    let filter_norm = adapter_filter.map(|s| s.trim().to_ascii_lowercase());
    if let Some(ref f) = filter_norm
        && find_adapter_descriptor(f).is_none()
    {
        return Err(InsightsStoreError::NotFound(format!(
            "Unknown agent adapter '{f}'"
        )));
    }

    type IngestStatTuple = (u64, u64, u64, u64, Option<String>, Option<String>);
    let mut stored_counts: HashMap<String, u64> = HashMap::new();
    let mut ingest_stats: HashMap<String, IngestStatTuple> = HashMap::new();
    let mut db_error: Option<String> = None;

    if insights_db_path(root).is_file() {
        match open_readonly(root) {
            Ok(Some(conn)) => {
                if has_agent_events_table(&conn)? {
                    let mut stmt = sql_prepare(
                        &conn,
                        "SELECT source_adapter, COUNT(*) FROM insights_agent_events GROUP BY source_adapter",
                    )?;
                    let rows =
                        stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
                    for row in rows {
                        let (aid, cnt) = row?;
                        stored_counts.insert(aid, cnt.max(0) as u64);
                    }
                }
                if has_ingest_runs_table(&conn)? {
                    let mut stmt = sql_prepare(
                        &conn,
                        "SELECT adapter_id,
                                COALESCE(SUM(accepted_count),0),
                                COALESCE(SUM(duplicate_count),0),
                                COALESCE(SUM(ignored_count),0),
                                COALESCE(SUM(rejected_count),0),
                                MAX(recorded_at)
                         FROM insights_agent_ingest_runs
                         GROUP BY adapter_id",
                    )?;
                    let rows = stmt.query_map([], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, i64>(2)?,
                            r.get::<_, i64>(3)?,
                            r.get::<_, i64>(4)?,
                            r.get::<_, Option<String>>(5)?,
                        ))
                    })?;
                    for row in rows {
                        let (aid, a, d, ig, rej, last_at) = row?;
                        let last_err: Option<String> = sql_query_row(
                            &conn,
                            "SELECT last_error_code FROM insights_agent_ingest_runs
                             WHERE adapter_id = ?1 AND last_error_code IS NOT NULL
                             ORDER BY id DESC LIMIT 1",
                            params![aid],
                            |r| r.get(0),
                        )
                        .optional()?
                        .flatten();
                        ingest_stats.insert(
                            aid,
                            (
                                a.max(0) as u64,
                                d.max(0) as u64,
                                ig.max(0) as u64,
                                rej.max(0) as u64,
                                last_at,
                                last_err,
                            ),
                        );
                    }
                }
            }
            Ok(None) => {}
            Err(e) => {
                db_error = Some(redact_diagnostic(&e.to_string()));
            }
        }
    }

    let adapters = known_adapters()
        .into_iter()
        .filter(|d| filter_norm.as_deref().is_none_or(|f| d.adapter_id == f))
        .map(|d| {
            let aid = d.adapter_id;
            let opted_in = cfg.config.adapters.get(aid).is_some_and(|c| c.enabled);
            let effective_enabled = d.implemented && cfg.config.adapter_enabled(aid);
            let (acc, dup, ign, rej, last_at, last_err) =
                ingest_stats.remove(aid).unwrap_or((0, 0, 0, 0, None, None));
            let health = if !d.implemented {
                match d.support_status {
                    AdapterSupportStatus::Unsupported => "UNSUPPORTED",
                    _ => "NOT_VERIFIABLE",
                }
            } else if db_error.is_some() {
                "DB_ERROR"
            } else if !effective_enabled {
                "DISABLED"
            } else if rej > 0 {
                "DEGRADED_REJECTIONS_SEEN"
            } else {
                "READY"
            };
            AdapterStatusEntry {
                events_stored: stored_counts.get(aid).copied().unwrap_or(0),
                global_tracking_enabled: cfg.config.enabled,
                adapter_opted_in: opted_in,
                effective_enabled,
                config_source: cfg.source.to_string(),
                health: health.to_string(),
                accepted_total: acc,
                duplicate_total: dup,
                ignored_total: ign,
                rejected_total: rej,
                last_ingest_at: last_at,
                last_error_code: last_err,
                descriptor: d,
            }
        })
        .collect();

    Ok(AdaptersListReport {
        schema_version: AGENT_TELEMETRY_SCHEMA_VERSION.to_string(),
        global_tracking_enabled: cfg.config.enabled,
        config_source: cfg.source.to_string(),
        config_diagnostic: cfg.diagnostic.or(db_error),
        adapters,
    })
}

/// Strictly opt-in local JSONL ingestion (`input = "-"` reads stdin).
/// Fails closed when disabled, kill-switched, unknown, oversized, or invalid.
pub fn ingest_agent_events_file(
    root: &Path,
    adapter_id: &str,
    input: &str,
) -> Result<AgentIngestReport, InsightsStoreError> {
    let adapter =
        resolve_implemented_adapter(adapter_id).map_err(InsightsStoreError::Validation)?;
    let aid = adapter.adapter_id();
    let cfg = InsightsConfig::load(root);
    if !cfg.config.enabled {
        return Err(InsightsStoreError::Validation(format!(
            "Efficiency Insights tracking is disabled (source: {}). Run `engram insights enable` first.",
            cfg.source
        )));
    }
    if !cfg.config.adapter_enabled(aid) {
        return Err(InsightsStoreError::Validation(format!(
            "Adapter '{aid}' is disabled by default. Run `engram insights adapter enable {aid}` first."
        )));
    }

    let mut report = AgentIngestReport {
        schema_version: AGENT_TELEMETRY_SCHEMA_VERSION.to_string(),
        adapter_id: aid.to_string(),
        lines_read: 0,
        accepted_events: 0,
        duplicate_events: 0,
        ignored_lines: 0,
        rejected_lines: 0,
        errors: Vec::new(),
    };
    let mut store = InsightsStore::open(root)?;

    let mut process_reader = |mut reader: Box<dyn io::BufRead>| {
        let mut buf = Vec::with_capacity(4096);
        loop {
            match read_bounded_line(&mut reader, &mut buf, MAX_AGENT_EVENT_BYTES) {
                Ok(None) => break,
                Ok(Some(line)) => {
                    if line.trim().is_empty() {
                        continue;
                    }
                    report.lines_read += 1;
                    match adapter.parse_line(&line) {
                        Ok(ParseLineOutcome::Ignored { .. }) => {
                            report.ignored_lines += 1;
                        }
                        Ok(ParseLineOutcome::Events(events)) => {
                            let mut line_had_err = false;
                            for ev in events {
                                match store.record_agent_event(root, &ev) {
                                    Ok(PersistOutcome::Inserted) => report.accepted_events += 1,
                                    Ok(PersistOutcome::DuplicateIgnored) => {
                                        report.duplicate_events += 1;
                                    }
                                    Err(e) => {
                                        line_had_err = true;
                                        if report.errors.len() < 32 {
                                            report.errors.push(redact_diagnostic(&format!(
                                                "line {}: {e}",
                                                report.lines_read
                                            )));
                                        }
                                    }
                                }
                            }
                            if line_had_err {
                                report.rejected_lines += 1;
                            }
                        }
                        Err(err) => {
                            report.rejected_lines += 1;
                            if report.errors.len() < 32 {
                                report.errors.push(redact_diagnostic(&format!(
                                    "line {}: {err}",
                                    report.lines_read
                                )));
                            }
                        }
                    }
                }
                Err(err) => {
                    report.lines_read += 1;
                    report.rejected_lines += 1;
                    if report.errors.len() < 32 {
                        report.errors.push(redact_diagnostic(&format!(
                            "line {}: {err}",
                            report.lines_read
                        )));
                    }
                }
            }
        }
    };

    if input == "-" {
        let stdin = io::stdin();
        process_reader(Box::new(BufReader::new(stdin.lock())));
    } else {
        let file = File::open(Path::new(input))
            .map_err(|e| InsightsStoreError::Io(redact_diagnostic(&e.to_string())))?;
        process_reader(Box::new(BufReader::new(file)));
    }

    store.record_agent_ingest_run(&report, Utc::now())?;
    Ok(report)
}

/// Purge only agent telemetry tables inside `.engram/insights.db` (requires `--confirm`).
pub fn purge_agent_telemetry_confirmed(
    root: &Path,
    confirm: bool,
) -> Result<AgentPurgeReport, InsightsStoreError> {
    if !confirm {
        return Err(InsightsStoreError::Validation(
            "Agent telemetry purge requires explicit `--confirm`".into(),
        ));
    }
    if !insights_db_path(root).is_file() {
        return Ok(AgentPurgeReport {
            deleted_events: 0,
            deleted_ingest_runs: 0,
        });
    }
    // Check read-only first so purging a schema-v1 DB does not upgrade it to v2 just to delete 0 rows.
    if let Some(ro) = open_readonly(root)?
        && !has_agent_events_table(&ro)?
        && !has_ingest_runs_table(&ro)?
    {
        return Ok(AgentPurgeReport {
            deleted_events: 0,
            deleted_ingest_runs: 0,
        });
    }
    let mut store = InsightsStore::open(root)?;
    store.purge_agent_telemetry()
}

/// Load and strictly re-validate persisted `insights_agent_events` rows (read-only).
pub(crate) fn load_validated_agent_events(
    conn: &Connection,
    session_filter: Option<&str>,
    since_norm: Option<&str>,
    limit: Option<usize>,
) -> Result<Vec<AgentTelemetryEvent>, InsightsStoreError> {
    if !has_agent_events_table(conn)? {
        return Ok(Vec::new());
    }
    let since_dt = match since_norm {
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
    let mut clauses = Vec::new();
    let mut binds: Vec<String> = Vec::new();
    if let Some(sid) = session_filter {
        binds.push(sid.to_string());
        clauses.push(format!("session_id = ?{}", binds.len()));
    }
    let where_sql = if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    };
    // Defer SQL LIMIT when filtering by parsed UTC instant so mid-session `--since`
    // always evaluates nanosecond-exact instants without slicing session boundaries.
    let limit_sql = match (limit, since_dt) {
        (Some(l), None) => format!(" LIMIT {}", l.clamp(1, 100_000)),
        _ => String::new(),
    };
    let sql = format!(
        "SELECT event_id, session_id, parent_event_id, request_id, provider, model,
                event_type, timestamp, input_tokens, output_tokens, cached_input_tokens,
                cache_write_input_tokens, cached_output_tokens, tool_name, tool_origin,
                tool_success, retry_number, duration_ms, currency, cost_micros,
                cost_is_estimate, cost_trust_boundary, error_code, evidence_level,
                source_adapter, schema_version, idempotency_key, session_status
         FROM insights_agent_events{where_sql}
         ORDER BY timestamp ASC, session_id ASC, event_id ASC, source_adapter ASC{limit_sql}"
    );
    let mut events = load_validated_agent_events_sql(conn, &sql, binds)?;
    events.sort_by(|a, b| {
        a.timestamp
            .cmp(&b.timestamp)
            .then_with(|| a.session_id.cmp(&b.session_id))
            .then_with(|| a.event_id.cmp(&b.event_id))
            .then_with(|| a.source_adapter.cmp(&b.source_adapter))
    });
    if let Some(sdt) = since_dt {
        let matching_sessions: BTreeSet<String> = events
            .iter()
            .filter(|ev| ev.timestamp >= sdt)
            .map(|ev| ev.session_id.clone())
            .collect();
        events.retain(|ev| matching_sessions.contains(&ev.session_id));
        if let Some(l) = limit {
            events.truncate(l.clamp(1, 100_000));
        }
    }
    Ok(events)
}

/// Load and strictly re-validate persisted agent events belonging ONLY to `session_ids`.
/// Returns an empty vector immediately when `session_ids` is empty (zero leakage).
pub(crate) fn load_validated_agent_events_for_sessions(
    conn: &Connection,
    session_ids: &BTreeSet<&str>,
    limit: Option<usize>,
) -> Result<Vec<AgentTelemetryEvent>, InsightsStoreError> {
    if session_ids.is_empty() || !has_agent_events_table(conn)? {
        return Ok(Vec::new());
    }
    let ids: Vec<&str> = session_ids.iter().copied().collect();
    let max_rows = limit.map(|l| l.clamp(1, 100_001));
    let chunk_limit_sql = match max_rows {
        Some(m) => format!(" LIMIT {m}"),
        None => String::new(),
    };
    let mut out = Vec::new();
    for chunk in ids.chunks(500) {
        let placeholders = (1..=chunk.len())
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let binds: Vec<String> = chunk.iter().map(|s| (*s).to_string()).collect();
        let sql = format!(
            "SELECT event_id, session_id, parent_event_id, request_id, provider, model,
                    event_type, timestamp, input_tokens, output_tokens, cached_input_tokens,
                    cache_write_input_tokens, cached_output_tokens, tool_name, tool_origin,
                    tool_success, retry_number, duration_ms, currency, cost_micros,
                    cost_is_estimate, cost_trust_boundary, error_code, evidence_level,
                    source_adapter, schema_version, idempotency_key, session_status
             FROM insights_agent_events
             WHERE session_id IN ({placeholders})
             ORDER BY timestamp ASC, session_id ASC, event_id ASC, source_adapter ASC{chunk_limit_sql}"
        );
        let mut part = load_validated_agent_events_sql(conn, &sql, binds)?;
        out.append(&mut part);
    }
    out.sort_by(|a, b| {
        a.timestamp
            .cmp(&b.timestamp)
            .then_with(|| a.session_id.cmp(&b.session_id))
            .then_with(|| a.event_id.cmp(&b.event_id))
            .then_with(|| a.source_adapter.cmp(&b.source_adapter))
    });
    if let Some(m) = max_rows {
        out.truncate(m);
    }
    Ok(out)
}

fn load_validated_agent_events_sql(
    conn: &Connection,
    sql: &str,
    binds: Vec<String>,
) -> Result<Vec<AgentTelemetryEvent>, InsightsStoreError> {
    let mut stmt = sql_prepare(conn, sql)?;
    let param_vals: Vec<rusqlite::types::Value> = binds
        .into_iter()
        .map(rusqlite::types::Value::Text)
        .collect();
    let raw_rows = stmt.query_map(rusqlite::params_from_iter(param_vals), |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, String>(7)?,
            r.get::<_, Option<i64>>(8)?,
            r.get::<_, Option<i64>>(9)?,
            r.get::<_, Option<i64>>(10)?,
            r.get::<_, Option<i64>>(11)?,
            r.get::<_, Option<i64>>(12)?,
            r.get::<_, Option<String>>(13)?,
            r.get::<_, Option<String>>(14)?,
            r.get::<_, Option<i64>>(15)?,
            r.get::<_, Option<i64>>(16)?,
            r.get::<_, Option<f64>>(17)?,
            r.get::<_, Option<String>>(18)?,
            r.get::<_, Option<i64>>(19)?,
            r.get::<_, Option<i64>>(20)?,
            r.get::<_, Option<String>>(21)?,
            r.get::<_, Option<String>>(22)?,
            r.get::<_, String>(23)?,
            r.get::<_, String>(24)?,
            r.get::<_, String>(25)?,
            r.get::<_, String>(26)?,
            r.get::<_, Option<String>>(27)?,
        ))
    })?;

    let mut out = Vec::new();
    for item in raw_rows {
        let t = item?;
        let to_u64 = |v: Option<i64>, field: &str| -> Result<Option<u64>, InsightsStoreError> {
            v.map(|n| {
                u64::try_from(n).map_err(|_| {
                    InsightsStoreError::CorruptedDatabase(format!(
                        "Negative value ({n}) in {field}"
                    ))
                })
            })
            .transpose()
        };
        let to_bool = |v: Option<i64>, field: &str| -> Result<Option<bool>, InsightsStoreError> {
            match v {
                None => Ok(None),
                Some(0) => Ok(Some(false)),
                Some(1) => Ok(Some(true)),
                Some(other) => Err(InsightsStoreError::CorruptedDatabase(format!(
                    "Invalid boolean ({other}) in {field}"
                ))),
            }
        };
        let provider = t.4.map(|p| match p.as_str() {
            "anthropic" => ProviderKind::Anthropic,
            "openai" => ProviderKind::OpenAi,
            other => ProviderKind::Other(other.to_string()),
        });
        let event_type =
            AgentEventType::parse_strict(&t.6).map_err(InsightsStoreError::CorruptedDatabase)?;
        let timestamp = DateTime::parse_from_rfc3339(&t.7)
            .map(|dt| dt.with_timezone(&Utc))
            .map_err(|e| {
                InsightsStoreError::CorruptedDatabase(format!(
                    "Invalid RFC-3339 timestamp in insights_agent_events: {e}"
                ))
            })?;
        let evidence_level = AgentEventEvidence::parse_strict(&t.23)
            .map_err(InsightsStoreError::CorruptedDatabase)?;
        let retry_number =
            t.16.map(|n| {
                u32::try_from(n).map_err(|_| {
                    InsightsStoreError::CorruptedDatabase(format!("Invalid retry_number ({n})"))
                })
            })
            .transpose()?;
        let session_status =
            t.27.map(|s| {
                serde_json::from_str::<SessionStatus>(&format!("\"{s}\"")).map_err(|e| {
                    InsightsStoreError::CorruptedDatabase(format!(
                        "Unknown session_status '{s}' in insights_agent_events: {e}"
                    ))
                })
            })
            .transpose()?;
        let ev = AgentTelemetryEvent {
            schema_version: t.25,
            event_id: t.0,
            session_id: t.1,
            parent_event_id: t.2,
            request_id: t.3,
            provider,
            model: t.5,
            event_type,
            timestamp,
            input_tokens: to_u64(t.8, "input_tokens")?,
            output_tokens: to_u64(t.9, "output_tokens")?,
            cached_input_tokens: to_u64(t.10, "cached_input_tokens")?,
            cache_write_input_tokens: to_u64(t.11, "cache_write_input_tokens")?,
            cached_output_tokens: to_u64(t.12, "cached_output_tokens")?,
            tool_name: t.13,
            tool_origin: t.14,
            tool_success: to_bool(t.15, "tool_success")?,
            retry_number,
            duration_ms: t.17,
            currency: t.18,
            cost_micros: to_u64(t.19, "cost_micros")?,
            cost_is_estimate: to_bool(t.20, "cost_is_estimate")?,
            cost_trust_boundary: t.21,
            error_code: t.22.as_deref().map(redact_diagnostic),
            evidence_level,
            source_adapter: t.24,
            idempotency_key: Some(t.26),
            session_status,
        };
        ev.validate().map_err(|e| {
            InsightsStoreError::CorruptedDatabase(format!(
                "Persisted agent event '{}' failed validation: {e}",
                ev.event_id
            ))
        })?;
        out.push(ev);
    }
    Ok(out)
}

fn empty_agent_stats(
    db_avail: bool,
    schema_avail: bool,
    session_filter: Option<&str>,
    since_filter: Option<&str>,
    note: &str,
) -> AgentStatsReport {
    AgentStatsReport {
        schema_version: STATS_REPORT_SCHEMA_VERSION.to_string(),
        database_available: db_avail,
        agent_schema_available: schema_avail,
        session_filter: session_filter.map(String::from),
        since_filter: since_filter.map(String::from),
        sessions_observed: 0,
        sessions_completed: 0,
        sessions_partial_or_incomplete: 0,
        events_total: 0,
        adapters_seen: Vec::new(),
        providers_seen: Vec::new(),
        models_seen: Vec::new(),
        model_requests: 0,
        successful_model_requests: 0,
        failed_model_requests: 0,
        model_retries: 0,
        model_round_trips: None,
        total_agent_tool_calls: None,
        engram_mcp_calls: 0,
        other_mcp_calls: 0,
        non_mcp_tool_calls: 0,
        unclassified_tool_calls: 0,
        failed_tool_calls: 0,
        engram_mcp_server_recorded_calls: None,
        engram_operation_events: 0,
        engram_context_overhead_ms: None,
        engram_operation_overhead_ms: None,
        observed_session_duration_ms: None,
        provider_verified_tokens: AgentTokenTotals::default(),
        locally_tokenized_tokens: AgentTokenTotals::default(),
        estimated_costs_by_currency: BTreeMap::new(),
        provider_reported_costs_by_currency: BTreeMap::new(),
        externally_asserted_costs_by_currency: BTreeMap::new(),
        session_summary_estimated_costs_by_currency: BTreeMap::new(),
        session_summary_provider_reported_costs_by_currency: BTreeMap::new(),
        session_summary_externally_asserted_costs_by_currency: BTreeMap::new(),
        session_summary_costs_by_currency: BTreeMap::new(),
        unaggregated_runtime_token_events: 0,
        reconciliation: ReconciliationSummary::default(),
        telemetry_coverage: TelemetryCoverage {
            observed_dimensions: Vec::new(),
            missing_dimensions: vec![
                "session_lifecycle".into(),
                "model_requests_and_responses".into(),
                "provider_verified_tokens".into(),
                "tool_calls_and_origins".into(),
                "engram_operations".into(),
                "provider_billed_cost".into(),
            ],
            coverage_percent: 0.0,
            is_complete_telemetry: false,
            note:
                "No agent telemetry events recorded; missing fields remain unavailable (never 0)."
                    .into(),
        },
        note: Some(note.to_string()),
    }
}

fn finalize_token_totals(t: &mut AgentTokenTotals) -> Result<(), InsightsStoreError> {
    if t.response_count == 0 || t.incomplete_token_responses > 0 {
        t.total_input_tokens = None;
        return Ok(());
    }
    if let Some(unc) = t.uncached_input_tokens {
        let total = unc
            .checked_add(t.cache_read_input_tokens.unwrap_or(0))
            .and_then(|s| s.checked_add(t.cache_write_input_tokens.unwrap_or(0)))
            .ok_or_else(|| {
                InsightsStoreError::CorruptedDatabase(
                    "Integer overflow summing total_input_tokens".into(),
                )
            })?;
        t.total_input_tokens = Some(total);
    } else {
        t.total_input_tokens = None;
    }
    Ok(())
}

#[derive(Default)]
struct BucketPresence {
    uncached_in: u64,
    cache_read_in: u64,
    cache_write_in: u64,
    output: u64,
    cached_out: u64,
    total_responses: u64,
}

impl BucketPresence {
    fn apply_strict(self, t: &mut AgentTokenTotals) {
        if self.total_responses == 0 {
            return;
        }
        // Fail closed on partial buckets: never treat missing responses as 0.
        if self.uncached_in < self.total_responses {
            t.uncached_input_tokens = None;
        }
        if self.output < self.total_responses {
            t.output_tokens = None;
        }
        if self.cache_read_in > 0 && self.cache_read_in < self.total_responses {
            t.cache_read_input_tokens = None;
            t.incomplete_token_responses += self.total_responses - self.cache_read_in;
        }
        if self.cache_write_in > 0 && self.cache_write_in < self.total_responses {
            t.cache_write_input_tokens = None;
            t.incomplete_token_responses += self.total_responses - self.cache_write_in;
        }
        if self.cached_out > 0 && self.cached_out < self.total_responses {
            t.cached_output_tokens = None;
        }
        if self.uncached_in > 0 && self.uncached_in < self.total_responses {
            t.incomplete_token_responses += self.total_responses - self.uncached_in;
        }
        if self.output > 0 && self.output < self.total_responses {
            t.incomplete_token_responses += self.total_responses - self.output;
        }
    }
}

/// Check for parent-child cycles inside one session using composite `(adapter, event_id)` keys.
fn count_parent_cycles(by_id: &HashMap<(&str, &str), &AgentTelemetryEvent>) -> u64 {
    let mut state: HashMap<(&str, &str), u8> = HashMap::with_capacity(by_id.len());
    let mut cycles = 0u64;
    for &start in by_id.keys() {
        if state.get(&start).copied().unwrap_or(0) != 0 {
            continue;
        }
        let mut path: Vec<(&str, &str)> = Vec::new();
        let mut cur = Some(start);
        while let Some(key) = cur {
            match state.get(&key).copied().unwrap_or(0) {
                0 => {
                    state.insert(key, 1);
                    path.push(key);
                    cur = by_id.get(&key).and_then(|e| {
                        e.parent_event_id
                            .as_deref()
                            .map(|p| (e.source_adapter.as_str(), p))
                            .filter(|pk| by_id.contains_key(pk))
                    });
                }
                1 => {
                    cycles += 1;
                    break;
                }
                _ => break,
            }
        }
        for k in path {
            state.insert(k, 2);
        }
    }
    cycles
}

/// Build the strictly read-only reconciliation report backing `engram stats agent`.
pub fn build_agent_stats_report(
    root: &Path,
    session_filter: Option<&str>,
    since: Option<&str>,
) -> Result<AgentStatsReport, InsightsStoreError> {
    let since_norm = validate_optional_rfc3339(since)?;
    let Some(conn) = open_readonly(root)? else {
        return Ok(empty_agent_stats(
            false,
            false,
            session_filter,
            since_norm.as_deref(),
            "No local insights database (.engram/insights.db). Run `engram insights enable` and enable an adapter.",
        ));
    };
    if !has_agent_events_table(&conn)? {
        return Ok(empty_agent_stats(
            true,
            false,
            session_filter,
            since_norm.as_deref(),
            "Insights database is schema v1 (no agent telemetry table yet). Run an enabled adapter ingest to migrate to v2.",
        ));
    }

    let events = load_validated_agent_events(&conn, session_filter, since_norm.as_deref(), None)?;
    if events.is_empty() {
        return Ok(empty_agent_stats(
            true,
            true,
            session_filter,
            since_norm.as_deref(),
            "No matching agent telemetry events found.",
        ));
    }

    let mut sessions_map: BTreeMap<String, Vec<&AgentTelemetryEvent>> = BTreeMap::new();
    let mut adapters_seen = BTreeSet::new();
    let mut providers_seen = BTreeSet::new();
    let mut models_seen = BTreeSet::new();

    let mut model_requests = 0u64;
    let mut successful_model_requests = 0u64;
    let mut failed_model_requests = 0u64;
    let mut model_retries = 0u64;
    let mut engram_mcp_calls = 0u64;
    let mut other_mcp_calls = 0u64;
    let mut non_mcp_tool_calls = 0u64;
    let mut unclassified_tool_calls = 0u64;
    let mut failed_tool_calls = 0u64;
    let mut engram_operation_events = 0u64;
    let mut engram_op_event_ms: Option<f64> = None;

    let mut prov_tokens = AgentTokenTotals::default();
    let mut local_tokens = AgentTokenTotals::default();
    let mut prov_presence = BucketPresence::default();
    let mut local_presence = BucketPresence::default();
    let mut est_costs: BTreeMap<String, AgentCurrencyCost> = BTreeMap::new();
    let mut prov_costs: BTreeMap<String, AgentCurrencyCost> = BTreeMap::new();
    let mut ext_costs: BTreeMap<String, AgentCurrencyCost> = BTreeMap::new();
    let mut summary_est_costs: BTreeMap<String, AgentCurrencyCost> = BTreeMap::new();
    let mut summary_prov_costs: BTreeMap<String, AgentCurrencyCost> = BTreeMap::new();
    let mut summary_ext_costs: BTreeMap<String, AgentCurrencyCost> = BTreeMap::new();
    let mut summary_costs: BTreeMap<String, AgentCurrencyCost> = BTreeMap::new();
    let mut unaggregated_runtime_token_events = 0u64;

    let mut req_ids_seen_global: HashSet<(String, String)> = HashSet::new();
    let mut resp_ids_seen_global: HashSet<(String, String)> = HashSet::new();
    let mut global_event_ids: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    type ResponseFp = (
        Option<u64>,
        Option<u64>,
        Option<u64>,
        Option<u64>,
        Option<u64>,
        AgentEventEvidence,
        Option<u64>,
        Option<String>,
    );
    #[derive(Clone, PartialEq, Eq)]
    struct SessionEndAccountingFp {
        cost_micros: Option<u64>,
        currency: Option<String>,
        evidence_level: AgentEventEvidence,
        cost_is_estimate: Option<bool>,
        cost_trust_boundary: Option<String>,
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
        cached_input_tokens: Option<u64>,
        cache_write_input_tokens: Option<u64>,
        cached_output_tokens: Option<u64>,
        provider: Option<String>,
        model: Option<String>,
    }
    #[derive(Clone, PartialEq, Eq)]
    struct SessionEndLifecycleFp {
        status: SessionStatus,
        error_code: Option<String>,
    }
    #[derive(Clone, PartialEq, Eq)]
    struct SessionEndTimingFp {
        timestamp: DateTime<Utc>,
        duration_bits: Option<u64>,
    }
    let norm_dur_bits = |d: Option<f64>| {
        d.map(|x| {
            if x == 0.0 {
                0.0f64.to_bits()
            } else {
                x.to_bits()
            }
        })
    };
    let make_end_fp = |ev: &AgentTelemetryEvent| {
        (
            SessionEndAccountingFp {
                cost_micros: ev.cost_micros,
                currency: ev.currency.clone(),
                evidence_level: ev.evidence_level,
                cost_is_estimate: ev.cost_is_estimate,
                cost_trust_boundary: ev.cost_trust_boundary.clone(),
                input_tokens: ev.input_tokens,
                output_tokens: ev.output_tokens,
                cached_input_tokens: ev.cached_input_tokens,
                cache_write_input_tokens: ev.cache_write_input_tokens,
                cached_output_tokens: ev.cached_output_tokens,
                provider: ev.provider.as_ref().map(|p| p.as_str().to_string()),
                model: ev.model.clone(),
            },
            SessionEndLifecycleFp {
                status: ev.session_status.unwrap_or(SessionStatus::Completed),
                error_code: ev.error_code.clone(),
            },
            SessionEndTimingFp {
                timestamp: ev.timestamp,
                duration_bits: norm_dur_bits(ev.duration_ms),
            },
        )
    };
    // Pre-select the deterministic anchor SESSION_END per session symmetrically:
    // if a session contains both a non-`completed` and a `completed` SESSION_END in ANY
    // timestamp or ingestion order, anchor on the earliest non-`completed` row so a
    // conflicting `completed` cost is never absorbed.
    let mut session_end_anchors: HashMap<&str, &AgentTelemetryEvent> = HashMap::new();
    for ev in &events {
        if ev.event_type != AgentEventType::SessionEnd {
            continue;
        }
        let sid = ev.session_id.as_str();
        let ev_non_completed =
            ev.session_status.unwrap_or(SessionStatus::Completed) != SessionStatus::Completed;
        session_end_anchors
            .entry(sid)
            .and_modify(|cur| {
                let cur_non_completed = cur.session_status.unwrap_or(SessionStatus::Completed)
                    != SessionStatus::Completed;
                if ev_non_completed && !cur_non_completed {
                    *cur = ev;
                }
            })
            .or_insert(ev);
    }
    let mut resp_fp: HashMap<(String, String), ResponseFp> = HashMap::new();
    let mut seen_session_end_fp: HashMap<
        String,
        (
            SessionEndAccountingFp,
            SessionEndLifecycleFp,
            SessionEndTimingFp,
        ),
    > = HashMap::new();
    let mut seen_session_end_cost: HashSet<String> = HashSet::new();
    let mut has_any_cached = false;
    let mut has_externally_asserted_cost = false;

    let mut recon = ReconciliationSummary::default();

    let add_cost = |bucket: &mut BTreeMap<String, AgentCurrencyCost>,
                    cur: &str,
                    micros: u64,
                    is_est: bool,
                    tb: &str,
                    mixed_tb: &str|
     -> Result<(), InsightsStoreError> {
        let entry = bucket.entry(cur.to_string()).or_insert(AgentCurrencyCost {
            currency: cur.to_string(),
            total_micros: 0,
            record_count: 0,
            is_estimate: is_est,
            trust_boundary: tb.to_string(),
        });
        // Never allow an estimate to inherit `is_estimate = false` or another trust boundary.
        if entry.is_estimate != is_est {
            entry.is_estimate = true;
        }
        if entry.trust_boundary != tb {
            entry.trust_boundary = mixed_tb.to_string();
            entry.is_estimate = true;
        }
        entry.total_micros = entry.total_micros.checked_add(micros).ok_or_else(|| {
            InsightsStoreError::CorruptedDatabase("Integer overflow summing cost_micros".into())
        })?;
        entry.record_count += 1;
        Ok(())
    };

    for ev in &events {
        global_event_ids
            .entry(ev.event_id.as_str())
            .or_default()
            .insert(ev.session_id.as_str());
        sessions_map
            .entry(ev.session_id.clone())
            .or_default()
            .push(ev);
        adapters_seen.insert(ev.source_adapter.clone());
        if let Some(ref p) = ev.provider {
            providers_seen.insert(p.as_str().to_string());
        }
        if let Some(ref m) = ev.model {
            models_seen.insert(m.clone());
        }

        let has_ev_tokens = ev.input_tokens.is_some()
            || ev.output_tokens.is_some()
            || ev.cached_input_tokens.is_some()
            || ev.cache_write_input_tokens.is_some()
            || ev.cached_output_tokens.is_some();

        match ev.event_type {
            AgentEventType::ModelRequest => match &ev.request_id {
                Some(rid) => {
                    if req_ids_seen_global.insert((ev.session_id.clone(), rid.clone())) {
                        model_requests += 1;
                    }
                }
                None => model_requests += 1,
            },
            AgentEventType::ModelResponse => {
                let mut count_row = true;
                match &ev.request_id {
                    Some(rid) => {
                        let key = (ev.session_id.clone(), rid.clone());
                        let fp: ResponseFp = (
                            ev.input_tokens,
                            ev.output_tokens,
                            ev.cached_input_tokens,
                            ev.cache_write_input_tokens,
                            ev.cached_output_tokens,
                            ev.evidence_level,
                            ev.cost_micros,
                            ev.currency.clone(),
                        );
                        if let Some(prev) = resp_fp.get(&key) {
                            if *prev != fp {
                                recon.invalid_token_accounting += 1;
                            } else {
                                recon.inconsistent_parent_child += 1;
                            }
                            count_row = false;
                        } else {
                            resp_fp.insert(key.clone(), fp);
                        }
                        if resp_ids_seen_global.insert(key) {
                            successful_model_requests += 1;
                        }
                    }
                    None => successful_model_requests += 1,
                }
                if count_row {
                    if ev.cached_input_tokens.is_some()
                        || ev.cache_write_input_tokens.is_some()
                        || ev.cached_output_tokens.is_some()
                    {
                        has_any_cached = true;
                    }
                    match ev.evidence_level {
                        AgentEventEvidence::ProviderVerified => {
                            prov_tokens.response_count += 1;
                            prov_presence.total_responses += 1;
                            if ev.input_tokens.is_some() {
                                prov_presence.uncached_in += 1;
                            }
                            if ev.cached_input_tokens.is_some() {
                                prov_presence.cache_read_in += 1;
                            }
                            if ev.cache_write_input_tokens.is_some() {
                                prov_presence.cache_write_in += 1;
                            }
                            if ev.output_tokens.is_some() {
                                prov_presence.output += 1;
                            }
                            if ev.cached_output_tokens.is_some() {
                                prov_presence.cached_out += 1;
                            }
                            checked_add_opt(
                                &mut prov_tokens.uncached_input_tokens,
                                ev.input_tokens,
                                "input_tokens",
                            )?;
                            checked_add_opt(
                                &mut prov_tokens.cache_read_input_tokens,
                                ev.cached_input_tokens,
                                "cached_input_tokens",
                            )?;
                            checked_add_opt(
                                &mut prov_tokens.cache_write_input_tokens,
                                ev.cache_write_input_tokens,
                                "cache_write_input_tokens",
                            )?;
                            checked_add_opt(
                                &mut prov_tokens.output_tokens,
                                ev.output_tokens,
                                "output_tokens",
                            )?;
                            checked_add_opt(
                                &mut prov_tokens.cached_output_tokens,
                                ev.cached_output_tokens,
                                "cached_output_tokens",
                            )?;
                        }
                        AgentEventEvidence::LocallyTokenized => {
                            local_tokens.response_count += 1;
                            local_presence.total_responses += 1;
                            if ev.input_tokens.is_some() {
                                local_presence.uncached_in += 1;
                            }
                            if ev.cached_input_tokens.is_some() {
                                local_presence.cache_read_in += 1;
                            }
                            if ev.cache_write_input_tokens.is_some() {
                                local_presence.cache_write_in += 1;
                            }
                            if ev.output_tokens.is_some() {
                                local_presence.output += 1;
                            }
                            if ev.cached_output_tokens.is_some() {
                                local_presence.cached_out += 1;
                            }
                            checked_add_opt(
                                &mut local_tokens.uncached_input_tokens,
                                ev.input_tokens,
                                "input_tokens",
                            )?;
                            checked_add_opt(
                                &mut local_tokens.cache_read_input_tokens,
                                ev.cached_input_tokens,
                                "cached_input_tokens",
                            )?;
                            checked_add_opt(
                                &mut local_tokens.cache_write_input_tokens,
                                ev.cache_write_input_tokens,
                                "cache_write_input_tokens",
                            )?;
                            checked_add_opt(
                                &mut local_tokens.output_tokens,
                                ev.output_tokens,
                                "output_tokens",
                            )?;
                            checked_add_opt(
                                &mut local_tokens.cached_output_tokens,
                                ev.cached_output_tokens,
                                "cached_output_tokens",
                            )?;
                        }
                        _ if has_ev_tokens => {
                            unaggregated_runtime_token_events += 1;
                        }
                        _ => {}
                    }
                    // Gate per-response costs on `count_row` so duplicate responses NEVER double-count.
                    if let (Some(micros), Some(cur)) = (ev.cost_micros, &ev.currency) {
                        match ev.evidence_level {
                            AgentEventEvidence::ExternallyAssertedStructurallyValidatedOffline => {
                                has_externally_asserted_cost = true;
                                add_cost(
                                    &mut ext_costs,
                                    cur,
                                    micros,
                                    false,
                                    OFFLINE_INVOICE_TRUST_BOUNDARY,
                                    "MIXED_EXTERNAL_COSTS_NOT_INVOICE_VERIFIED",
                                )?;
                            }
                            AgentEventEvidence::ProviderVerified => {
                                add_cost(
                                    &mut prov_costs,
                                    cur,
                                    micros,
                                    false,
                                    "PROVIDER_REPORTED_NOT_INVOICE_VERIFIED",
                                    "MIXED_PROVIDER_COSTS_NOT_INVOICE_VERIFIED",
                                )?;
                            }
                            AgentEventEvidence::RuntimeMeasured
                            | AgentEventEvidence::LocallyTokenized => {
                                add_cost(
                                    &mut est_costs,
                                    cur,
                                    micros,
                                    true,
                                    "HOST_OR_PRICING_ESTIMATE",
                                    "MIXED_ESTIMATED_COSTS_NOT_INVOICE_VERIFIED",
                                )?;
                            }
                            AgentEventEvidence::CounterfactualBenchmark => {}
                        }
                    }
                }
            }
            AgentEventType::ModelError => {
                failed_model_requests += 1;
            }
            AgentEventType::ModelRetry => {
                model_retries += 1;
            }
            AgentEventType::AgentToolCall => match ev.tool_origin.as_deref() {
                Some("engram_mcp") => engram_mcp_calls += 1,
                Some("other_mcp") => other_mcp_calls += 1,
                Some("non_mcp") => non_mcp_tool_calls += 1,
                _ => unclassified_tool_calls += 1,
            },
            AgentEventType::AgentToolResult => {
                if ev.tool_success == Some(false) {
                    failed_tool_calls += 1;
                }
            }
            AgentEventType::EngramOperation => {
                engram_operation_events += 1;
                if let Some(d) = ev.duration_ms {
                    engram_op_event_ms = Some(engram_op_event_ms.unwrap_or(0.0) + d);
                }
            }
            AgentEventType::SessionStart => {}
            AgentEventType::SessionEnd => {
                // Stable per-session deduplication anchor (pre-selected so non-completed
                // status beats completed symmetrically across timestamp and ingest orders).
                // Exact duplicates (different event_id, identical content) are idempotent;
                // conflicting duplicates are NEVER summed or silently overwritten, and emit
                // reconciliation issues.
                let anchor = session_end_anchors[ev.session_id.as_str()];
                let anchor_fp = seen_session_end_fp
                    .entry(ev.session_id.clone())
                    .or_insert_with(|| make_end_fp(anchor));
                if seen_session_end_cost.insert(ev.session_id.clone()) {
                    let anchor_has_tokens = anchor.input_tokens.is_some()
                        || anchor.output_tokens.is_some()
                        || anchor.cached_input_tokens.is_some()
                        || anchor.cache_write_input_tokens.is_some()
                        || anchor.cached_output_tokens.is_some();
                    if anchor_has_tokens {
                        unaggregated_runtime_token_events += 1;
                    }
                    // Keep SESSION_END summary costs strictly separate from per-response costs
                    // AND isolated into per-trust-tier maps; legacy `summary_costs` retains
                    // conservative mixed-tier disclosure for backwards compatibility.
                    if let (Some(micros), Some(cur)) = (anchor.cost_micros, &anchor.currency) {
                        let (is_est, tb, tier_bucket, tier_mixed_tb) = match anchor.evidence_level {
                            AgentEventEvidence::ExternallyAssertedStructurallyValidatedOffline => {
                                has_externally_asserted_cost = true;
                                (
                                    false,
                                    OFFLINE_INVOICE_TRUST_BOUNDARY,
                                    &mut summary_ext_costs,
                                    "MIXED_EXTERNAL_COSTS_NOT_INVOICE_VERIFIED",
                                )
                            }
                            AgentEventEvidence::ProviderVerified => (
                                false,
                                "PROVIDER_REPORTED_NOT_INVOICE_VERIFIED",
                                &mut summary_prov_costs,
                                "MIXED_PROVIDER_COSTS_NOT_INVOICE_VERIFIED",
                            ),
                            _ => (
                                true,
                                "HOST_OR_PRICING_ESTIMATE",
                                &mut summary_est_costs,
                                "MIXED_ESTIMATED_COSTS_NOT_INVOICE_VERIFIED",
                            ),
                        };
                        add_cost(tier_bucket, cur, micros, is_est, tb, tier_mixed_tb)?;
                        add_cost(
                            &mut summary_costs,
                            cur,
                            micros,
                            is_est,
                            tb,
                            "MIXED_SESSION_SUMMARY_COSTS_NOT_INVOICE_VERIFIED",
                        )?;
                    }
                }
                if !(ev.source_adapter == anchor.source_adapter && ev.event_id == anchor.event_id) {
                    let fp = make_end_fp(ev);
                    if anchor_fp.0 != fp.0 {
                        recon.invalid_token_accounting += 1;
                    }
                    if anchor_fp.1 != fp.1 {
                        recon.inconsistent_parent_child += 1;
                    }
                    if anchor_fp.2 != fp.2 {
                        recon.inconsistent_timestamps += 1;
                    }
                }
            }
        }
    }

    prov_presence.apply_strict(&mut prov_tokens);
    local_presence.apply_strict(&mut local_tokens);
    finalize_token_totals(&mut prov_tokens)?;
    finalize_token_totals(&mut local_tokens)?;

    // Per-session reconciliation checks + duration + server-side Engram MCP cross-check.
    let mut sessions_completed = 0u64;
    let mut sessions_partial = 0u64;
    let mut total_session_dur_ms: Option<f64> = None;
    let mut server_mcp_total: Option<u64> = None;
    let mut server_overhead_ms: Option<f64> = None;
    let mut complete_req_resp_cycles = 0u64;
    let mut has_explicit_requests = false;
    let mut has_unkeyed_requests = false;

    for (sid, s_events) in &sessions_map {
        let mut by_id: HashMap<(&str, &str), &AgentTelemetryEvent> =
            HashMap::with_capacity(s_events.len());
        let mut req_times: HashMap<&str, DateTime<Utc>> = HashMap::new();
        let mut answered_reqs: HashSet<&str> = HashSet::new();
        let mut start_ts: Option<DateTime<Utc>> = None;
        let end_ev: Option<&AgentTelemetryEvent> = session_end_anchors.get(sid.as_str()).copied();
        let end_fp_anchor = end_ev.map(make_end_fp);
        let mut has_conflicting_end = false;

        let mut s_req_cnt = 0u64;
        let mut s_resp_cnt = 0u64;
        let mut s_err_cnt = 0u64;

        for &ev in s_events {
            by_id.insert((ev.source_adapter.as_str(), ev.event_id.as_str()), ev);
            match ev.event_type {
                AgentEventType::SessionStart => {
                    start_ts = Some(start_ts.map_or(ev.timestamp, |prev| prev.min(ev.timestamp)));
                }
                AgentEventType::SessionEnd => {
                    if let Some(ref anchor_fp) = end_fp_anchor
                        && make_end_fp(ev) != *anchor_fp
                    {
                        has_conflicting_end = true;
                    }
                }
                AgentEventType::ModelRequest => {
                    has_explicit_requests = true;
                    s_req_cnt += 1;
                    match ev.request_id {
                        Some(ref rid) => {
                            req_times
                                .entry(rid.as_str())
                                .and_modify(|t| {
                                    if ev.timestamp < *t {
                                        *t = ev.timestamp;
                                    }
                                })
                                .or_insert(ev.timestamp);
                        }
                        None => has_unkeyed_requests = true,
                    }
                }
                AgentEventType::ModelResponse => {
                    s_resp_cnt += 1;
                    if let Some(ref rid) = ev.request_id {
                        answered_reqs.insert(rid.as_str());
                    }
                }
                AgentEventType::ModelError => {
                    s_err_cnt += 1;
                    if let Some(ref rid) = ev.request_id {
                        answered_reqs.insert(rid.as_str());
                    }
                }
                _ => {}
            }
        }

        // Session lifecycle completeness & duration.
        let is_complete_ses = match (start_ts, end_ev) {
            (Some(st), Some(en)) => {
                if en.timestamp < st {
                    recon.inconsistent_timestamps += 1;
                }
                let dur = en.duration_ms.or_else(|| {
                    let diff = (en.timestamp - st).num_milliseconds();
                    if diff >= 0 { Some(diff as f64) } else { None }
                });
                if let Some(d) = dur {
                    total_session_dur_ms = Some(total_session_dur_ms.unwrap_or(0.0) + d);
                }
                !has_conflicting_end
                    && en.session_status.unwrap_or(SessionStatus::Completed)
                        == SessionStatus::Completed
            }
            _ => false,
        };
        if is_complete_ses {
            sessions_completed += 1;
        } else {
            sessions_partial += 1;
            recon.partial_sessions += 1;
        }

        // Missing responses (covers keyed missing requests AND unkeyed request shortfall).
        let mut keyed_missing = 0u64;
        for &rid in req_times.keys() {
            if !answered_reqs.contains(rid) {
                keyed_missing += 1;
            } else {
                complete_req_resp_cycles += 1;
            }
        }
        let total_shortfall = s_req_cnt.saturating_sub(s_resp_cnt.saturating_add(s_err_cnt));
        recon.missing_responses += keyed_missing.max(total_shortfall);

        // Parent/child integrity, orphaned events, cross-session parents, retries, and timestamp ordering.
        for &ev in s_events {
            if !matches!(
                ev.event_type,
                AgentEventType::SessionStart | AgentEventType::SessionEnd
            ) {
                if let Some(st) = start_ts
                    && ev.timestamp < st
                {
                    recon.inconsistent_timestamps += 1;
                }
                if let Some(en) = end_ev
                    && ev.timestamp > en.timestamp
                {
                    recon.inconsistent_timestamps += 1;
                }
            }
            if let Some(ref pid) = ev.parent_event_id {
                let pkey = (ev.source_adapter.as_str(), pid.as_str());
                match by_id.get(&pkey) {
                    None => {
                        let exists_other_session = global_event_ids
                            .get(pid.as_str())
                            .is_some_and(|sids| sids.iter().any(|&s| s != sid.as_str()));
                        if exists_other_session {
                            recon.inconsistent_parent_child += 1;
                        } else {
                            recon.orphaned_events += 1;
                        }
                    }
                    Some(parent) => {
                        if ev.timestamp < parent.timestamp {
                            recon.inconsistent_timestamps += 1;
                        }
                        if ev.event_type == AgentEventType::AgentToolResult
                            && !matches!(
                                parent.event_type,
                                AgentEventType::AgentToolCall | AgentEventType::EngramOperation
                            )
                        {
                            recon.inconsistent_parent_child += 1;
                        }
                    }
                }
            }
            if matches!(
                ev.event_type,
                AgentEventType::ModelResponse
                    | AgentEventType::ModelError
                    | AgentEventType::ModelRetry
            ) && let Some(ref rid) = ev.request_id
                && let Some(&r_ts) = req_times.get(rid.as_str())
                && ev.timestamp < r_ts
            {
                recon.inconsistent_timestamps += 1;
            }
            if ev.event_type == AgentEventType::ModelRetry {
                match &ev.request_id {
                    Some(rid) if req_times.contains_key(rid.as_str()) => {}
                    _ => recon.unmatched_retries += 1,
                }
            }
        }
        recon.inconsistent_parent_child += count_parent_cycles(&by_id);

        // Cross-check Engram's own server-side MCP count & overhead for this session_id.
        let mcp_sql = format!(
            "SELECT COUNT(*) FROM insights_spans WHERE session_id = ?1 AND {ENGRAM_MCP_CALL_SQL_PREDICATE}"
        );
        let s_mcp: u64 = sql_query_row(&conn, &mcp_sql, params![sid], |r| r.get::<_, i64>(0))
            .map(|c| c.max(0) as u64)?;
        if s_mcp > 0 {
            server_mcp_total = Some(server_mcp_total.unwrap_or(0) + s_mcp);
        }
        if let Some(ov) = query_session_effective_overhead_ms(&conn, sid)? {
            server_overhead_ms = Some(server_overhead_ms.unwrap_or(0.0) + ov);
        }
    }

    if has_ingest_runs_table(&conn)? {
        if let Some(ref s_ts) = since_norm {
            let since_dt = DateTime::parse_from_rfc3339(s_ts)
                .map_err(|e| {
                    InsightsStoreError::Validation(format!(
                        "Invalid RFC-3339 --since timestamp: {e}"
                    ))
                })?
                .with_timezone(&Utc);
            let mut stmt = sql_prepare(
                &conn,
                "SELECT recorded_at, duplicate_count, rejected_count FROM insights_agent_ingest_runs",
            )?;
            let mut dup_sum = 0u64;
            let mut rej_sum = 0u64;
            for row in stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })? {
                let (rec_at, dup_c, rej_c) = row?;
                if dup_c < 0 || rej_c < 0 {
                    return Err(InsightsStoreError::CorruptedDatabase(
                        "Negative count in insights_agent_ingest_runs".into(),
                    ));
                }
                let dt = DateTime::parse_from_rfc3339(&rec_at)
                    .map_err(|e| {
                        InsightsStoreError::CorruptedDatabase(format!(
                            "Invalid RFC-3339 recorded_at in insights_agent_ingest_runs: {e}"
                        ))
                    })?
                    .with_timezone(&Utc);
                if dt >= since_dt {
                    dup_sum = dup_sum.saturating_add(dup_c as u64);
                    rej_sum = rej_sum.saturating_add(rej_c as u64);
                }
            }
            recon.duplicate_events_logged = dup_sum;
            recon.rejected_lines_logged = rej_sum;
            recon.duplicate_events_scope = "SINCE_FILTERED_INGEST_RUNS".to_string();
        } else {
            let (dup_sum, rej_sum): (i64, i64) = sql_query_row(
                &conn,
                "SELECT COALESCE(SUM(duplicate_count), 0), COALESCE(SUM(rejected_count), 0)
                 FROM insights_agent_ingest_runs",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if dup_sum < 0 || rej_sum < 0 {
                return Err(InsightsStoreError::CorruptedDatabase(
                    "Negative count in insights_agent_ingest_runs".into(),
                ));
            }
            recon.duplicate_events_logged = dup_sum as u64;
            recon.rejected_lines_logged = rej_sum as u64;
            recon.duplicate_events_scope = "GLOBAL_INGEST_RUNS".to_string();
        }
    } else {
        recon.duplicate_events_scope = "UNAVAILABLE".to_string();
    }

    recon.total_issues = recon.missing_responses
        + recon.orphaned_events
        + recon.unmatched_retries
        + recon.partial_sessions
        + recon.inconsistent_timestamps
        + recon.invalid_token_accounting
        + recon.inconsistent_parent_child;

    // Only report `total_agent_tool_calls` when observed calls are cleanly classified.
    let raw_tool_sum = engram_mcp_calls + other_mcp_calls + non_mcp_tool_calls;
    let total_agent_tool_calls = if raw_tool_sum > 0 && unclassified_tool_calls == 0 {
        Some(raw_tool_sum)
    } else {
        None
    };
    let model_round_trips =
        if has_explicit_requests && !has_unkeyed_requests && recon.missing_responses == 0 {
            Some(complete_req_resp_cycles)
        } else {
            None
        };

    // Honest coverage over the 6 structural dimensions.
    // Offline externally-asserted billing records CANNOT authenticate external billing authorities,
    // so `provider_billed_cost` remains missing until authoritative verification exists.
    let mut observed_dimensions = Vec::new();
    let mut missing_dimensions = Vec::new();
    for (name, present) in [
        ("session_lifecycle", sessions_completed > 0),
        (
            "model_requests_and_responses",
            model_requests > 0 && successful_model_requests > 0,
        ),
        (
            "provider_verified_tokens",
            prov_tokens.response_count > 0
                && prov_tokens.uncached_input_tokens.is_some()
                && prov_tokens.output_tokens.is_some()
                && prov_tokens.incomplete_token_responses == 0,
        ),
        ("tool_calls_and_origins", total_agent_tool_calls.is_some()),
        (
            "engram_operations",
            engram_operation_events > 0 || server_overhead_ms.is_some(),
        ),
        ("provider_billed_cost", false),
    ] {
        if present {
            observed_dimensions.push(name.to_string());
        } else {
            missing_dimensions.push(name.to_string());
        }
    }
    let coverage_percent = (observed_dimensions.len() as f64 / 6.0) * 100.0;
    let is_complete_telemetry =
        missing_dimensions.is_empty() && sessions_partial == 0 && recon.total_issues == 0;
    let cov_note = {
        let cache_note = if has_any_cached {
            " Cached tokens observed separately."
        } else {
            " Cached tokens not observed."
        };
        let ext_note = if has_externally_asserted_cost {
            " Externally asserted invoice records exist but cannot authenticate external billing authorities offline."
        } else {
            ""
        };
        format!(
            "Incomplete workflow visibility ({}/6 dimensions observed; {} reconciliation issue(s)).{cache_note}{ext_note}",
            observed_dimensions.len(),
            recon.total_issues
        )
    };

    Ok(AgentStatsReport {
        schema_version: STATS_REPORT_SCHEMA_VERSION.to_string(),
        database_available: true,
        agent_schema_available: true,
        session_filter: session_filter.map(String::from),
        since_filter: since_norm,
        sessions_observed: sessions_map.len() as u64,
        sessions_completed,
        sessions_partial_or_incomplete: sessions_partial,
        events_total: events.len() as u64,
        adapters_seen: adapters_seen.into_iter().collect(),
        providers_seen: providers_seen.into_iter().collect(),
        models_seen: models_seen.into_iter().collect(),
        model_requests,
        successful_model_requests,
        failed_model_requests,
        model_retries,
        model_round_trips,
        total_agent_tool_calls,
        engram_mcp_calls,
        other_mcp_calls,
        non_mcp_tool_calls,
        unclassified_tool_calls,
        failed_tool_calls,
        engram_mcp_server_recorded_calls: server_mcp_total,
        engram_operation_events,
        engram_context_overhead_ms: server_overhead_ms,
        engram_operation_overhead_ms: engram_op_event_ms,
        observed_session_duration_ms: total_session_dur_ms,
        provider_verified_tokens: prov_tokens,
        locally_tokenized_tokens: local_tokens,
        estimated_costs_by_currency: est_costs,
        provider_reported_costs_by_currency: prov_costs,
        externally_asserted_costs_by_currency: ext_costs,
        session_summary_estimated_costs_by_currency: summary_est_costs,
        session_summary_provider_reported_costs_by_currency: summary_prov_costs,
        session_summary_externally_asserted_costs_by_currency: summary_ext_costs,
        session_summary_costs_by_currency: summary_costs,
        unaggregated_runtime_token_events,
        reconciliation: recon,
        telemetry_coverage: TelemetryCoverage {
            observed_dimensions,
            missing_dimensions,
            coverage_percent,
            is_complete_telemetry,
            note: cov_note,
        },
        note: if has_externally_asserted_cost {
            Some("Externally asserted offline invoice amounts are structurally validated only; external billing authorities cannot be authenticated offline.".into())
        } else {
            Some("No authoritative provider invoice cost is linked; host-reported costs remain labeled as estimates.".into())
        },
    })
}

fn build_token_delta(
    label: &str,
    pair_ref: &str,
    base: &AgentTokenTotals,
    treat: &AgentTokenTotals,
) -> Result<Option<EvidenceTokenDelta>, InsightsStoreError> {
    if base.response_count == 0 && treat.response_count == 0 {
        return Ok(None);
    }
    let src = MeasurementSource::counterfactual(pair_ref);
    let (in_saved, in_pct) = match (base.total_input_tokens, treat.total_input_tokens) {
        (Some(b), Some(t)) => {
            let (rec, pct) = calculate_token_savings(
                MetricValue::available(b),
                MetricValue::available(t),
                src.clone(),
                None,
            )?;
            (rec.value, pct)
        }
        _ => (
            MetricValue::unavailable(
                UnavailableReason::MissingProviderTelemetry,
                Some("Missing baseline or treatment total input tokens".into()),
            ),
            RatioMetric::unavailable(
                UnavailableReason::MissingProviderTelemetry,
                Some("Missing baseline or treatment total input tokens".into()),
                None,
                base.total_input_tokens,
                EvidenceLevel::CounterfactualBenchmark,
                src.clone(),
                None,
            ),
        ),
    };
    let out_saved = match (base.output_tokens, treat.output_tokens) {
        (Some(b), Some(t)) => {
            calculate_token_savings(
                MetricValue::available(b),
                MetricValue::available(t),
                src,
                None,
            )?
            .0
            .value
        }
        _ => MetricValue::unavailable(
            UnavailableReason::MissingProviderTelemetry,
            Some("Missing baseline or treatment output tokens".into()),
        ),
    };
    Ok(Some(EvidenceTokenDelta {
        evidence_level: label.to_string(),
        baseline_input_tokens: base.total_input_tokens,
        treatment_input_tokens: treat.total_input_tokens,
        net_input_tokens_saved: in_saved,
        input_token_savings_percent: in_pct,
        baseline_output_tokens: base.output_tokens,
        treatment_output_tokens: treat.output_tokens,
        net_output_tokens_saved: out_saved,
    }))
}

/// Build the combined efficiency report (`engram stats efficiency`).
pub fn build_efficiency_report(
    root: &Path,
    session_filter: Option<&str>,
    since: Option<&str>,
    baseline_session: Option<&str>,
    pair_file: Option<&Path>,
) -> Result<EfficiencyReport, InsightsStoreError> {
    if baseline_session.is_some() && session_filter.is_none() {
        return Err(InsightsStoreError::Validation(
            "--baseline-session requires --session <TREATMENT_SESSION_ID>".into(),
        ));
    }
    if pair_file.is_some() && baseline_session.is_some() {
        return Err(InsightsStoreError::Validation(
            "Do not combine --pair-file with --baseline-session".into(),
        ));
    }

    let observed = build_agent_stats_report(root, session_filter, since)?;
    let pair_file_comparison = pair_file.map(compare_pair_file).transpose()?;
    let agent_comparison = match (baseline_session, session_filter) {
        (Some(base_id), Some(treat_id)) => {
            if base_id == treat_id {
                return Err(InsightsStoreError::Validation(format!(
                    "Self-comparison rejected: baseline and session are both '{base_id}'"
                )));
            }
            let base = build_agent_stats_report(root, Some(base_id), None)?;
            let treat = build_agent_stats_report(root, Some(treat_id), None)?;
            let mut incompat = Vec::new();
            if base.events_total == 0 || treat.events_total == 0 {
                incompat.push("MISSING_SESSION_TELEMETRY".to_string());
            }
            if base.sessions_partial_or_incomplete > 0 || treat.sessions_partial_or_incomplete > 0 {
                incompat.push("INCOMPLETE_SESSION".to_string());
            }
            if base.reconciliation.total_issues > 0 || treat.reconciliation.total_issues > 0 {
                incompat.push("RECONCILIATION_ISSUES".to_string());
            }
            if base.provider_verified_tokens.incomplete_token_responses > 0
                || treat.provider_verified_tokens.incomplete_token_responses > 0
                || base.locally_tokenized_tokens.incomplete_token_responses > 0
                || treat.locally_tokenized_tokens.incomplete_token_responses > 0
            {
                incompat.push("INCOMPLETE_TOKEN_BUCKETS".to_string());
            }
            if base.providers_seen.is_empty() || treat.providers_seen.is_empty() {
                incompat.push("MISSING_PROVIDER_IDENTITY".to_string());
            } else if base.providers_seen != treat.providers_seen {
                incompat.push("PROVIDER_MISMATCH".to_string());
            }
            if base.models_seen.is_empty() || treat.models_seen.is_empty() {
                incompat.push("MISSING_MODEL_IDENTITY".to_string());
            } else if base.models_seen != treat.models_seen {
                incompat.push("MODEL_MISMATCH".to_string());
            }
            let comparable = incompat.is_empty();
            let pair_ref = format!("agent:{base_id}:{treat_id}");
            let (pv_delta, lt_delta, req_delta, tool_delta) = if comparable {
                (
                    build_token_delta(
                        "PROVIDER_VERIFIED",
                        &pair_ref,
                        &base.provider_verified_tokens,
                        &treat.provider_verified_tokens,
                    )?,
                    build_token_delta(
                        "LOCALLY_TOKENIZED",
                        &pair_ref,
                        &base.locally_tokenized_tokens,
                        &treat.locally_tokenized_tokens,
                    )?,
                    if base.model_requests > 0 && treat.model_requests > 0 {
                        Some(treat.model_requests as i128 - base.model_requests as i128)
                    } else {
                        None
                    },
                    match (base.total_agent_tool_calls, treat.total_agent_tool_calls) {
                        (Some(b), Some(t)) => Some(t as i128 - b as i128),
                        _ => None,
                    },
                )
            } else {
                (None, None, None, None)
            };
            Some(AgentEfficiencyDelta {
                baseline_session_id: base_id.to_string(),
                treatment_session_id: treat_id.to_string(),
                comparable,
                incompatible_reasons: incompat,
                provider_verified_delta: pv_delta,
                locally_tokenized_delta: lt_delta,
                model_request_delta: req_delta,
                tool_call_delta: tool_delta,
                disclaimer: "Observational workflow deltas are not causal proof and never imply provider-billed invoice savings. Token savings fields (net_*_tokens_saved, input_token_savings_percent) are baseline - treatment (positive = savings, negative = overhead). Count deltas (model_request_delta, tool_call_delta) are treatment - baseline (negative = reduction, positive = overhead).".into(),
            })
        }
        _ => None,
    };

    Ok(EfficiencyReport {
        schema_version: STATS_REPORT_SCHEMA_VERSION.to_string(),
        observed,
        agent_comparison,
        pair_file_comparison,
        disclaimer: "Efficiency deltas require a complete, comparable baseline and treatment pair. Missing measurements remain UNAVAILABLE (never 0).".into(),
    })
}

/// Legacy CSV export wrapper preserving event-count `limit` (1..=100_000) and
/// event-timestamp `since` (full sessions with any event `>= since`).
pub fn export_agent_events_csv(
    root: &Path,
    output: &Path,
    force: bool,
    session_filter: Option<&str>,
    since: Option<&str>,
    limit: usize,
) -> Result<ExportResult, InsightsStoreError> {
    if limit == 0 {
        return Err(InsightsStoreError::Validation("limit must be >= 1".into()));
    }
    let target = validate_export_path(root, output, force)?;
    let since_norm = validate_optional_rfc3339(since)?;
    let events = match open_readonly(root)? {
        None => Vec::new(),
        Some(conn) => {
            load_validated_agent_events(&conn, session_filter, since_norm.as_deref(), Some(limit))?
        }
    };
    write_agent_events_csv(&target, force, events)
}

/// Export sanitized agent telemetry events filtered consistently with JSON `export_stats_filtered`
/// (`session`, `status`, session `started_at >= since`, `offset`, and `limit` sessions).
/// Fails closed (never silently truncates) if matching events exceed 100,000 rows.
#[allow(clippy::too_many_arguments)]
pub fn export_agent_events_csv_filtered(
    root: &Path,
    output: &Path,
    force: bool,
    session_filter: Option<&str>,
    status_filter: Option<&str>,
    since: Option<&str>,
    offset: usize,
    limit: usize,
) -> Result<ExportResult, InsightsStoreError> {
    if limit == 0 {
        return Err(InsightsStoreError::Validation("limit must be >= 1".into()));
    }
    crate::insights::report::validate_status_filter(status_filter)?;
    let target = validate_export_path(root, output, force)?;
    let since_norm = validate_optional_rfc3339(since)?;
    let events = match open_readonly(root)? {
        None => Vec::new(),
        Some(conn) => {
            let (_total, rows) = crate::insights::report::query_sessions_bounded(
                &conn,
                session_filter,
                status_filter,
                since_norm.as_deref(),
                offset,
                limit,
            )?;
            let selected_ids: BTreeSet<&str> = rows.iter().map(|r| r.session_id.as_str()).collect();
            const MAX_EXPORT_AGENT_EVENTS: usize = 100_000;
            let loaded = load_validated_agent_events_for_sessions(
                &conn,
                &selected_ids,
                Some(MAX_EXPORT_AGENT_EVENTS + 1),
            )?;
            if loaded.len() > MAX_EXPORT_AGENT_EVENTS {
                return Err(InsightsStoreError::Validation(format!(
                    "Agent CSV export exceeds {MAX_EXPORT_AGENT_EVENTS} events; narrow --session, --status, --since, or --limit to avoid silent truncation"
                )));
            }
            loaded
        }
    };
    write_agent_events_csv(&target, force, events)
}

fn write_agent_events_csv(
    target: &Path,
    force: bool,
    events: Vec<AgentTelemetryEvent>,
) -> Result<ExportResult, InsightsStoreError> {
    let mut csv = String::from(
        "schema_version,record_type,event_id,session_id,parent_event_id,request_id,event_type,timestamp,source_adapter,evidence_level,provider,model,input_tokens,output_tokens,cached_input_tokens,cache_write_input_tokens,cached_output_tokens,tool_name,tool_origin,tool_success,retry_number,duration_ms,currency,cost_micros,cost_is_estimate,cost_trust_boundary,error_code,session_status\n",
    );
    let mut sessions_seen = BTreeSet::new();
    for ev in &events {
        sessions_seen.insert(ev.session_id.as_str());
        let status_s = ev.session_status.map(|s| match s {
            SessionStatus::Active => "active",
            SessionStatus::Completed => "completed",
            SessionStatus::Partial => "partial",
            SessionStatus::Incomplete => "incomplete",
            SessionStatus::InfrastructureFailure => "infrastructure_failure",
            SessionStatus::Cancelled => "cancelled",
        });
        let fields = [
            csv_escape_text(&ev.schema_version),
            "agent_event".to_string(),
            csv_escape_text(&ev.event_id),
            csv_escape_text(&ev.session_id),
            csv_opt_text(&ev.parent_event_id),
            csv_opt_text(&ev.request_id),
            csv_escape_text(ev.event_type.as_str()),
            csv_escape_text(&ev.timestamp.to_rfc3339()),
            csv_escape_text(&ev.source_adapter),
            csv_escape_text(ev.evidence_level.as_str()),
            ev.provider
                .as_ref()
                .map(|p| csv_escape_text(p.as_str()))
                .unwrap_or_default(),
            csv_opt_text(&ev.model),
            csv_opt_u64(ev.input_tokens),
            csv_opt_u64(ev.output_tokens),
            csv_opt_u64(ev.cached_input_tokens),
            csv_opt_u64(ev.cache_write_input_tokens),
            csv_opt_u64(ev.cached_output_tokens),
            csv_opt_text(&ev.tool_name),
            csv_opt_text(&ev.tool_origin),
            csv_opt_bool(ev.tool_success),
            csv_opt_u64(ev.retry_number.map(u64::from)),
            csv_opt_f64(ev.duration_ms),
            csv_opt_text(&ev.currency),
            csv_opt_u64(ev.cost_micros),
            csv_opt_bool(ev.cost_is_estimate),
            csv_opt_text(&ev.cost_trust_boundary),
            csv_opt_text(&ev.error_code),
            status_s.map(csv_escape_text).unwrap_or_default(),
        ];
        csv.push_str(&fields.join(","));
        csv.push('\n');
    }

    let bytes = csv.into_bytes();
    let bytes_written = bytes.len() as u64;
    atomic_write_bytes(target, &bytes, force)?;
    Ok(ExportResult {
        schema_version: STATS_EXPORT_SCHEMA_VERSION.to_string(),
        format: "csv".to_string(),
        output_path: target.display().to_string(),
        sessions_exported: sessions_seen.len(),
        bytes_written,
    })
}

fn fmt_opt_u64(v: Option<u64>) -> String {
    v.map(|n| n.to_string())
        .unwrap_or_else(|| "UNAVAILABLE".into())
}

fn fmt_opt_ms(v: Option<f64>) -> String {
    v.map(|n| format!("{n:.2} ms"))
        .unwrap_or_else(|| "UNAVAILABLE".into())
}

pub fn format_adapters_list(report: &AdaptersListReport) -> String {
    let mut out = format!(
        "Agent Telemetry Adapters (schema v{}, global tracking: {}, source: {})\n",
        report.schema_version,
        if report.global_tracking_enabled {
            "ENABLED"
        } else {
            "DISABLED"
        },
        report.config_source
    );
    if let Some(ref d) = report.config_diagnostic {
        out.push_str(&format!("  Diagnostic: {d}\n"));
    }
    for a in &report.adapters {
        out.push_str(&format!(
            "  - {:<16} status={:<19} implemented={:<5} enabled={:<5} health={} stored={}\n",
            a.descriptor.adapter_id,
            a.descriptor.support_status.as_str(),
            a.descriptor.implemented,
            a.effective_enabled,
            a.health,
            a.events_stored
        ));
    }
    out
}

pub fn format_adapter_status(report: &AdaptersListReport) -> String {
    let mut out = format_adapters_list(report);
    for a in &report.adapters {
        out.push_str(&format!(
            "\n  [{}] {}\n    Mechanism:   {}\n    Counts:      accepted={} dup={} ignored={} rejected={}\n    Limitations: {}\n",
            a.descriptor.adapter_id,
            a.descriptor.display_name,
            a.descriptor.mechanism,
            a.accepted_total,
            a.duplicate_total,
            a.ignored_total,
            a.rejected_total,
            a.descriptor.limitations
        ));
        if let Some(ref e) = a.last_error_code {
            out.push_str(&format!("    Last error:  {e}\n"));
        }
    }
    out
}

pub fn format_agent_stats_report(r: &AgentStatsReport) -> String {
    let mut out = format!("Agent Workflow Telemetry (schema v{})\n", r.schema_version);
    out.push_str(&format!(
        "  Database:      {} | Agent schema: {}\n",
        if r.database_available {
            "available"
        } else {
            "absent"
        },
        if r.agent_schema_available {
            "v2"
        } else {
            "unavailable"
        }
    ));
    out.push_str(&format!(
        "  Sessions:      {} observed ({} completed, {} partial/incomplete) | Events: {}\n",
        r.sessions_observed, r.sessions_completed, r.sessions_partial_or_incomplete, r.events_total
    ));
    out.push_str(&format!(
        "  Model calls:   requests={} | responses={} | failed={} | retries={} | round_trips={}\n",
        r.model_requests,
        r.successful_model_requests,
        r.failed_model_requests,
        r.model_retries,
        fmt_opt_u64(r.model_round_trips)
    ));
    out.push_str(&format!(
        "  Tool calls:    total={} | engram_mcp={} (server_recorded={}) | other_mcp={} | non_mcp={} | unclassified={} | failed={}\n",
        fmt_opt_u64(r.total_agent_tool_calls),
        r.engram_mcp_calls,
        fmt_opt_u64(r.engram_mcp_server_recorded_calls),
        r.other_mcp_calls,
        r.non_mcp_tool_calls,
        r.unclassified_tool_calls,
        r.failed_tool_calls
    ));
    let fmt_toks = |label: &str, t: &AgentTokenTotals| {
        format!(
            "  {label:<14} n={} uncached_in={} cache_read={} cache_write={} total_in={} out={} cached_out={}\n",
            t.response_count,
            fmt_opt_u64(t.uncached_input_tokens),
            fmt_opt_u64(t.cache_read_input_tokens),
            fmt_opt_u64(t.cache_write_input_tokens),
            fmt_opt_u64(t.total_input_tokens),
            fmt_opt_u64(t.output_tokens),
            fmt_opt_u64(t.cached_output_tokens),
        )
    };
    out.push_str(&fmt_toks("Provider tok:", &r.provider_verified_tokens));
    out.push_str(&fmt_toks("Local tok:", &r.locally_tokenized_tokens));
    out.push_str(&format!(
        "  Overhead:      engram_ctx={} | engram_op_events={} ({}) | session_dur={}\n",
        fmt_opt_ms(r.engram_context_overhead_ms),
        r.engram_operation_events,
        fmt_opt_ms(r.engram_operation_overhead_ms),
        fmt_opt_ms(r.observed_session_duration_ms)
    ));
    let rec = &r.reconciliation;
    out.push_str(&format!(
        "  Reconcile:     issues={} (missing_resp={} dup_logged={} rej_logged={} scope={} orphan={} unmatched_retry={} partial={} bad_ts={} bad_tok={} bad_parent={})\n",
        rec.total_issues,
        rec.missing_responses,
        rec.duplicate_events_logged,
        rec.rejected_lines_logged,
        rec.duplicate_events_scope,
        rec.orphaned_events,
        rec.unmatched_retries,
        rec.partial_sessions,
        rec.inconsistent_timestamps,
        rec.invalid_token_accounting,
        rec.inconsistent_parent_child
    ));
    out.push_str(&format!(
        "  Coverage:      {:.1}% (complete={}) — {}\n",
        r.telemetry_coverage.coverage_percent,
        r.telemetry_coverage.is_complete_telemetry,
        r.telemetry_coverage.note
    ));
    let fmt_cost_map = |out: &mut String, label: &str, m: &BTreeMap<String, AgentCurrencyCost>| {
        for c in m.values() {
            out.push_str(&format!(
                "  {label:<22} {}={} (n={}, is_estimate={}, boundary={})\n",
                c.currency, c.total_micros, c.record_count, c.is_estimate, c.trust_boundary
            ));
        }
    };
    fmt_cost_map(&mut out, "Resp est cost:", &r.estimated_costs_by_currency);
    fmt_cost_map(
        &mut out,
        "Resp prov cost:",
        &r.provider_reported_costs_by_currency,
    );
    fmt_cost_map(
        &mut out,
        "Resp ext asserted:",
        &r.externally_asserted_costs_by_currency,
    );
    fmt_cost_map(
        &mut out,
        "Summary est cost:",
        &r.session_summary_estimated_costs_by_currency,
    );
    fmt_cost_map(
        &mut out,
        "Summary prov cost:",
        &r.session_summary_provider_reported_costs_by_currency,
    );
    fmt_cost_map(
        &mut out,
        "Summary ext asserted:",
        &r.session_summary_externally_asserted_costs_by_currency,
    );
    if !r.estimated_costs_by_currency.is_empty()
        || !r.provider_reported_costs_by_currency.is_empty()
        || !r.externally_asserted_costs_by_currency.is_empty()
        || !r.session_summary_costs_by_currency.is_empty()
    {
        out.push_str(
            "  Provider billed cost:  UNAVAILABLE (no authoritative invoice verification)\n",
        );
    }
    if let Some(ref note) = r.note {
        out.push_str(&format!("  Note:          {note}\n"));
    }
    out
}

pub fn format_efficiency_report(r: &EfficiencyReport) -> String {
    let mut out = format_agent_stats_report(&r.observed);
    if let Some(ref cmp) = r.agent_comparison {
        out.push_str(&format!(
            "\nObserved Comparison ({} -> {}): comparable={}\n",
            cmp.baseline_session_id, cmp.treatment_session_id, cmp.comparable
        ));
        if !cmp.comparable {
            out.push_str(&format!(
                "  Incompatible reasons: {}\n",
                cmp.incompatible_reasons.join(", ")
            ));
        } else {
            for d in [&cmp.provider_verified_delta, &cmp.locally_tokenized_delta]
                .into_iter()
                .flatten()
            {
                let saved = match &d.net_input_tokens_saved {
                    MetricValue::Available { value } => value.to_string(),
                    MetricValue::Unavailable { reason, .. } => format!("UNAVAILABLE ({reason})"),
                };
                let pct = match &d.input_token_savings_percent.percent {
                    MetricValue::Available { value } => format!("{value:.2}%"),
                    MetricValue::Unavailable { reason, .. } => format!("UNAVAILABLE ({reason})"),
                };
                out.push_str(&format!(
                    "  [{}] input saved={} ({}; {}/{})\n",
                    d.evidence_level,
                    saved,
                    pct,
                    fmt_opt_u64(d.baseline_input_tokens),
                    fmt_opt_u64(d.treatment_input_tokens),
                ));
            }
            if let Some(md) = cmp.model_request_delta {
                out.push_str(&format!("  Model request delta: {md}\n"));
            }
            if let Some(td) = cmp.tool_call_delta {
                out.push_str(&format!("  Tool call delta:     {td}\n"));
            }
        }
        out.push_str(&format!("  {}\n", cmp.disclaimer));
    }
    if let Some(ref pf) = r.pair_file_comparison {
        out.push('\n');
        out.push_str(&crate::insights::report::format_compare_report(pf));
    }
    out.push_str(&format!("\n{}\n", r.disclaimer));
    out
}
