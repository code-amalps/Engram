//! Dedicated isolated SQLite persistence for Engram Efficiency Insights (Phase 2).
//!
//! # Guarantees
//! - Isolated file at `.engram/insights.db` (never touches `derived_symbols.db`,
//!   `knowledge_graph.db`, or `.engram/events/`).
//! - WAL journal mode + `synchronous = FULL` (durable against crashes; trade-off documented)
//!   + `foreign_keys = ON` + `busy_timeout = 5000ms`.
//! - Versioned schema migrations with explicit `IncompatibleSchema` failure for newer DBs.
//! - Corruption detection via `PRAGMA quick_check` on open (never silently resets data).
//! - Transactional writes (`BEGIN IMMEDIATE`), idempotency keys, and `CASCADE` cleanup.
//! - Non-double-counting overhead aggregation (top-level overhead spans only).
//! - Strict accounting validation on both write and reload (`None` stays SQL `NULL`).

use crate::empirical_live::budget::MicroDollars;
use crate::insights::comparison::{CounterfactualPair, IncompatibilityReason};
use crate::insights::evidence::{EvidenceLevel, InsightsError, MeasurementSource};
use crate::insights::privacy::{hash_identifier, redact_diagnostic, sanitize_span_metadata};
use crate::insights::schema::{
    CanonicalTokenUsage, CostBreakdown, CostEvidenceKind, InvoiceVerificationEvidence,
    PricingSnapshot, ProviderKind, canonical_pricing_sha256, canonical_usage_sha256,
};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cell::Cell;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

thread_local! {
    static SQL_QUERY_COUNT: Cell<u64> = const { Cell::new(0) };
}

/// Increment the per-thread SQLite statement execution counter used by reader scaling checks.
#[inline]
pub(crate) fn note_sql_query() {
    SQL_QUERY_COUNT.with(|c| c.set(c.get().saturating_add(1)));
}

#[inline]
pub(crate) fn sql_prepare<'c>(
    conn: &'c Connection,
    sql: &str,
) -> rusqlite::Result<rusqlite::Statement<'c>> {
    note_sql_query();
    conn.prepare(sql)
}

#[inline]
pub(crate) fn sql_query_row<T, P, F>(
    conn: &Connection,
    sql: &str,
    params: P,
    f: F,
) -> rusqlite::Result<T>
where
    P: rusqlite::Params,
    F: FnOnce(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
{
    note_sql_query();
    conn.query_row(sql, params, f)
}

#[inline]
pub(crate) fn sql_unchecked_tx(conn: &Connection) -> rusqlite::Result<rusqlite::Transaction<'_>> {
    note_sql_query();
    conn.unchecked_transaction()
}

#[doc(hidden)]
pub fn reset_insights_sql_query_count() {
    SQL_QUERY_COUNT.with(|c| c.set(0));
}

#[doc(hidden)]
pub fn insights_sql_query_count() -> u64 {
    SQL_QUERY_COUNT.with(|c| c.get())
}

pub const CURRENT_INSIGHTS_SCHEMA_VERSION: u32 = 2;
pub const INSIGHTS_DB_FILENAME: &str = "insights.db";
pub const INSIGHTS_BUSY_TIMEOUT_MS: u64 = 5_000;

/// Canonical fixed-width UTC RFC-3339 representation (`YYYY-MM-DDTHH:MM:SS.nnnnnnnnnZ`)
/// used for all newly written `insights_sessions.started_at` values so precision is never
/// truncated and equivalent UTC instants share one representation.
pub(crate) fn canonical_session_timestamp(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}

/// Canonical SQL predicate defining an Engram MCP tool call (single source of truth
/// shared across `store.rs`, `report.rs`, summary, session detail, compare, and export).
pub const ENGRAM_MCP_CALL_SQL_PREDICATE: &str = "span_kind = 'mcp_call' AND origin = 'engram_mcp'";

pub(crate) struct RawOverheadSpanRow {
    pub(crate) span_id: String,
    pub(crate) parent_span_id: Option<String>,
    pub(crate) is_engram_overhead: bool,
    pub(crate) duration_ms: Option<f64>,
}

/// Pure, cycle-safe, arbitrary-depth iterative walk over one session's spans.
/// Uses exact `HashSet<String>` identity (no delimiter collisions, no depth cap).
/// Returns `None` if no timed root overhead span exists, `Some(sum)` otherwise.
pub(crate) fn compute_effective_overhead_ms(
    rows: &[RawOverheadSpanRow],
    session_id: &str,
) -> Result<Option<f64>, InsightsStoreError> {
    use std::collections::{HashMap, HashSet};
    let mut by_id: HashMap<&str, &RawOverheadSpanRow> = HashMap::with_capacity(rows.len());
    let mut children: HashMap<&str, Vec<&RawOverheadSpanRow>> = HashMap::new();
    for r in rows {
        if r.is_engram_overhead
            && let Some(d) = r.duration_ms
            && (!d.is_finite() || d < 0.0)
        {
            return Err(InsightsStoreError::CorruptedDatabase(format!(
                "Session '{session_id}' contains negative or non-finite span duration_ms"
            )));
        }
        by_id.insert(r.span_id.as_str(), r);
    }
    let mut roots: Vec<&RawOverheadSpanRow> = Vec::new();
    for r in rows {
        match r.parent_span_id.as_deref() {
            Some(pid) if by_id.contains_key(pid) => {
                children.entry(pid).or_default().push(r);
            }
            // Missing or cross-session parent is treated cleanly as an in-session root.
            _ => roots.push(r),
        }
    }

    let mut visited: HashSet<&str> = HashSet::with_capacity(rows.len());
    let mut stack: Vec<(&RawOverheadSpanRow, bool)> =
        roots.into_iter().map(|r| (r, false)).collect();
    let mut sum: Option<f64> = None;

    while let Some((node, has_overhead_ancestor)) = stack.pop() {
        if !visited.insert(node.span_id.as_str()) {
            continue;
        }
        if node.is_engram_overhead
            && !has_overhead_ancestor
            && let Some(d) = node.duration_ms
        {
            sum = Some(sum.unwrap_or(0.0) + d);
        }
        let child_has_anc = has_overhead_ancestor || node.is_engram_overhead;
        if let Some(kids) = children.get(node.span_id.as_str()) {
            for kid in kids {
                stack.push((*kid, child_has_anc));
            }
        }
    }
    if let Some(t) = sum
        && !t.is_finite()
    {
        return Err(InsightsStoreError::CorruptedDatabase(format!(
            "Session '{session_id}' overhead duration overflowed to non-finite value"
        )));
    }
    Ok(sum)
}

/// Arbitrary-depth, cycle-safe, delimiter-free effective Engram overhead for a single session.
pub(crate) fn query_session_effective_overhead_ms(
    conn: &Connection,
    session_id: &str,
) -> Result<Option<f64>, InsightsStoreError> {
    let mut stmt = sql_prepare(
        conn,
        "SELECT span_id, parent_span_id, is_engram_overhead, duration_ms
         FROM insights_spans
         WHERE session_id = ?1",
    )?;
    let rows = stmt
        .query_map(params![session_id], |r| {
            Ok(RawOverheadSpanRow {
                span_id: r.get(0)?,
                parent_span_id: r.get(1)?,
                is_engram_overhead: r.get::<_, i64>(2)? != 0,
                duration_ms: r.get(3)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    compute_effective_overhead_ms(&rows, session_id)
}

/// Arbitrary-depth, cycle-safe, delimiter-free effective Engram overhead across completed sessions.
pub(crate) fn query_completed_effective_overhead_ms(
    conn: &Connection,
    since: Option<&str>,
) -> Result<Option<f64>, InsightsStoreError> {
    use std::collections::BTreeMap;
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
    let mut by_session: BTreeMap<String, Vec<RawOverheadSpanRow>> = BTreeMap::new();
    match since_dt {
        Some(sdt) => {
            let mut stmt = sql_prepare(
                conn,
                "SELECT sp.session_id, ses.started_at, sp.span_id, sp.parent_span_id, sp.is_engram_overhead, sp.duration_ms
                 FROM insights_spans sp
                 JOIN insights_sessions ses ON ses.session_id = sp.session_id
                 WHERE ses.status = 'completed'",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    RawOverheadSpanRow {
                        span_id: r.get(2)?,
                        parent_span_id: r.get(3)?,
                        is_engram_overhead: r.get::<_, i64>(4)? != 0,
                        duration_ms: r.get(5)?,
                    },
                ))
            })?;
            for item in rows {
                let (sid, started_at, row) = item?;
                let st_dt = DateTime::parse_from_rfc3339(&started_at)
                    .map_err(|e| {
                        InsightsStoreError::CorruptedDatabase(format!(
                            "Invalid RFC-3339 started_at on session '{sid}': {e}"
                        ))
                    })?
                    .with_timezone(&Utc);
                if st_dt >= sdt {
                    by_session.entry(sid).or_default().push(row);
                }
            }
        }
        None => {
            let mut stmt = sql_prepare(
                conn,
                "SELECT sp.session_id, sp.span_id, sp.parent_span_id, sp.is_engram_overhead, sp.duration_ms
                 FROM insights_spans sp
                 JOIN insights_sessions ses ON ses.session_id = sp.session_id
                 WHERE ses.status = 'completed'",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    RawOverheadSpanRow {
                        span_id: r.get(1)?,
                        parent_span_id: r.get(2)?,
                        is_engram_overhead: r.get::<_, i64>(3)? != 0,
                        duration_ms: r.get(4)?,
                    },
                ))
            })?;
            for item in rows {
                let (sid, row) = item?;
                by_session.entry(sid).or_default().push(row);
            }
        }
    }
    let mut total: Option<f64> = None;
    for (sid, rows) in &by_session {
        if let Some(s_sum) = compute_effective_overhead_ms(rows, sid)? {
            total = Some(total.unwrap_or(0.0) + s_sum);
        }
    }
    if let Some(t) = total
        && !t.is_finite()
    {
        return Err(InsightsStoreError::CorruptedDatabase(
            "Aggregated overhead duration overflowed to non-finite value".into(),
        ));
    }
    Ok(total)
}

/// Explicit storage error hierarchy preserving failure diagnostics without masking corruption.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InsightsStoreError {
    Io(String),
    Sqlite(String),
    CorruptedDatabase(String),
    IncompatibleSchema { found: u32, supported: u32 },
    Validation(String),
    NotFound(String),
}

impl fmt::Display for InsightsStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(m) => write!(f, "Insights storage I/O error: {m}"),
            Self::Sqlite(m) => write!(f, "Insights SQLite error: {m}"),
            Self::CorruptedDatabase(m) => write!(f, "Insights database corrupted: {m}"),
            Self::IncompatibleSchema { found, supported } => write!(
                f,
                "Incompatible insights schema version {found} (supported: <= {supported})"
            ),
            Self::Validation(m) => write!(f, "Insights validation error: {m}"),
            Self::NotFound(m) => write!(f, "Insights record not found: {m}"),
        }
    }
}

impl std::error::Error for InsightsStoreError {}

impl From<rusqlite::Error> for InsightsStoreError {
    fn from(e: rusqlite::Error) -> Self {
        let msg = redact_diagnostic(&e.to_string());
        match e.sqlite_error_code() {
            Some(rusqlite::ErrorCode::DatabaseCorrupt)
            | Some(rusqlite::ErrorCode::NotADatabase) => Self::CorruptedDatabase(msg),
            _ => Self::Sqlite(msg),
        }
    }
}

impl From<InsightsError> for InsightsStoreError {
    fn from(e: InsightsError) -> Self {
        Self::Validation(e.to_string())
    }
}

/// Outcome of an idempotent persistence call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PersistOutcome {
    Inserted,
    DuplicateIgnored,
}

/// Outcome of finalizing an active span.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpanFinalizeOutcome {
    Finalized,
    AlreadyFinalized,
}

fn is_busy_error(e: &rusqlite::Error) -> bool {
    matches!(
        e.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseBusy) | Some(rusqlite::ErrorCode::DatabaseLocked)
    )
}

enum OpenStepError {
    Busy(rusqlite::Error),
    Fatal(InsightsStoreError),
}

impl From<rusqlite::Error> for OpenStepError {
    fn from(e: rusqlite::Error) -> Self {
        if is_busy_error(&e) {
            Self::Busy(e)
        } else {
            Self::Fatal(InsightsStoreError::from(e))
        }
    }
}

impl From<InsightsStoreError> for OpenStepError {
    fn from(e: InsightsStoreError) -> Self {
        Self::Fatal(e)
    }
}

fn retry_busy_step<T>(
    mut op: impl FnMut() -> Result<T, OpenStepError>,
) -> Result<T, InsightsStoreError> {
    const MAX_ATTEMPTS: usize = 12;
    let mut last_err = None;
    for attempt in 0..MAX_ATTEMPTS {
        match op() {
            Ok(v) => return Ok(v),
            Err(OpenStepError::Busy(e)) => {
                last_err = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(5 * (attempt as u64 + 1)));
            }
            Err(OpenStepError::Fatal(e)) => return Err(e),
        }
    }
    Err(last_err
        .map(InsightsStoreError::from)
        .unwrap_or_else(|| InsightsStoreError::Sqlite("database busy".into())))
}

fn to_sql_u64(v: u64, field: &str) -> Result<i64, InsightsStoreError> {
    i64::try_from(v).map_err(|_| {
        InsightsStoreError::Validation(format!("{field} ({v}) exceeds SQLite signed i64 range"))
    })
}

fn from_sql_u64(v: i64, field: &str) -> Result<u64, InsightsStoreError> {
    u64::try_from(v).map_err(|_| {
        InsightsStoreError::CorruptedDatabase(format!("Negative value ({v}) stored in {field}"))
    })
}

fn parse_rfc3339_strict(s: &str, field: &str) -> Result<DateTime<Utc>, InsightsStoreError> {
    DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| {
            InsightsStoreError::CorruptedDatabase(format!(
                "Invalid RFC-3339 timestamp in {field}: {e}"
            ))
        })
}

/// Span write payload capturing observable Engram events and optional parent linkage.
#[derive(Debug, Clone)]
pub struct SpanRecord {
    pub span_id: String,
    pub session_id: String,
    pub parent_span_id: Option<String>,
    pub span_kind: String,
    pub logical_request_id: Option<String>,
    pub attempt_number: Option<u32>,
    pub tool_name: Option<String>,
    pub origin: String,
    pub status: String,
    pub error_code: Option<String>,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub duration_ms: Option<f64>,
    pub is_engram_overhead: bool,
    pub payload_bytes: Option<u64>,
    pub evidence_level: EvidenceLevel,
    pub source_kind: String,
    pub idempotency_key: Option<String>,
    pub metadata: Option<Value>,
}

/// Optional context-budget diagnostic token metrics attached to a token measurement row.
#[derive(Debug, Clone, Default)]
pub struct ContextTokenDiagnostics {
    pub retrieved_tokens: Option<u64>,
    pub excluded_tokens: Option<u64>,
    pub instruction_overhead_tokens: Option<u64>,
    pub wire_overhead_tokens: Option<u64>,
}

/// Persisted session summary returned by internal read/test helpers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredSessionSummary {
    pub session_id: String,
    pub repo_id: String,
    pub revision: Option<String>,
    pub runtime_id: String,
    pub arm: String,
    pub pair_id: Option<String>,
    pub status: String,
    pub incomplete_reason: Option<String>,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub e2e_duration_ms: Option<f64>,
    pub dropped_events_count: u64,
}

/// Summary returned by retention purge operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PurgeReport {
    pub deleted_sessions: usize,
    pub cutoff_utc: DateTime<Utc>,
}

/// Summary returned by [`purge_insights_files`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurgeFilesReport {
    pub removed_files: Vec<String>,
}

/// Canonical path to the isolated Insights SQLite database inside `root/.engram/`.
pub fn insights_db_path(root: &Path) -> PathBuf {
    root.join(".engram").join(INSIGHTS_DB_FILENAME)
}

/// Delete only the Insights SQLite database and its WAL/SHM sidecars.
/// Never modifies `derived_symbols.db`, `knowledge_graph.db`, `events/`, or YAML files.
pub fn purge_insights_files(root: &Path) -> Result<PurgeFilesReport, InsightsStoreError> {
    let base = insights_db_path(root);
    let mut removed_files = Vec::new();
    for suffix in ["", "-wal", "-shm"] {
        let candidate = PathBuf::from(format!("{}{}", base.display(), suffix));
        if candidate.exists() {
            fs::remove_file(&candidate)
                .map_err(|e| InsightsStoreError::Io(redact_diagnostic(&e.to_string())))?;
            removed_files.push(format!(".engram/{INSIGHTS_DB_FILENAME}{suffix}"));
        }
    }
    Ok(PurgeFilesReport { removed_files })
}

/// Handle to `.engram/insights.db`.
pub struct InsightsStore {
    conn: Connection,
    path: PathBuf,
}

impl InsightsStore {
    /// Open or create `.engram/insights.db`, validate integrity, configure WAL mode,
    /// and apply pending schema migrations transactionally.
    pub fn open(root: &Path) -> Result<Self, InsightsStoreError> {
        let dir = root.join(".engram");
        fs::create_dir_all(&dir)
            .map_err(|e| InsightsStoreError::Io(redact_diagnostic(&e.to_string())))?;
        Self::open_at_path(&dir.join(INSIGHTS_DB_FILENAME))
    }

    /// Open an isolated Insights database at an explicit path (used by tests).
    pub fn open_at_path(path: &Path) -> Result<Self, InsightsStoreError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|e| InsightsStoreError::Io(redact_diagnostic(&e.to_string())))?;
        }
        let mut conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_millis(INSIGHTS_BUSY_TIMEOUT_MS))?;

        // Step 1: Detect corrupted or non-SQLite files before attempting DDL.
        retry_busy_step(|| {
            let check: String = conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
            if check != "ok" {
                return Err(OpenStepError::Fatal(InsightsStoreError::CorruptedDatabase(
                    redact_diagnostic(&check),
                )));
            }
            Ok(())
        })?;

        // Step 2: Check existing schema version BEFORE changing journal mode so we never
        // mutate an incompatible future-version database.
        retry_busy_step(|| {
            let has_migrations_table: bool = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'insights_schema_migrations'",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .map(|c| c > 0)?;
            if has_migrations_table {
                let max_version: u32 = conn.query_row(
                    "SELECT COALESCE(MAX(version), 0) FROM insights_schema_migrations",
                    [],
                    |r| r.get(0),
                )?;
                if max_version > CURRENT_INSIGHTS_SCHEMA_VERSION {
                    return Err(OpenStepError::Fatal(
                        InsightsStoreError::IncompatibleSchema {
                            found: max_version,
                            supported: CURRENT_INSIGHTS_SCHEMA_VERSION,
                        },
                    ));
                }
            }
            Ok(())
        })?;

        // Step 3: Enable WAL + FULL durability + foreign keys (single bounded retry on SQLITE_BUSY).
        retry_busy_step(|| {
            conn.execute_batch(
                "PRAGMA journal_mode = WAL;
                 PRAGMA synchronous = FULL;
                 PRAGMA foreign_keys = ON;",
            )?;
            Ok(())
        })?;

        // Step 4: Transactional migration (acquires BEGIN IMMEDIATE before reading version).
        retry_busy_step(|| run_migrations(&mut conn).map_err(OpenStepError::Fatal))?;
        Ok(Self {
            conn,
            path: path.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Query the active SQLite journal mode (expected: `"wal"`).
    pub fn journal_mode(&self) -> Result<String, InsightsStoreError> {
        let mode: String = self
            .conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
        Ok(mode.to_ascii_lowercase())
    }

    /// Return the current applied schema version.
    pub fn schema_version(&self) -> Result<u32, InsightsStoreError> {
        let ver: u32 = self.conn.query_row(
            "SELECT COALESCE(MAX(version), 0) FROM insights_schema_migrations",
            [],
            |r| r.get(0),
        )?;
        Ok(ver)
    }

    /// Begin a new session record idempotently.
    #[allow(clippy::too_many_arguments)]
    pub fn start_session(
        &mut self,
        session_id: &str,
        repo_root: &Path,
        revision: Option<&str>,
        runtime_id: &str,
        arm: &str,
        pair_id: Option<&str>,
        started_at: DateTime<Utc>,
    ) -> Result<PersistOutcome, InsightsStoreError> {
        // Match `storage::project_id` canonicalization (never store raw absolute path).
        let clean_root = repo_root
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_lowercase()
            .replace('\\', "/");
        let repo_id = hash_identifier(&clean_root);
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "INSERT OR IGNORE INTO insights_sessions (
                session_id, repo_id, revision, runtime_id, arm, pair_id,
                status, incomplete_reason, started_at, ended_at, e2e_duration_ms, dropped_events_count
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'active', NULL, ?7, NULL, NULL, 0)",
            params![
                session_id,
                repo_id,
                revision,
                runtime_id,
                arm,
                pair_id,
                canonical_session_timestamp(started_at),
            ],
        )?;
        tx.commit()?;
        Ok(if changed == 1 {
            PersistOutcome::Inserted
        } else {
            PersistOutcome::DuplicateIgnored
        })
    }

    /// Transactionally finalize a session as `completed`, `partial`, `incomplete`,
    /// `infrastructure_failure`, or `cancelled`.
    /// Rejects claiming `completed` when `dropped_events_count > 0`.
    pub fn finalize_session(
        &mut self,
        session_id: &str,
        status: &str,
        incomplete_reason: Option<&str>,
        ended_at: DateTime<Utc>,
        e2e_duration_ms: Option<f64>,
        dropped_events_count: u64,
    ) -> Result<(), InsightsStoreError> {
        if !matches!(
            status,
            "completed" | "partial" | "incomplete" | "infrastructure_failure" | "cancelled"
        ) {
            return Err(InsightsStoreError::Validation(format!(
                "Invalid session final status: {status}"
            )));
        }
        if status == "completed" && dropped_events_count > 0 {
            return Err(InsightsStoreError::Validation(format!(
                "Cannot finalize session '{session_id}' as 'completed' with {dropped_events_count} dropped event(s); use 'partial' or 'incomplete'"
            )));
        }
        if let Some(d) = e2e_duration_ms
            && (!d.is_finite() || d < 0.0)
        {
            return Err(InsightsStoreError::Validation(
                "e2e_duration_ms must be finite and non-negative".into(),
            ));
        }
        let dropped_sql = to_sql_u64(dropped_events_count, "dropped_events_count")?;
        let reason_clean = incomplete_reason.map(redact_diagnostic);
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let updated = tx.execute(
            "UPDATE insights_sessions
             SET status = ?2,
                 incomplete_reason = ?3,
                 ended_at = ?4,
                 e2e_duration_ms = ?5,
                 dropped_events_count = ?6
             WHERE session_id = ?1 AND status = 'active'",
            params![
                session_id,
                status,
                reason_clean,
                ended_at.to_rfc3339(),
                e2e_duration_ms,
                dropped_sql,
            ],
        )?;
        if updated == 0 {
            let exists: bool = tx
                .query_row(
                    "SELECT COUNT(*) FROM insights_sessions WHERE session_id = ?1",
                    params![session_id],
                    |r| r.get::<_, i64>(0),
                )
                .map(|c| c > 0)?;
            if !exists {
                return Err(InsightsStoreError::NotFound(format!(
                    "Session '{session_id}'"
                )));
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Explicitly transition stale `active` sessions and open spans (e.g., after a crash)
    /// to `incomplete` with `PROCESS_INTERRUPTED`. Does not fabricate end durations.
    pub fn mark_interrupted_sessions(
        &mut self,
        except_session_id: Option<&str>,
    ) -> Result<usize, InsightsStoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let count = match except_session_id {
            Some(active_id) => {
                tx.execute(
                    "UPDATE insights_spans
                     SET status = 'incomplete',
                         error_code = 'PROCESS_INTERRUPTED'
                     WHERE status = 'active' AND session_id != ?1",
                    params![active_id],
                )?;
                tx.execute(
                    "UPDATE insights_sessions
                     SET status = 'incomplete',
                         incomplete_reason = 'PROCESS_INTERRUPTED'
                     WHERE status = 'active' AND session_id != ?1",
                    params![active_id],
                )?
            }
            None => {
                tx.execute(
                    "UPDATE insights_spans
                     SET status = 'incomplete',
                         error_code = 'PROCESS_INTERRUPTED'
                     WHERE status = 'active'",
                    [],
                )?;
                tx.execute(
                    "UPDATE insights_sessions
                     SET status = 'incomplete',
                         incomplete_reason = 'PROCESS_INTERRUPTED'
                     WHERE status = 'active'",
                    [],
                )?
            }
        };
        tx.commit()?;
        Ok(count)
    }

    /// Finalize an active span exactly once with its terminal status, monotonic duration,
    /// bytes, and metadata. Already-finalized spans are never overwritten or reopened.
    #[allow(clippy::too_many_arguments)]
    pub fn finish_span(
        &mut self,
        span_id: &str,
        status: &str,
        error_code: Option<&str>,
        ended_at: DateTime<Utc>,
        duration_ms: f64,
        payload_bytes: Option<u64>,
        metadata: Option<&Value>,
    ) -> Result<SpanFinalizeOutcome, InsightsStoreError> {
        if !matches!(status, "ok" | "error" | "incomplete" | "cancelled") {
            return Err(InsightsStoreError::Validation(format!(
                "Invalid terminal span status: {status}"
            )));
        }
        if !duration_ms.is_finite() || duration_ms < 0.0 {
            return Err(InsightsStoreError::Validation(
                "duration_ms must be finite and non-negative".into(),
            ));
        }
        let payload_sql = payload_bytes
            .map(|n| to_sql_u64(n, "payload_bytes"))
            .transpose()?;
        let error_clean = error_code.map(redact_diagnostic);
        let metadata_json = metadata.and_then(sanitize_span_metadata);
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let updated = tx.execute(
            "UPDATE insights_spans
             SET status = ?2,
                 error_code = ?3,
                 ended_at = ?4,
                 duration_ms = ?5,
                 payload_bytes = ?6,
                 metadata_json = ?7
             WHERE span_id = ?1 AND status = 'active'",
            params![
                span_id,
                status,
                error_clean,
                ended_at.to_rfc3339(),
                duration_ms,
                payload_sql,
                metadata_json,
            ],
        )?;
        if updated == 0 {
            let exists: Option<String> = tx
                .query_row(
                    "SELECT status FROM insights_spans WHERE span_id = ?1",
                    params![span_id],
                    |r| r.get(0),
                )
                .optional()?;
            if exists.is_none() {
                return Err(InsightsStoreError::NotFound(format!("Span '{span_id}'")));
            }
            tx.commit()?;
            return Ok(SpanFinalizeOutcome::AlreadyFinalized);
        }
        tx.commit()?;
        Ok(SpanFinalizeOutcome::Finalized)
    }

    /// Record a single observable span idempotently (no prompt, completion, or source text).
    pub fn record_span(&mut self, span: &SpanRecord) -> Result<PersistOutcome, InsightsStoreError> {
        if !matches!(
            span.status.as_str(),
            "active" | "ok" | "error" | "incomplete" | "cancelled"
        ) {
            return Err(InsightsStoreError::Validation(format!(
                "Invalid span status: {}",
                span.status
            )));
        }
        if let Some(d) = span.duration_ms
            && (!d.is_finite() || d < 0.0)
        {
            return Err(InsightsStoreError::Validation(
                "duration_ms must be finite and non-negative".into(),
            ));
        }
        let payload_sql = span
            .payload_bytes
            .map(|n| to_sql_u64(n, "payload_bytes"))
            .transpose()?;
        let error_clean = span.error_code.as_deref().map(redact_diagnostic);
        let metadata_json = span.metadata.as_ref().and_then(sanitize_span_metadata);
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "INSERT OR IGNORE INTO insights_spans (
                span_id, session_id, parent_span_id, span_kind, logical_request_id,
                attempt_number, tool_name, origin, status, error_code,
                started_at, ended_at, duration_ms, is_engram_overhead, payload_bytes,
                evidence_level, source_kind, idempotency_key, metadata_json
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5,
                ?6, ?7, ?8, ?9, ?10,
                ?11, ?12, ?13, ?14, ?15,
                ?16, ?17, ?18, ?19
            )",
            params![
                span.span_id,
                span.session_id,
                span.parent_span_id,
                span.span_kind,
                span.logical_request_id,
                span.attempt_number.map(i64::from),
                span.tool_name,
                span.origin,
                span.status,
                error_clean,
                span.started_at.to_rfc3339(),
                span.ended_at.map(|t| t.to_rfc3339()),
                span.duration_ms,
                if span.is_engram_overhead { 1i64 } else { 0i64 },
                payload_sql,
                span.evidence_level.as_str(),
                span.source_kind,
                span.idempotency_key,
                metadata_json,
            ],
        )?;
        tx.commit()?;
        Ok(if changed == 1 {
            PersistOutcome::Inserted
        } else {
            PersistOutcome::DuplicateIgnored
        })
    }

    /// Persist a validated [`CanonicalTokenUsage`] row without coercing `None` to `0`.
    #[allow(clippy::too_many_arguments)]
    pub fn record_token_measurement(
        &mut self,
        measurement_id: &str,
        session_id: &str,
        span_id: Option<&str>,
        usage: &CanonicalTokenUsage,
        context_diag: &ContextTokenDiagnostics,
        measured_at: DateTime<Utc>,
        idempotency_key: Option<&str>,
    ) -> Result<PersistOutcome, InsightsStoreError> {
        usage.validate()?;
        let usage_sha = canonical_usage_sha256(usage);
        let provider_str = usage.provider.as_ref().map(|p| p.as_str());
        let uncached_sql = usage
            .uncached_input_tokens
            .map(|n| to_sql_u64(n, "uncached_input_tokens"))
            .transpose()?;
        let read_sql = usage
            .cache_read_input_tokens
            .map(|n| to_sql_u64(n, "cache_read_input_tokens"))
            .transpose()?;
        let write_sql = usage
            .cache_write_input_tokens
            .map(|n| to_sql_u64(n, "cache_write_input_tokens"))
            .transpose()?;
        let out_sql = usage
            .output_tokens
            .map(|n| to_sql_u64(n, "output_tokens"))
            .transpose()?;
        let rep_in_sql = usage
            .provider_reported_total_input_tokens
            .map(|n| to_sql_u64(n, "provider_reported_total_input_tokens"))
            .transpose()?;
        let der_in_sql = usage
            .derived_total_input_tokens
            .map(|n| to_sql_u64(n, "derived_total_input_tokens"))
            .transpose()?;
        let rep_tot_sql = usage
            .provider_reported_total_tokens
            .map(|n| to_sql_u64(n, "provider_reported_total_tokens"))
            .transpose()?;
        let ctx_ret_sql = context_diag
            .retrieved_tokens
            .map(|n| to_sql_u64(n, "context_retrieved_tokens"))
            .transpose()?;
        let ctx_exc_sql = context_diag
            .excluded_tokens
            .map(|n| to_sql_u64(n, "context_excluded_tokens"))
            .transpose()?;
        let ctx_ins_sql = context_diag
            .instruction_overhead_tokens
            .map(|n| to_sql_u64(n, "instruction_overhead_tokens"))
            .transpose()?;
        let ctx_wire_sql = context_diag
            .wire_overhead_tokens
            .map(|n| to_sql_u64(n, "wire_overhead_tokens"))
            .transpose()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "INSERT OR IGNORE INTO insights_token_measurements (
                measurement_id, session_id, span_id, evidence_level,
                provider, model_id, response_id, tokenizer_id, tokenizer_version, tokenizer_is_exact,
                uncached_input_tokens, cache_read_input_tokens, cache_write_input_tokens,
                output_tokens, provider_reported_total_input_tokens,
                derived_total_input_tokens, provider_reported_total_tokens,
                context_retrieved_tokens, context_excluded_tokens,
                instruction_overhead_tokens, wire_overhead_tokens,
                usage_sha256, measured_at, idempotency_key
            ) VALUES (
                ?1, ?2, ?3, ?4,
                ?5, ?6, ?7, ?8, ?9, ?10,
                ?11, ?12, ?13,
                ?14, ?15,
                ?16, ?17,
                ?18, ?19,
                ?20, ?21,
                ?22, ?23, ?24
            )",
            params![
                measurement_id,
                session_id,
                span_id,
                usage.evidence_level.as_str(),
                provider_str,
                usage.model_id,
                usage.response_id,
                usage.tokenizer_id,
                usage.tokenizer_version,
                usage
                    .tokenizer_is_exact
                    .map(|b| if b { 1i64 } else { 0i64 }),
                uncached_sql,
                read_sql,
                write_sql,
                out_sql,
                rep_in_sql,
                der_in_sql,
                rep_tot_sql,
                ctx_ret_sql,
                ctx_exc_sql,
                ctx_ins_sql,
                ctx_wire_sql,
                usage_sha,
                measured_at.to_rfc3339(),
                idempotency_key,
            ],
        )?;
        tx.commit()?;
        Ok(if changed == 1 {
            PersistOutcome::Inserted
        } else {
            PersistOutcome::DuplicateIgnored
        })
    }

    /// Persist a validated [`CostBreakdown`] bound strictly to `usage`.
    #[allow(clippy::too_many_arguments)]
    pub fn record_cost_breakdown(
        &mut self,
        cost_id: &str,
        session_id: &str,
        measurement_id: Option<&str>,
        usage: &CanonicalTokenUsage,
        breakdown: &CostBreakdown,
        measured_at: DateTime<Utc>,
        idempotency_key: Option<&str>,
    ) -> Result<PersistOutcome, InsightsStoreError> {
        breakdown.validate_against(usage)?;
        if breakdown.provider_reported_cost.value.is_available() {
            return Err(InsightsStoreError::Validation(
                "Persisting available provider_reported_cost requires provenance columns not included in Phase 2 schema v1"
                    .into(),
            ));
        }
        let pricing = breakdown.pricing_snapshot.as_ref().ok_or_else(|| {
            InsightsStoreError::Validation("Missing pricing_snapshot on CostBreakdown".into())
        })?;
        let pricing_json = serde_json::to_string(pricing)
            .map_err(|e| InsightsStoreError::Validation(e.to_string()))?;
        let invoice_json = breakdown
            .invoice_evidence
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| InsightsStoreError::Validation(e.to_string()))?;
        let cost_ev_str = match breakdown.estimated_total_cost.cost_evidence {
            CostEvidenceKind::PricingTableEstimate => "PRICING_TABLE_ESTIMATE",
            CostEvidenceKind::ProviderReportedAmount => "PROVIDER_REPORTED_AMOUNT",
            CostEvidenceKind::InvoiceVerified => "INVOICE_VERIFIED",
        };
        let unavail_reason = breakdown
            .estimated_total_cost
            .value
            .unavailable_reason()
            .map(|r| r.to_string());
        let usage_sha = canonical_usage_sha256(usage);
        let pricing_sha = canonical_pricing_sha256(pricing);
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(mid) = measurement_id {
            let linked: Option<(String, String)> = tx
                .query_row(
                    "SELECT session_id, usage_sha256 FROM insights_token_measurements WHERE measurement_id = ?1",
                    params![mid],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            match linked {
                Some((m_ses, m_sha)) if m_ses == session_id && m_sha == usage_sha => {}
                Some(_) => {
                    return Err(InsightsStoreError::Validation(format!(
                        "Measurement '{mid}' does not match session_id or usage_sha256 for cost record '{cost_id}'"
                    )));
                }
                None => {
                    return Err(InsightsStoreError::NotFound(format!("Measurement '{mid}'")));
                }
            }
        }
        let in_cost_sql = breakdown
            .input_cost_micros
            .as_option()
            .map(|m| to_sql_u64(m.0, "input_cost_micros"))
            .transpose()?;
        let read_cost_sql = breakdown
            .cache_read_cost_micros
            .as_option()
            .map(|m| to_sql_u64(m.0, "cache_read_cost_micros"))
            .transpose()?;
        let write_cost_sql = breakdown
            .cache_write_cost_micros
            .as_option()
            .map(|m| to_sql_u64(m.0, "cache_write_cost_micros"))
            .transpose()?;
        let out_cost_sql = breakdown
            .output_cost_micros
            .as_option()
            .map(|m| to_sql_u64(m.0, "output_cost_micros"))
            .transpose()?;
        let est_cost_sql = breakdown
            .estimated_total_cost
            .value
            .as_option()
            .map(|m| to_sql_u64(m.0, "estimated_total_cost_micros"))
            .transpose()?;
        let rep_cost_sql = breakdown
            .provider_reported_cost
            .value
            .as_option()
            .map(|m| to_sql_u64(m.0, "provider_reported_cost_micros"))
            .transpose()?;
        let bill_cost_sql = breakdown
            .provider_billed_cost
            .value
            .as_option()
            .map(|m| to_sql_u64(m.0, "provider_billed_cost_micros"))
            .transpose()?;
        let changed = tx.execute(
            "INSERT OR IGNORE INTO insights_cost_records (
                cost_id, session_id, measurement_id, currency,
                input_cost_micros, cache_read_cost_micros, cache_write_cost_micros,
                output_cost_micros, estimated_total_cost_micros, estimated_unavailable_reason,
                cost_evidence, is_estimate, invoice_verified, input_usage_evidence_level,
                provider_reported_cost_micros, provider_billed_cost_micros,
                pricing_snapshot_json, usage_sha256, pricing_sha256, invoice_evidence_json,
                measured_at, idempotency_key
            ) VALUES (
                ?1, ?2, ?3, ?4,
                ?5, ?6, ?7,
                ?8, ?9, ?10,
                ?11, ?12, ?13, ?14,
                ?15, ?16,
                ?17, ?18, ?19, ?20,
                ?21, ?22
            )",
            params![
                cost_id,
                session_id,
                measurement_id,
                breakdown.currency,
                in_cost_sql,
                read_cost_sql,
                write_cost_sql,
                out_cost_sql,
                est_cost_sql,
                unavail_reason,
                cost_ev_str,
                if breakdown.estimated_total_cost.is_estimate {
                    1i64
                } else {
                    0i64
                },
                if breakdown.estimated_total_cost.invoice_verified {
                    1i64
                } else {
                    0i64
                },
                breakdown
                    .estimated_total_cost
                    .input_usage_evidence_level
                    .as_str(),
                rep_cost_sql,
                bill_cost_sql,
                pricing_json,
                usage_sha,
                pricing_sha,
                invoice_json,
                measured_at.to_rfc3339(),
                idempotency_key,
            ],
        )?;
        tx.commit()?;
        Ok(if changed == 1 {
            PersistOutcome::Inserted
        } else {
            PersistOutcome::DuplicateIgnored
        })
    }

    /// Persist counterfactual pair metadata and compatibility status (never fabricates parity).
    pub fn record_comparison_pair(
        &mut self,
        pair: &CounterfactualPair,
        created_at: DateTime<Utc>,
    ) -> Result<PersistOutcome, InsightsStoreError> {
        let (compat_status, reasons_json): (&str, Option<String>) = match pair.check_compatibility()
        {
            Ok(()) => ("COMPATIBLE", None),
            Err(reasons) => {
                let codes: Vec<String> = reasons.iter().map(ToString::to_string).collect();
                let _ = &reasons as &Vec<IncompatibilityReason>;
                (
                    "INCOMPATIBLE",
                    Some(
                        serde_json::to_string(&codes)
                            .map_err(|e| InsightsStoreError::Validation(e.to_string()))?,
                    ),
                )
            }
        };
        let parity = pair
            .acceptance_parity()
            .map(|b| if b { 1i64 } else { 0i64 });
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "INSERT OR IGNORE INTO insights_comparison_pairs (
                pair_id, task_id, repo_revision, model_id, config_digest,
                control_session_id, treatment_session_id, compatibility_status,
                incompatibility_reasons_json, acceptance_parity, created_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                pair.pair_id,
                pair.control.descriptor.task_id,
                pair.control.descriptor.repo_revision,
                pair.control.descriptor.model_id,
                pair.control.descriptor.config_digest,
                pair.control.session_id,
                pair.treatment.session_id,
                compat_status,
                reasons_json,
                parity,
                created_at.to_rfc3339(),
            ],
        )?;
        tx.commit()?;
        Ok(if changed == 1 {
            PersistOutcome::Inserted
        } else {
            PersistOutcome::DuplicateIgnored
        })
    }

    /// Record a non-fatal persistence diagnostic into the local ring table (best effort).
    pub fn record_diagnostic(
        &mut self,
        session_id: Option<&str>,
        error_kind: &str,
        detail: &str,
        recorded_at: DateTime<Utc>,
    ) -> Result<(), InsightsStoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO insights_recorder_diagnostics (recorded_at, session_id, error_kind, detail)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                recorded_at.to_rfc3339(),
                session_id,
                error_kind,
                redact_diagnostic(detail),
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Sum Engram overhead duration strictly on top-level `is_engram_overhead = 1` spans
    /// having NO `is_engram_overhead = 1` ancestor at any depth inside the same session.
    pub fn session_effective_overhead_ms(
        &self,
        session_id: &str,
    ) -> Result<f64, InsightsStoreError> {
        Ok(query_session_effective_overhead_ms(&self.conn, session_id)?.unwrap_or(0.0))
    }

    /// Count distinct logical model requests and total network attempts (retries = attempts - logical).
    pub fn session_request_counts(
        &self,
        session_id: &str,
    ) -> Result<(Option<u64>, Option<u64>), InsightsStoreError> {
        let logical: i64 = self.conn.query_row(
            "SELECT COUNT(DISTINCT logical_request_id)
             FROM insights_spans
             WHERE session_id = ?1
               AND span_kind IN ('model_request', 'network_attempt')
               AND logical_request_id IS NOT NULL",
            params![session_id],
            |r| r.get(0),
        )?;
        let attempts: i64 = self.conn.query_row(
            "SELECT COUNT(*)
             FROM insights_spans
             WHERE session_id = ?1 AND span_kind = 'network_attempt'",
            params![session_id],
            |r| r.get(0),
        )?;
        Ok((
            if logical > 0 {
                Some(logical as u64)
            } else {
                None
            },
            if attempts > 0 {
                Some(attempts as u64)
            } else {
                None
            },
        ))
    }

    /// Count observed Engram MCP calls and errors for a session using canonical predicate.
    pub fn session_mcp_call_counts(
        &self,
        session_id: &str,
    ) -> Result<(u64, u64), InsightsStoreError> {
        let sql = format!(
            "SELECT COUNT(*), COALESCE(SUM(CASE WHEN status = 'error' THEN 1 ELSE 0 END), 0)
             FROM insights_spans
             WHERE session_id = ?1 AND {ENGRAM_MCP_CALL_SQL_PREDICATE}"
        );
        let (total, errors): (i64, i64) = self
            .conn
            .query_row(&sql, params![session_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok((total as u64, errors as u64))
    }

    /// Reload a persisted session summary.
    pub fn load_session(
        &self,
        session_id: &str,
    ) -> Result<Option<StoredSessionSummary>, InsightsStoreError> {
        let row = self
            .conn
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
            Some((mut summary, dropped_raw)) => {
                summary.dropped_events_count =
                    from_sql_u64(dropped_raw, "insights_sessions.dropped_events_count")?;
                Ok(Some(summary))
            }
            None => Ok(None),
        }
    }

    /// Reload a persisted [`CanonicalTokenUsage`], preserving `NULL` as `None` and
    /// verifying `usage_sha256` integrity on read.
    pub fn load_token_usage(
        &self,
        measurement_id: &str,
    ) -> Result<CanonicalTokenUsage, InsightsStoreError> {
        load_token_usage_from_conn(&self.conn, measurement_id)
    }

    /// Reload a persisted [`CostBreakdown`] and validate it strictly against `usage`.
    pub fn load_cost_breakdown(
        &self,
        cost_id: &str,
        usage: &CanonicalTokenUsage,
    ) -> Result<CostBreakdown, InsightsStoreError> {
        load_cost_breakdown_from_conn(&self.conn, cost_id, usage)
    }

    /// Delete sessions (and cascading spans/measurements/costs/pairs) older than `retention_days`.
    pub fn purge_expired(
        &mut self,
        retention_days: u32,
        now: DateTime<Utc>,
    ) -> Result<PurgeReport, InsightsStoreError> {
        let cutoff = now - Duration::days(retention_days as i64);
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Compare parsed UTC instants rather than SQL text so mixed pre-existing
        // RFC-3339 representations (`+00:00`, `Micros Z`, `Nanos Z`) never mis-purge.
        let mut expired_sessions: Vec<String> = Vec::new();
        {
            let mut stmt = tx.prepare("SELECT session_id, started_at FROM insights_sessions")?;
            let rows =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for item in rows {
                let (sid, ts_s) = item?;
                let dt = DateTime::parse_from_rfc3339(&ts_s)
                    .map_err(|e| {
                        InsightsStoreError::CorruptedDatabase(format!(
                            "Invalid RFC-3339 started_at on session '{sid}': {e}"
                        ))
                    })?
                    .with_timezone(&Utc);
                if dt < cutoff {
                    expired_sessions.push(sid);
                }
            }
        }
        let deleted = expired_sessions.len();
        for sid in &expired_sessions {
            tx.execute(
                "DELETE FROM insights_sessions WHERE session_id = ?1",
                params![sid],
            )?;
        }
        let mut expired_diags: Vec<i64> = Vec::new();
        {
            let mut stmt =
                tx.prepare("SELECT id, recorded_at FROM insights_recorder_diagnostics")?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
            for item in rows {
                let (id, ts_s) = item?;
                let dt = DateTime::parse_from_rfc3339(&ts_s)
                    .map_err(|e| {
                        InsightsStoreError::CorruptedDatabase(format!(
                            "Invalid RFC-3339 recorded_at on diagnostic id={id}: {e}"
                        ))
                    })?
                    .with_timezone(&Utc);
                if dt < cutoff {
                    expired_diags.push(id);
                }
            }
        }
        for id in expired_diags {
            tx.execute(
                "DELETE FROM insights_recorder_diagnostics WHERE id = ?1",
                params![id],
            )?;
        }
        tx.commit()?;
        Ok(PurgeReport {
            deleted_sessions: deleted,
            cutoff_utc: cutoff,
        })
    }

    /// Count rows in core Insights tables (used by retention/isolation/concurrency tests).
    pub fn table_counts(&self) -> Result<(u64, u64, u64, u64), InsightsStoreError> {
        let sessions: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM insights_sessions", [], |r| r.get(0))?;
        let spans: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM insights_spans", [], |r| r.get(0))?;
        let tokens: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM insights_token_measurements",
            [],
            |r| r.get(0),
        )?;
        let costs: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM insights_cost_records", [], |r| {
                    r.get(0)
                })?;
        Ok((sessions as u64, spans as u64, tokens as u64, costs as u64))
    }

    /// Persist one validated canonical agent telemetry event idempotently.
    /// Ensures the owning session row exists first without mutating unrelated sessions.
    pub fn record_agent_event(
        &mut self,
        repo_root: &Path,
        event: &crate::insights::agent::AgentTelemetryEvent,
    ) -> Result<PersistOutcome, InsightsStoreError> {
        event.validate().map_err(InsightsStoreError::Validation)?;
        let revision = crate::storage::revision(repo_root);
        let clean_root = repo_root
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_lowercase()
            .replace('\\', "/");
        let repo_id = hash_identifier(&clean_root);
        let idem_key = event.effective_idempotency_key();
        let in_t = event
            .input_tokens
            .map(|v| to_sql_u64(v, "input_tokens"))
            .transpose()?;
        let out_t = event
            .output_tokens
            .map(|v| to_sql_u64(v, "output_tokens"))
            .transpose()?;
        let cr_t = event
            .cached_input_tokens
            .map(|v| to_sql_u64(v, "cached_input_tokens"))
            .transpose()?;
        let cw_t = event
            .cache_write_input_tokens
            .map(|v| to_sql_u64(v, "cache_write_input_tokens"))
            .transpose()?;
        let co_t = event
            .cached_output_tokens
            .map(|v| to_sql_u64(v, "cached_output_tokens"))
            .transpose()?;
        let cost_m = event
            .cost_micros
            .map(|v| to_sql_u64(v, "cost_micros"))
            .transpose()?;
        let ses_status_str = event.session_status.map(|s| match s {
            crate::insights::schema::SessionStatus::Active => "active",
            crate::insights::schema::SessionStatus::Completed => "completed",
            crate::insights::schema::SessionStatus::Partial => "partial",
            crate::insights::schema::SessionStatus::Incomplete => "incomplete",
            crate::insights::schema::SessionStatus::InfrastructureFailure => {
                "infrastructure_failure"
            }
            crate::insights::schema::SessionStatus::Cancelled => "cancelled",
        });

        let norm_ts = event
            .timestamp
            .to_rfc3339_opts(chrono::SecondsFormat::Micros, true);
        let session_ts = canonical_session_timestamp(event.timestamp);
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT OR IGNORE INTO insights_sessions (
                session_id, repo_id, revision, runtime_id, arm, pair_id,
                status, incomplete_reason, started_at, ended_at, e2e_duration_ms, dropped_events_count
            ) VALUES (?1, ?2, ?3, ?4, 'standalone', NULL, 'active', NULL, ?5, NULL, NULL, 0)",
            params![
                event.session_id,
                repo_id,
                revision,
                event.source_adapter,
                session_ts,
            ],
        )?;
        let changed = tx.execute(
            "INSERT OR IGNORE INTO insights_agent_events (
                event_id, session_id, parent_event_id, request_id, provider, model,
                event_type, timestamp, input_tokens, output_tokens, cached_input_tokens,
                cache_write_input_tokens, cached_output_tokens, tool_name, tool_origin,
                tool_success, retry_number, duration_ms, currency, cost_micros,
                cost_is_estimate, cost_trust_boundary, error_code, evidence_level,
                source_adapter, schema_version, idempotency_key, session_status
            ) VALUES (
                ?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28
            )",
            params![
                event.event_id,
                event.session_id,
                event.parent_event_id,
                event.request_id,
                event.provider.as_ref().map(|p| p.as_str()),
                event.model,
                event.event_type.as_str(),
                norm_ts,
                in_t,
                out_t,
                cr_t,
                cw_t,
                co_t,
                event.tool_name,
                event.tool_origin,
                event.tool_success.map(i64::from),
                event.retry_number.map(i64::from),
                event.duration_ms,
                event.currency,
                cost_m,
                event.cost_is_estimate.map(i64::from),
                event.cost_trust_boundary,
                event.error_code.as_deref().map(redact_diagnostic),
                event.evidence_level.as_str(),
                event.source_adapter,
                event.schema_version,
                idem_key,
                ses_status_str,
            ],
        )?;
        // Update session lifecycle only on newly inserted events while still 'active'
        // (never clobber finalized sessions, and never stamp 'completed' when events were dropped).
        if changed == 0 {
            let redacted_err = event.error_code.as_deref().map(redact_diagnostic);
            let mut stmt = tx.prepare(
                "SELECT event_id, session_id, parent_event_id, request_id, provider, model,
                        event_type, timestamp, input_tokens, output_tokens, cached_input_tokens,
                        cache_write_input_tokens, cached_output_tokens, tool_name, tool_origin,
                        tool_success, retry_number, duration_ms, currency, cost_micros,
                        cost_is_estimate, cost_trust_boundary, error_code, evidence_level,
                        source_adapter, schema_version, idempotency_key, session_status
                 FROM insights_agent_events
                 WHERE idempotency_key = ?1
                    OR (source_adapter = ?2 AND session_id = ?3 AND event_id = ?4)",
            )?;
            let matches: Vec<bool> = stmt
                .query_map(
                    params![
                        idem_key,
                        event.source_adapter,
                        event.session_id,
                        event.event_id
                    ],
                    |r| {
                        let norm_bits = |v: Option<f64>| {
                            v.map(|d| {
                                if d == 0.0 {
                                    0.0f64.to_bits()
                                } else {
                                    d.to_bits()
                                }
                            })
                        };
                        let same = r.get::<_, String>(0)? == event.event_id
                            && r.get::<_, String>(1)? == event.session_id
                            && r.get::<_, Option<String>>(2)? == event.parent_event_id
                            && r.get::<_, Option<String>>(3)? == event.request_id
                            && r.get::<_, Option<String>>(4)?
                                == event.provider.as_ref().map(|p| p.as_str().to_string())
                            && r.get::<_, Option<String>>(5)? == event.model
                            && r.get::<_, String>(6)? == event.event_type.as_str()
                            && r.get::<_, String>(7)? == norm_ts
                            && r.get::<_, Option<i64>>(8)? == in_t
                            && r.get::<_, Option<i64>>(9)? == out_t
                            && r.get::<_, Option<i64>>(10)? == cr_t
                            && r.get::<_, Option<i64>>(11)? == cw_t
                            && r.get::<_, Option<i64>>(12)? == co_t
                            && r.get::<_, Option<String>>(13)? == event.tool_name
                            && r.get::<_, Option<String>>(14)? == event.tool_origin
                            && r.get::<_, Option<i64>>(15)? == event.tool_success.map(i64::from)
                            && r.get::<_, Option<i64>>(16)? == event.retry_number.map(i64::from)
                            && norm_bits(r.get::<_, Option<f64>>(17)?)
                                == norm_bits(event.duration_ms)
                            && r.get::<_, Option<String>>(18)? == event.currency
                            && r.get::<_, Option<i64>>(19)? == cost_m
                            && r.get::<_, Option<i64>>(20)?
                                == event.cost_is_estimate.map(i64::from)
                            && r.get::<_, Option<String>>(21)? == event.cost_trust_boundary
                            && r.get::<_, Option<String>>(22)? == redacted_err
                            && r.get::<_, String>(23)? == event.evidence_level.as_str()
                            && r.get::<_, String>(24)? == event.source_adapter
                            && r.get::<_, String>(25)? == event.schema_version
                            && r.get::<_, String>(26)? == idem_key
                            && r.get::<_, Option<String>>(27)? == ses_status_str.map(String::from);
                        Ok(same)
                    },
                )?
                .collect::<Result<Vec<_>, _>>()?;
            drop(stmt);
            if matches.len() != 1 || !matches[0] {
                return Err(InsightsStoreError::Validation(format!(
                    "Conflicting duplicate agent event for session '{}' event '{}' (original event preserved)",
                    event.session_id, event.event_id
                )));
            }
        } else if event.event_type == crate::insights::agent::AgentEventType::SessionStart {
            let cur_started: Option<String> = tx
                .query_row(
                    "SELECT started_at FROM insights_sessions
                     WHERE session_id = ?1 AND status = 'active'",
                    params![event.session_id],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(existing_s) = cur_started {
                let existing_dt = DateTime::parse_from_rfc3339(&existing_s)
                    .map_err(|e| {
                        InsightsStoreError::CorruptedDatabase(format!(
                            "Invalid RFC-3339 started_at on session '{}': {e}",
                            event.session_id
                        ))
                    })?
                    .with_timezone(&Utc);
                if event.timestamp < existing_dt {
                    tx.execute(
                        "UPDATE insights_sessions SET started_at = ?2
                         WHERE session_id = ?1 AND status = 'active'",
                        params![event.session_id, session_ts],
                    )?;
                }
            }
        } else if event.event_type == crate::insights::agent::AgentEventType::SessionEnd {
            let final_status = match ses_status_str {
                Some("active") | None => "completed",
                Some(s) => s,
            };
            let updated = tx.execute(
                "UPDATE insights_sessions
                 SET status = CASE WHEN ?2 = 'completed' AND dropped_events_count > 0 THEN 'partial' ELSE ?2 END,
                     ended_at = ?3,
                     e2e_duration_ms = COALESCE(?4, e2e_duration_ms)
                 WHERE session_id = ?1 AND status = 'active'",
                params![event.session_id, final_status, norm_ts, event.duration_ms,],
            )?;
            if updated == 0 {
                // Check whether the newly inserted SESSION_END conflicts with any prior
                // SESSION_END in the same session; if so, downgrade a 'completed' session
                // to 'partial' without overwriting ended_at/e2e_duration_ms or deleting rows.
                let norm_bits = |v: Option<f64>| {
                    v.map(|d| {
                        if d == 0.0 {
                            0.0f64.to_bits()
                        } else {
                            d.to_bits()
                        }
                    })
                };
                let redacted_err = event.error_code.as_deref().map(redact_diagnostic);
                let mut stmt = tx.prepare(
                    "SELECT provider, model, timestamp, input_tokens, output_tokens,
                            cached_input_tokens, cache_write_input_tokens, cached_output_tokens,
                            duration_ms, currency, cost_micros, cost_is_estimate,
                            cost_trust_boundary, error_code, evidence_level, session_status
                     FROM insights_agent_events
                     WHERE session_id = ?1 AND event_type = 'SESSION_END'
                       AND NOT (source_adapter = ?2 AND event_id = ?3)",
                )?;
                let has_conflict = stmt
                    .query_map(
                        params![event.session_id, event.source_adapter, event.event_id],
                        |r| {
                            let existing_status = r.get::<_, Option<String>>(15)?;
                            let norm_existing_status =
                                existing_status.as_deref().unwrap_or("completed");
                            let same = r.get::<_, Option<String>>(0)?
                                == event.provider.as_ref().map(|p| p.as_str().to_string())
                                && r.get::<_, Option<String>>(1)? == event.model
                                && r.get::<_, String>(2)? == norm_ts
                                && r.get::<_, Option<i64>>(3)? == in_t
                                && r.get::<_, Option<i64>>(4)? == out_t
                                && r.get::<_, Option<i64>>(5)? == cr_t
                                && r.get::<_, Option<i64>>(6)? == cw_t
                                && r.get::<_, Option<i64>>(7)? == co_t
                                && norm_bits(r.get::<_, Option<f64>>(8)?)
                                    == norm_bits(event.duration_ms)
                                && r.get::<_, Option<String>>(9)? == event.currency
                                && r.get::<_, Option<i64>>(10)? == cost_m
                                && r.get::<_, Option<i64>>(11)?
                                    == event.cost_is_estimate.map(i64::from)
                                && r.get::<_, Option<String>>(12)? == event.cost_trust_boundary
                                && r.get::<_, Option<String>>(13)? == redacted_err
                                && r.get::<_, String>(14)? == event.evidence_level.as_str()
                                && norm_existing_status == final_status;
                            Ok(!same)
                        },
                    )?
                    .collect::<Result<Vec<_>, _>>()?
                    .into_iter()
                    .any(|c| c);
                drop(stmt);
                if has_conflict || final_status != "completed" {
                    tx.execute(
                        "UPDATE insights_sessions SET status = 'partial'
                         WHERE session_id = ?1 AND status = 'completed'",
                        params![event.session_id],
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(if changed == 0 {
            PersistOutcome::DuplicateIgnored
        } else {
            PersistOutcome::Inserted
        })
    }

    /// Record summary counts for an agent ingestion run (zero raw payloads or paths).
    pub fn record_agent_ingest_run(
        &mut self,
        report: &crate::insights::agent::AgentIngestReport,
        recorded_at: DateTime<Utc>,
    ) -> Result<(), InsightsStoreError> {
        let last_err = report.errors.first().map(|e| redact_diagnostic(e));
        self.conn.execute(
            "INSERT INTO insights_agent_ingest_runs (
                adapter_id, recorded_at, accepted_count, duplicate_count,
                ignored_count, rejected_count, last_error_code
            ) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                report.adapter_id,
                recorded_at.to_rfc3339_opts(chrono::SecondsFormat::Micros, true),
                to_sql_u64(report.accepted_events, "accepted_events")?,
                to_sql_u64(report.duplicate_events, "duplicate_events")?,
                to_sql_u64(report.ignored_lines, "ignored_lines")?,
                to_sql_u64(report.rejected_lines, "rejected_lines")?,
                last_err,
            ],
        )?;
        Ok(())
    }

    /// Delete only agent telemetry events and ingest run audit logs, preserving core tables.
    pub fn purge_agent_telemetry(
        &mut self,
    ) -> Result<crate::insights::agent::AgentPurgeReport, InsightsStoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let deleted_events = tx.execute("DELETE FROM insights_agent_events", [])?;
        let deleted_ingest_runs = tx.execute("DELETE FROM insights_agent_ingest_runs", [])?;
        tx.commit()?;
        Ok(crate::insights::agent::AgentPurgeReport {
            deleted_events,
            deleted_ingest_runs,
        })
    }

    /// Access raw SQLite connection only for crate-internal/unit inspection (never mutates core DBs).
    #[doc(hidden)]
    pub fn execute_raw_for_test(&self, sql: &str) -> Result<(), InsightsStoreError> {
        self.conn.execute_batch(sql)?;
        Ok(())
    }

    pub(crate) fn open_readonly_load_usage_for_compare(
        conn: &Connection,
        measurement_id: &str,
    ) -> Result<CanonicalTokenUsage, InsightsStoreError> {
        load_token_usage_from_conn(conn, measurement_id)
    }

    pub(crate) fn open_readonly_load_cost_for_compare(
        conn: &Connection,
        cost_id: &str,
        usage: &CanonicalTokenUsage,
    ) -> Result<CostBreakdown, InsightsStoreError> {
        load_cost_breakdown_from_conn(conn, cost_id, usage)
    }
}

pub(crate) struct RawTokenMeasurementRecord {
    pub(crate) evidence_level: String,
    pub(crate) provider: Option<String>,
    pub(crate) model_id: Option<String>,
    pub(crate) response_id: Option<String>,
    pub(crate) tokenizer_id: Option<String>,
    pub(crate) tokenizer_version: Option<String>,
    pub(crate) tokenizer_is_exact: Option<i64>,
    pub(crate) uncached_input_tokens: Option<i64>,
    pub(crate) cache_read_input_tokens: Option<i64>,
    pub(crate) cache_write_input_tokens: Option<i64>,
    pub(crate) output_tokens: Option<i64>,
    pub(crate) provider_reported_total_input_tokens: Option<i64>,
    pub(crate) derived_total_input_tokens: Option<i64>,
    pub(crate) provider_reported_total_tokens: Option<i64>,
    pub(crate) measured_at: String,
    pub(crate) usage_sha256: String,
}

pub(crate) struct RawCostBreakdownRecordRef<'a> {
    pub(crate) currency: &'a str,
    pub(crate) usage_sha256: &'a str,
    pub(crate) pricing_sha256: &'a str,
    pub(crate) invoice_evidence_json: Option<&'a str>,
    pub(crate) provider_reported_cost_micros: Option<i64>,
    pub(crate) provider_billed_cost_micros: Option<i64>,
    pub(crate) input_cost_micros: Option<i64>,
    pub(crate) cache_read_cost_micros: Option<i64>,
    pub(crate) cache_write_cost_micros: Option<i64>,
    pub(crate) output_cost_micros: Option<i64>,
    pub(crate) estimated_total_cost_micros: Option<i64>,
    pub(crate) estimated_unavailable_reason: Option<&'a str>,
    pub(crate) cost_evidence: &'a str,
    pub(crate) is_estimate: i64,
    pub(crate) invoice_verified: i64,
    pub(crate) input_usage_evidence_level: &'a str,
    pub(crate) measured_at: &'a str,
}

pub(crate) struct RawCostBreakdownRecord {
    pub(crate) currency: String,
    pub(crate) pricing_snapshot_json: String,
    pub(crate) usage_sha256: String,
    pub(crate) pricing_sha256: String,
    pub(crate) invoice_evidence_json: Option<String>,
    pub(crate) provider_reported_cost_micros: Option<i64>,
    pub(crate) provider_billed_cost_micros: Option<i64>,
    pub(crate) input_cost_micros: Option<i64>,
    pub(crate) cache_read_cost_micros: Option<i64>,
    pub(crate) cache_write_cost_micros: Option<i64>,
    pub(crate) output_cost_micros: Option<i64>,
    pub(crate) estimated_total_cost_micros: Option<i64>,
    pub(crate) estimated_unavailable_reason: Option<String>,
    pub(crate) cost_evidence: String,
    pub(crate) is_estimate: i64,
    pub(crate) invoice_verified: i64,
    pub(crate) input_usage_evidence_level: String,
    pub(crate) measured_at: String,
}

pub(crate) fn validate_token_usage_row_parts(
    measurement_id: &str,
    raw: RawTokenMeasurementRecord,
) -> Result<CanonicalTokenUsage, InsightsStoreError> {
    let provider = raw.provider.map(|p| match p.as_str() {
        "anthropic" => ProviderKind::Anthropic,
        "openai" => ProviderKind::OpenAi,
        other => ProviderKind::Other(other.to_string()),
    });
    let evidence_level = parse_evidence_level(&raw.evidence_level)
        .map_err(|e| InsightsStoreError::CorruptedDatabase(e.to_string()))?;
    let tokenizer_is_exact = match raw.tokenizer_is_exact {
        None => None,
        Some(0) => Some(false),
        Some(1) => Some(true),
        Some(other) => {
            return Err(InsightsStoreError::CorruptedDatabase(format!(
                "Invalid boolean ({other}) in tokenizer_is_exact"
            )));
        }
    };
    let usage = CanonicalTokenUsage {
        provider,
        model_id: raw.model_id,
        response_id: raw.response_id,
        evidence_level,
        tokenizer_id: raw.tokenizer_id,
        tokenizer_version: raw.tokenizer_version,
        tokenizer_is_exact,
        uncached_input_tokens: raw
            .uncached_input_tokens
            .map(|n| from_sql_u64(n, "uncached_input_tokens"))
            .transpose()?,
        cache_read_input_tokens: raw
            .cache_read_input_tokens
            .map(|n| from_sql_u64(n, "cache_read_input_tokens"))
            .transpose()?,
        cache_write_input_tokens: raw
            .cache_write_input_tokens
            .map(|n| from_sql_u64(n, "cache_write_input_tokens"))
            .transpose()?,
        output_tokens: raw
            .output_tokens
            .map(|n| from_sql_u64(n, "output_tokens"))
            .transpose()?,
        provider_reported_total_input_tokens: raw
            .provider_reported_total_input_tokens
            .map(|n| from_sql_u64(n, "provider_reported_total_input_tokens"))
            .transpose()?,
        derived_total_input_tokens: raw
            .derived_total_input_tokens
            .map(|n| from_sql_u64(n, "derived_total_input_tokens"))
            .transpose()?,
        provider_reported_total_tokens: raw
            .provider_reported_total_tokens
            .map(|n| from_sql_u64(n, "provider_reported_total_tokens"))
            .transpose()?,
        raw_usage_metadata: None,
        measured_at: Some(parse_rfc3339_strict(
            &raw.measured_at,
            "insights_token_measurements.measured_at",
        )?),
    };
    usage.validate()?;
    if canonical_usage_sha256(&usage) != raw.usage_sha256 {
        return Err(InsightsStoreError::CorruptedDatabase(format!(
            "usage_sha256 mismatch reloading measurement '{measurement_id}'"
        )));
    }
    Ok(usage)
}

pub(crate) fn validate_cost_breakdown_row_parts_with_pricing(
    cost_id: &str,
    raw: &RawCostBreakdownRecordRef<'_>,
    usage: &CanonicalTokenUsage,
    pricing: &PricingSnapshot,
) -> Result<CostBreakdown, InsightsStoreError> {
    if raw.provider_reported_cost_micros.is_some() {
        return Err(InsightsStoreError::CorruptedDatabase(format!(
            "Stored cost record '{cost_id}' contains provider_reported_cost_micros without provenance columns"
        )));
    }
    let measured_at = Some(parse_rfc3339_strict(
        raw.measured_at,
        "insights_cost_records.measured_at",
    )?);
    let mut rebuilt =
        crate::insights::accounting::calculate_cost_breakdown(usage, pricing, measured_at);
    let expected_unavail = rebuilt
        .estimated_total_cost
        .value
        .unavailable_reason()
        .map(|r| r.to_string());
    if rebuilt.currency != raw.currency
        || rebuilt.usage_sha256.as_deref() != Some(raw.usage_sha256)
        || rebuilt.pricing_sha256.as_deref() != Some(raw.pricing_sha256)
        || rebuilt
            .input_cost_micros
            .as_option()
            .map(|m| to_sql_u64(m.0, "input_cost_micros"))
            .transpose()?
            != raw.input_cost_micros
        || rebuilt
            .cache_read_cost_micros
            .as_option()
            .map(|m| to_sql_u64(m.0, "cache_read_cost_micros"))
            .transpose()?
            != raw.cache_read_cost_micros
        || rebuilt
            .cache_write_cost_micros
            .as_option()
            .map(|m| to_sql_u64(m.0, "cache_write_cost_micros"))
            .transpose()?
            != raw.cache_write_cost_micros
        || rebuilt
            .output_cost_micros
            .as_option()
            .map(|m| to_sql_u64(m.0, "output_cost_micros"))
            .transpose()?
            != raw.output_cost_micros
        || rebuilt
            .estimated_total_cost
            .value
            .as_option()
            .map(|m| to_sql_u64(m.0, "estimated_total_cost_micros"))
            .transpose()?
            != raw.estimated_total_cost_micros
        || expected_unavail.as_deref() != raw.estimated_unavailable_reason
        || raw.cost_evidence != "PRICING_TABLE_ESTIMATE"
        || raw.is_estimate != 1
        || raw.invoice_verified != 0
        || raw.input_usage_evidence_level != usage.evidence_level.as_str()
    {
        return Err(InsightsStoreError::CorruptedDatabase(format!(
            "Stored cost record '{cost_id}' does not match deterministic recalculation/provenance"
        )));
    }
    match (raw.invoice_evidence_json, raw.provider_billed_cost_micros) {
        (Some(inv_j), Some(b_m)) => {
            let billed_u64 = from_sql_u64(b_m, "provider_billed_cost_micros")?;
            let evidence: InvoiceVerificationEvidence = serde_json::from_str(inv_j)
                .map_err(|e| InsightsStoreError::CorruptedDatabase(e.to_string()))?;
            let src = MeasurementSource::invoice_verified_billing(
                evidence.provider.as_str(),
                Some(pricing.model_id.clone()),
                &evidence.invoice_id,
            )?;
            rebuilt.provider_billed_cost = crate::insights::evidence::MetricRecord::available(
                MicroDollars::from_micros(billed_u64),
                EvidenceLevel::ProviderVerified,
                src,
                Some(evidence.verified_at),
            )?;
            rebuilt.invoice_evidence = Some(evidence);
        }
        (None, None) => {}
        _ => {
            return Err(InsightsStoreError::CorruptedDatabase(format!(
                "Stored cost record '{cost_id}' has mismatched invoice_evidence_json / provider_billed_cost_micros"
            )));
        }
    }
    rebuilt.validate_against(usage)?;
    Ok(rebuilt)
}

pub(crate) fn validate_cost_breakdown_row_parts(
    cost_id: &str,
    raw: RawCostBreakdownRecord,
    usage: &CanonicalTokenUsage,
) -> Result<CostBreakdown, InsightsStoreError> {
    if raw.provider_reported_cost_micros.is_some() {
        return Err(InsightsStoreError::CorruptedDatabase(format!(
            "Stored cost record '{cost_id}' contains provider_reported_cost_micros without provenance columns"
        )));
    }
    let pricing: PricingSnapshot = serde_json::from_str(&raw.pricing_snapshot_json)
        .map_err(|e| InsightsStoreError::CorruptedDatabase(e.to_string()))?;
    let raw_ref = RawCostBreakdownRecordRef {
        currency: &raw.currency,
        usage_sha256: &raw.usage_sha256,
        pricing_sha256: &raw.pricing_sha256,
        invoice_evidence_json: raw.invoice_evidence_json.as_deref(),
        provider_reported_cost_micros: raw.provider_reported_cost_micros,
        provider_billed_cost_micros: raw.provider_billed_cost_micros,
        input_cost_micros: raw.input_cost_micros,
        cache_read_cost_micros: raw.cache_read_cost_micros,
        cache_write_cost_micros: raw.cache_write_cost_micros,
        output_cost_micros: raw.output_cost_micros,
        estimated_total_cost_micros: raw.estimated_total_cost_micros,
        estimated_unavailable_reason: raw.estimated_unavailable_reason.as_deref(),
        cost_evidence: &raw.cost_evidence,
        is_estimate: raw.is_estimate,
        invoice_verified: raw.invoice_verified,
        input_usage_evidence_level: &raw.input_usage_evidence_level,
        measured_at: &raw.measured_at,
    };
    validate_cost_breakdown_row_parts_with_pricing(cost_id, &raw_ref, usage, &pricing)
}

fn load_token_usage_from_conn(
    conn: &Connection,
    measurement_id: &str,
) -> Result<CanonicalTokenUsage, InsightsStoreError> {
    let raw = sql_query_row(
        conn,
        "SELECT evidence_level, provider, model_id, response_id, tokenizer_id, tokenizer_version,
                tokenizer_is_exact, uncached_input_tokens, cache_read_input_tokens,
                cache_write_input_tokens, output_tokens,
                provider_reported_total_input_tokens, derived_total_input_tokens,
                provider_reported_total_tokens, measured_at, usage_sha256
         FROM insights_token_measurements WHERE measurement_id = ?1",
        params![measurement_id],
        |r| {
            Ok(RawTokenMeasurementRecord {
                evidence_level: r.get(0)?,
                provider: r.get(1)?,
                model_id: r.get(2)?,
                response_id: r.get(3)?,
                tokenizer_id: r.get(4)?,
                tokenizer_version: r.get(5)?,
                tokenizer_is_exact: r.get(6)?,
                uncached_input_tokens: r.get(7)?,
                cache_read_input_tokens: r.get(8)?,
                cache_write_input_tokens: r.get(9)?,
                output_tokens: r.get(10)?,
                provider_reported_total_input_tokens: r.get(11)?,
                derived_total_input_tokens: r.get(12)?,
                provider_reported_total_tokens: r.get(13)?,
                measured_at: r.get(14)?,
                usage_sha256: r.get(15)?,
            })
        },
    )
    .optional()?
    .ok_or_else(|| InsightsStoreError::NotFound(format!("Measurement '{measurement_id}'")))?;
    validate_token_usage_row_parts(measurement_id, raw)
}

fn load_cost_breakdown_from_conn(
    conn: &Connection,
    cost_id: &str,
    usage: &CanonicalTokenUsage,
) -> Result<CostBreakdown, InsightsStoreError> {
    let raw = sql_query_row(
        conn,
        "SELECT currency, pricing_snapshot_json, usage_sha256, pricing_sha256,
                invoice_evidence_json, provider_reported_cost_micros,
                provider_billed_cost_micros,
                input_cost_micros, cache_read_cost_micros,
                cache_write_cost_micros, output_cost_micros,
                estimated_total_cost_micros, estimated_unavailable_reason,
                cost_evidence, is_estimate,
                invoice_verified, input_usage_evidence_level, measured_at
         FROM insights_cost_records WHERE cost_id = ?1",
        params![cost_id],
        |r| {
            Ok(RawCostBreakdownRecord {
                currency: r.get(0)?,
                pricing_snapshot_json: r.get(1)?,
                usage_sha256: r.get(2)?,
                pricing_sha256: r.get(3)?,
                invoice_evidence_json: r.get(4)?,
                provider_reported_cost_micros: r.get(5)?,
                provider_billed_cost_micros: r.get(6)?,
                input_cost_micros: r.get(7)?,
                cache_read_cost_micros: r.get(8)?,
                cache_write_cost_micros: r.get(9)?,
                output_cost_micros: r.get(10)?,
                estimated_total_cost_micros: r.get(11)?,
                estimated_unavailable_reason: r.get(12)?,
                cost_evidence: r.get(13)?,
                is_estimate: r.get(14)?,
                invoice_verified: r.get(15)?,
                input_usage_evidence_level: r.get(16)?,
                measured_at: r.get(17)?,
            })
        },
    )
    .optional()?
    .ok_or_else(|| InsightsStoreError::NotFound(format!("Cost record '{cost_id}'")))?;
    validate_cost_breakdown_row_parts(cost_id, raw, usage)
}

fn parse_evidence_level(s: &str) -> Result<EvidenceLevel, InsightsError> {
    match s {
        "PROVIDER_VERIFIED" => Ok(EvidenceLevel::ProviderVerified),
        "RUNTIME_MEASURED" => Ok(EvidenceLevel::RuntimeMeasured),
        "LOCALLY_TOKENIZED" => Ok(EvidenceLevel::LocallyTokenized),
        "COUNTERFACTUAL_BENCHMARK" => Ok(EvidenceLevel::CounterfactualBenchmark),
        other => Err(InsightsError::InvalidTokenTelemetry(format!(
            "Unknown evidence_level '{other}'"
        ))),
    }
}

fn run_migrations(conn: &mut Connection) -> Result<(), InsightsStoreError> {
    // Acquire the SQLite write lock FIRST so concurrent cold-start opens serialize
    // before reading or mutating `insights_schema_migrations`.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS insights_schema_migrations (
            version INTEGER PRIMARY KEY,
            applied_at TEXT NOT NULL,
            description TEXT NOT NULL
        );",
    )?;

    let max_version: u32 = tx.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM insights_schema_migrations",
        [],
        |r| r.get(0),
    )?;
    if max_version > CURRENT_INSIGHTS_SCHEMA_VERSION {
        return Err(InsightsStoreError::IncompatibleSchema {
            found: max_version,
            supported: CURRENT_INSIGHTS_SCHEMA_VERSION,
        });
    }

    if max_version < 1 {
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS insights_metadata (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS insights_sessions (
                session_id TEXT PRIMARY KEY,
                repo_id TEXT NOT NULL,
                revision TEXT,
                runtime_id TEXT NOT NULL,
                arm TEXT NOT NULL,
                pair_id TEXT,
                status TEXT NOT NULL,
                incomplete_reason TEXT,
                started_at TEXT NOT NULL,
                ended_at TEXT,
                e2e_duration_ms REAL,
                dropped_events_count INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS insights_spans (
                span_id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                parent_span_id TEXT,
                span_kind TEXT NOT NULL,
                logical_request_id TEXT,
                attempt_number INTEGER,
                tool_name TEXT,
                origin TEXT NOT NULL,
                status TEXT NOT NULL,
                error_code TEXT,
                started_at TEXT NOT NULL,
                ended_at TEXT,
                duration_ms REAL,
                is_engram_overhead INTEGER NOT NULL DEFAULT 0,
                payload_bytes INTEGER,
                evidence_level TEXT NOT NULL,
                source_kind TEXT NOT NULL,
                idempotency_key TEXT UNIQUE,
                metadata_json TEXT,
                FOREIGN KEY(session_id) REFERENCES insights_sessions(session_id) ON DELETE CASCADE,
                FOREIGN KEY(parent_span_id) REFERENCES insights_spans(span_id) ON DELETE SET NULL
            );
            CREATE TABLE IF NOT EXISTS insights_token_measurements (
                measurement_id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                span_id TEXT,
                evidence_level TEXT NOT NULL,
                provider TEXT,
                model_id TEXT,
                response_id TEXT,
                tokenizer_id TEXT,
                tokenizer_version TEXT,
                tokenizer_is_exact INTEGER,
                uncached_input_tokens INTEGER,
                cache_read_input_tokens INTEGER,
                cache_write_input_tokens INTEGER,
                output_tokens INTEGER,
                provider_reported_total_input_tokens INTEGER,
                derived_total_input_tokens INTEGER,
                provider_reported_total_tokens INTEGER,
                context_retrieved_tokens INTEGER,
                context_excluded_tokens INTEGER,
                instruction_overhead_tokens INTEGER,
                wire_overhead_tokens INTEGER,
                usage_sha256 TEXT NOT NULL,
                measured_at TEXT NOT NULL,
                idempotency_key TEXT UNIQUE,
                FOREIGN KEY(session_id) REFERENCES insights_sessions(session_id) ON DELETE CASCADE,
                FOREIGN KEY(span_id) REFERENCES insights_spans(span_id) ON DELETE SET NULL
            );
            CREATE TABLE IF NOT EXISTS insights_cost_records (
                cost_id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                measurement_id TEXT,
                currency TEXT NOT NULL,
                input_cost_micros INTEGER,
                cache_read_cost_micros INTEGER,
                cache_write_cost_micros INTEGER,
                output_cost_micros INTEGER,
                estimated_total_cost_micros INTEGER,
                estimated_unavailable_reason TEXT,
                cost_evidence TEXT NOT NULL,
                is_estimate INTEGER NOT NULL,
                invoice_verified INTEGER NOT NULL,
                input_usage_evidence_level TEXT NOT NULL,
                provider_reported_cost_micros INTEGER,
                provider_billed_cost_micros INTEGER,
                pricing_snapshot_json TEXT NOT NULL,
                usage_sha256 TEXT NOT NULL,
                pricing_sha256 TEXT NOT NULL,
                invoice_evidence_json TEXT,
                measured_at TEXT NOT NULL,
                idempotency_key TEXT UNIQUE,
                FOREIGN KEY(session_id) REFERENCES insights_sessions(session_id) ON DELETE CASCADE,
                FOREIGN KEY(measurement_id) REFERENCES insights_token_measurements(measurement_id) ON DELETE SET NULL
            );
            CREATE TABLE IF NOT EXISTS insights_comparison_pairs (
                pair_id TEXT PRIMARY KEY,
                task_id TEXT NOT NULL,
                repo_revision TEXT NOT NULL,
                model_id TEXT NOT NULL,
                config_digest TEXT NOT NULL,
                control_session_id TEXT NOT NULL,
                treatment_session_id TEXT NOT NULL,
                compatibility_status TEXT NOT NULL,
                incompatibility_reasons_json TEXT,
                acceptance_parity INTEGER,
                created_at TEXT NOT NULL,
                FOREIGN KEY(control_session_id) REFERENCES insights_sessions(session_id) ON DELETE CASCADE,
                FOREIGN KEY(treatment_session_id) REFERENCES insights_sessions(session_id) ON DELETE CASCADE
            );
            CREATE TABLE IF NOT EXISTS insights_recorder_diagnostics (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                recorded_at TEXT NOT NULL,
                session_id TEXT,
                error_kind TEXT NOT NULL,
                detail TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_insights_spans_session ON insights_spans(session_id);
            CREATE INDEX IF NOT EXISTS idx_insights_spans_parent ON insights_spans(parent_span_id);
            CREATE INDEX IF NOT EXISTS idx_insights_spans_kind ON insights_spans(span_kind);
            CREATE INDEX IF NOT EXISTS idx_insights_tokens_session ON insights_token_measurements(session_id);
            CREATE INDEX IF NOT EXISTS idx_insights_tokens_sha ON insights_token_measurements(usage_sha256);
            CREATE INDEX IF NOT EXISTS idx_insights_costs_session ON insights_cost_records(session_id);
            CREATE INDEX IF NOT EXISTS idx_insights_sessions_started ON insights_sessions(started_at);",
        )?;
        let now = Utc::now().to_rfc3339();
        tx.execute(
            "INSERT INTO insights_metadata (key, value) VALUES ('schema_version', '1')
             ON CONFLICT(key) DO UPDATE SET value = '1'",
            [],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO insights_metadata (key, value) VALUES ('created_at', ?1)",
            params![now],
        )?;
        tx.execute(
            "INSERT INTO insights_schema_migrations (version, applied_at, description)
             VALUES (1, ?1, 'Phase 2 initial isolated Insights schema')",
            params![now],
        )?;
    }

    if max_version < 2 {
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS insights_agent_events (
                event_id TEXT NOT NULL,
                session_id TEXT NOT NULL,
                parent_event_id TEXT,
                request_id TEXT,
                provider TEXT,
                model TEXT,
                event_type TEXT NOT NULL,
                timestamp TEXT NOT NULL,
                input_tokens INTEGER,
                output_tokens INTEGER,
                cached_input_tokens INTEGER,
                cache_write_input_tokens INTEGER,
                cached_output_tokens INTEGER,
                tool_name TEXT,
                tool_origin TEXT,
                tool_success INTEGER,
                retry_number INTEGER,
                duration_ms REAL,
                currency TEXT,
                cost_micros INTEGER,
                cost_is_estimate INTEGER,
                cost_trust_boundary TEXT,
                error_code TEXT,
                evidence_level TEXT NOT NULL,
                source_adapter TEXT NOT NULL,
                schema_version TEXT NOT NULL,
                idempotency_key TEXT NOT NULL UNIQUE,
                session_status TEXT,
                PRIMARY KEY(source_adapter, session_id, event_id),
                FOREIGN KEY(session_id) REFERENCES insights_sessions(session_id) ON DELETE CASCADE
            );
            CREATE TABLE IF NOT EXISTS insights_agent_ingest_runs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                adapter_id TEXT NOT NULL,
                recorded_at TEXT NOT NULL,
                accepted_count INTEGER NOT NULL,
                duplicate_count INTEGER NOT NULL,
                ignored_count INTEGER NOT NULL,
                rejected_count INTEGER NOT NULL,
                last_error_code TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_agent_events_session ON insights_agent_events(session_id);
            CREATE INDEX IF NOT EXISTS idx_agent_events_type ON insights_agent_events(event_type);
            CREATE INDEX IF NOT EXISTS idx_agent_events_request ON insights_agent_events(request_id);
            CREATE INDEX IF NOT EXISTS idx_agent_events_parent ON insights_agent_events(parent_event_id);
            CREATE INDEX IF NOT EXISTS idx_agent_events_ts ON insights_agent_events(timestamp);
            CREATE INDEX IF NOT EXISTS idx_agent_events_adapter ON insights_agent_events(source_adapter);",
        )?;
        let now = Utc::now().to_rfc3339();
        tx.execute(
            "INSERT INTO insights_metadata (key, value) VALUES ('schema_version', '2')
             ON CONFLICT(key) DO UPDATE SET value = '2'",
            [],
        )?;
        tx.execute(
            "INSERT INTO insights_schema_migrations (version, applied_at, description)
             VALUES (2, ?1, 'Phase 4 agent telemetry events and ingest run audit tables')",
            params![now],
        )?;
    }

    tx.commit()?;
    Ok(())
}
