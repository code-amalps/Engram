//! Engram Efficiency Insights — Phase 1 & Phase 2 contracts, accounting, local persistence,
//! and opt-in runtime instrumentation.
//!
//! - [`evidence`]: Explicit evidence levels, provenance, typed unavailable values, and ratios.
//! - [`schema`]: Unified `CanonicalTokenUsage`, provider normalizers (Anthropic, OpenAI),
//!   disjoint request/tool count models, and pricing/cost records.
//! - [`accounting`]: Integer micro-dollar cost math, net token savings, reduction ratios,
//!   and signed estimated cost savings.
//! - [`comparison`]: Counterfactual pair comparability checks and evaluation contracts.
//! - [`config`]: Opt-in default-OFF configuration (`.engram/config.yaml` + `ENGRAM_INSIGHTS=0`).
//! - [`privacy`]: Allowlisted span metadata sanitizer and secret/path redaction.
//! - [`store`]: Isolated `.engram/insights.db` SQLite WAL persistence, migrations, retention, purge.
//! - [`recorder`]: Non-fatal runtime instrumentation handle with nested-span tracking.
//!
//! - [`agent`]: Canonical agent telemetry schema (`v1.0.0`), registry, and strict local JSONL adapters.
//! - [`agent_report`]: Adapter management, reconciliation checks, efficiency deltas, and exports.
//! - [`report`]: Read-only summary, session, comparison, explain, and export reporting (`engram stats`).

pub mod accounting;
pub mod agent;
pub mod agent_report;
pub mod comparison;
pub mod config;
pub mod evidence;
pub mod privacy;
pub mod recorder;
pub mod report;
pub mod schema;
pub mod store;

pub use accounting::{
    calculate_cost_breakdown, calculate_estimated_cost_savings, calculate_reduction_ratio,
    calculate_token_cost_ceil, calculate_token_savings,
};
pub use agent::{
    AGENT_TELEMETRY_SCHEMA_VERSION, AdapterCapabilities, AdapterDescriptor, AdapterSupportStatus,
    AgentAdapter, AgentEventEvidence, AgentEventType, AgentIngestReport, AgentPurgeReport,
    AgentTelemetryEvent, CanonicalAdapter, ClaudeCodeAdapter, MAX_AGENT_EVENT_BYTES,
    ParseLineOutcome, classify_claude_tool_origin, compute_agent_idempotency_key,
    find_adapter_descriptor, known_adapters, parse_decimal_usd_to_micros, read_bounded_line,
    resolve_implemented_adapter,
};
pub use agent_report::{
    AdapterStatusEntry, AdaptersListReport, AgentCurrencyCost, AgentEfficiencyDelta,
    AgentStatsReport, AgentTokenTotals, EfficiencyReport, EvidenceTokenDelta,
    ReconciliationSummary, TelemetryCoverage, build_agent_stats_report, build_efficiency_report,
    export_agent_events_csv, export_agent_events_csv_filtered, format_adapter_status,
    format_adapters_list, format_agent_stats_report, format_efficiency_report,
    ingest_agent_events_file, list_adapters, purge_agent_telemetry_confirmed, set_adapter_enabled,
};
pub use comparison::{
    ComparisonDescriptor, CounterfactualPair, IncompatibilityReason, PairEvaluationResult,
    SessionSnapshot, ValidPairEvaluation,
};
pub use config::{
    AdapterConfig, DEFAULT_RETENTION_DAYS, InsightsConfig, InsightsConfigResolution,
    MAX_RETENTION_DAYS, MIN_RETENTION_DAYS,
};
pub use evidence::{
    EvidenceLevel, InsightsError, MeasurementSource, MetricRecord, MetricValue, RatioMetric,
    UnavailableReason,
};
pub use privacy::{METADATA_ALLOWLIST, hash_identifier, redact_diagnostic, sanitize_span_metadata};
pub use recorder::{InsightsRecorder, current_active_context, record_observable_span};
pub use report::{
    CostRecordSummary, CurrencyCostSummary, ExportResult, InsightsStatusReport, MetricExplanation,
    OperationSummary, STATS_EXPORT_SCHEMA_VERSION, STATS_REPORT_SCHEMA_VERSION,
    SessionDetailReport, SessionListReport, SpanSummary, StatsCompareReport, StatsExplainReport,
    StatsExportBundle, StatsSummaryReport, TokenEvidenceGroup, TokenMeasurementSummary,
    build_stats_summary, compare_pair_file, compare_persisted_sessions, explain_metrics,
    export_stats, export_stats_filtered, format_compare_report, format_explain_report,
    format_session_detail, format_stats_summary, insights_status, list_sessions,
    purge_insights_confirmed, session_detail, set_insights_enabled, validate_export_path,
};
pub use schema::{
    CacheRateFallbackPolicy, CanonicalTokenUsage, ContextTokenBreakdown, CostBreakdown,
    CostEvidenceKind, EstimatedCostRecord, InvoiceAuthorityVerifier, InvoiceVerificationEvidence,
    PricingCategory, PricingSnapshot, ProviderKind, RequestLifecycleCounts, SessionStatus,
    ToolCallCounts, canonical_pricing_sha256, canonical_usage_sha256, normalize_anthropic_usage,
    normalize_openai_usage,
};
pub use store::{
    CURRENT_INSIGHTS_SCHEMA_VERSION, ContextTokenDiagnostics, ENGRAM_MCP_CALL_SQL_PREDICATE,
    INSIGHTS_DB_FILENAME, InsightsStore, InsightsStoreError, PersistOutcome, PurgeFilesReport,
    PurgeReport, SpanFinalizeOutcome, SpanRecord, StoredSessionSummary, insights_db_path,
    purge_insights_files,
};
