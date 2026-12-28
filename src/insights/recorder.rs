//! Non-fatal, opt-in runtime instrumentation handle for Efficiency Insights (Phase 2).
//!
//! # Guarantees
//! - Tracking is **OFF by default**; when disabled, `open_if_enabled()` returns `None`
//!   without creating `.engram/insights.db`, `-wal`, `-shm`, or any directory.
//! - Storage failures never fail core Engram operations: errors are logged to `stderr`
//!   (never `stdout`, keeping MCP JSON-RPC framing clean) and counted in `dropped_events`.
//! - Uses monotonic `Instant::now()` for durations and UTC timestamps for persistence.
//! - Thread-local active session/span stack links child spans (`context_build`) to
//!   parent spans (`mcp_call`) automatically so overhead is never double-counted.

use crate::insights::config::InsightsConfig;
use crate::insights::evidence::EvidenceLevel;
use crate::insights::privacy::redact_diagnostic;
use crate::insights::schema::CanonicalTokenUsage;
use crate::insights::store::{
    ContextTokenDiagnostics, InsightsStore, PersistOutcome, SpanFinalizeOutcome, SpanRecord,
};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::cell::RefCell;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use uuid::Uuid;

thread_local! {
    static ACTIVE_CONTEXT: RefCell<Option<(InsightsRecorder, Vec<String>)>> = const { RefCell::new(None) };
}

struct ActiveContextGuard {
    prev: Option<(InsightsRecorder, Vec<String>)>,
}

impl Drop for ActiveContextGuard {
    fn drop(&mut self) {
        let prev = self.prev.take();
        let _ = ACTIVE_CONTEXT.try_with(|slot| {
            *slot.borrow_mut() = prev;
        });
    }
}

struct ParentSpanGuard {
    pushed: bool,
}

impl Drop for ParentSpanGuard {
    fn drop(&mut self) {
        if self.pushed {
            let _ = ACTIVE_CONTEXT.try_with(|slot| {
                if let Some((_, stack)) = slot.borrow_mut().as_mut() {
                    stack.pop();
                }
            });
        }
    }
}

/// Shared non-fatal recorder bound to one session inside `.engram/insights.db`.
#[derive(Clone)]
pub struct InsightsRecorder {
    store: Arc<Mutex<InsightsStore>>,
    session_id: String,
    started_mono: Instant,
    dropped_events: Arc<AtomicU64>,
    diagnostics: Arc<Mutex<Vec<String>>>,
}

impl InsightsRecorder {
    /// Open a recorder session ONLY if insights are explicitly opted-in via config.
    /// Returns `None` with zero filesystem side effects when disabled, or logs a
    /// non-fatal `stderr` diagnostic if the DB cannot be opened or is corrupted.
    pub fn open_if_enabled(root: &Path, runtime_id: &str) -> Option<Self> {
        let resolution = InsightsConfig::load(root);
        if let Some(diag) = resolution.diagnostic {
            eprintln!("[engram insights] {diag}");
        }
        if !resolution.config.enabled {
            return None;
        }
        let rev = crate::storage::revision(root);
        match Self::open_explicit(root, runtime_id, Some(&rev), "standalone", None) {
            Ok(rec) => Some(rec),
            Err(e) => {
                eprintln!("[engram insights] disabled for this session (non-fatal): {e}");
                None
            }
        }
    }

    /// Explicitly open a recorder against `root/.engram/insights.db` (used by opt-in
    /// runtime path and deterministic tests).
    pub fn open_explicit(
        root: &Path,
        runtime_id: &str,
        revision: Option<&str>,
        arm: &str,
        pair_id: Option<&str>,
    ) -> Result<Self, String> {
        let store = InsightsStore::open(root).map_err(|e| e.to_string())?;
        let mut store = store;
        let session_id = format!("ses_{}", Uuid::new_v4().simple());
        // Do NOT sweep other `active` sessions here because concurrent MCP/CLI processes
        // may legitimately be in flight. Call `InsightsStore::mark_interrupted_sessions`
        // only from an explicit quiescent recovery path.
        store
            .start_session(
                &session_id,
                root,
                revision,
                runtime_id,
                arm,
                pair_id,
                Utc::now(),
            )
            .map_err(|e| e.to_string())?;
        Ok(Self {
            store: Arc::new(Mutex::new(store)),
            session_id,
            started_mono: Instant::now(),
            dropped_events: Arc::new(AtomicU64::new(0)),
            diagnostics: Arc::new(Mutex::new(Vec::new())),
        })
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn dropped_events(&self) -> u64 {
        self.dropped_events.load(Ordering::Relaxed)
    }

    pub fn diagnostics(&self) -> Vec<String> {
        self.diagnostics
            .lock()
            .map(|d| d.clone())
            .unwrap_or_default()
    }

    fn record_failure(&self, error_kind: &str, detail: &str) {
        self.dropped_events.fetch_add(1, Ordering::Relaxed);
        let msg = redact_diagnostic(detail);
        if let Ok(mut d) = self.diagnostics.lock()
            && d.len() < 64
        {
            d.push(format!("{error_kind}: {msg}"));
        }
        eprintln!("[engram insights] {error_kind}: {msg}");
    }

    /// Begin an active span immediately so child spans satisfy SQLite FK constraints
    /// and interrupted processes leave explicitly `active` spans for recovery.
    pub fn begin_span(
        &self,
        parent_span_id: Option<String>,
        span_kind: &str,
        origin: &str,
        tool_name: Option<&str>,
        is_engram_overhead: bool,
    ) -> Option<String> {
        let span_id = format!("spn_{}", Uuid::new_v4().simple());
        let outcome = self.record_span(&SpanRecord {
            span_id: span_id.clone(),
            session_id: self.session_id.clone(),
            parent_span_id,
            span_kind: span_kind.to_string(),
            logical_request_id: None,
            attempt_number: None,
            tool_name: tool_name.map(String::from),
            origin: origin.to_string(),
            status: "active".to_string(),
            error_code: None,
            started_at: Utc::now(),
            ended_at: None,
            duration_ms: None,
            is_engram_overhead,
            payload_bytes: None,
            evidence_level: EvidenceLevel::RuntimeMeasured,
            source_kind: "engram_runtime".to_string(),
            idempotency_key: None,
            metadata: None,
        });
        outcome.map(|_| span_id)
    }

    /// Finalize a previously begun active span non-fatally.
    pub fn finish_span(
        &self,
        span_id: &str,
        status: &str,
        error_code: Option<&str>,
        duration_ms: f64,
        payload_bytes: Option<u64>,
        metadata: Option<&Value>,
    ) -> Option<SpanFinalizeOutcome> {
        let mut guard = match self.store.lock() {
            Ok(g) => g,
            Err(_) => {
                self.record_failure("LOCK_POISONED", "Insights store mutex poisoned");
                return None;
            }
        };
        match guard.finish_span(
            span_id,
            status,
            error_code,
            Utc::now(),
            duration_ms,
            payload_bytes,
            metadata,
        ) {
            Ok(outcome) => Some(outcome),
            Err(e) => {
                self.record_failure("SPAN_FINISH_FAILED", &e.to_string());
                None
            }
        }
    }

    /// Persist a span non-fatally; increments `dropped_events` on any storage error.
    pub fn record_span(&self, span: &SpanRecord) -> Option<PersistOutcome> {
        let mut guard = match self.store.lock() {
            Ok(g) => g,
            Err(_) => {
                self.record_failure("LOCK_POISONED", "Insights store mutex poisoned");
                return None;
            }
        };
        match guard.record_span(span) {
            Ok(outcome) => Some(outcome),
            Err(e) => {
                self.record_failure("SPAN_WRITE_FAILED", &e.to_string());
                None
            }
        }
    }

    /// Persist a token measurement non-fatally; never fabricates missing values.
    pub fn record_token_measurement(
        &self,
        span_id: Option<&str>,
        usage: &CanonicalTokenUsage,
        context_diag: &ContextTokenDiagnostics,
        idempotency_key: Option<&str>,
    ) -> Option<PersistOutcome> {
        let measurement_id = format!("tok_{}", Uuid::new_v4().simple());
        let mut guard = match self.store.lock() {
            Ok(g) => g,
            Err(_) => {
                self.record_failure("LOCK_POISONED", "Insights store mutex poisoned");
                return None;
            }
        };
        match guard.record_token_measurement(
            &measurement_id,
            &self.session_id,
            span_id,
            usage,
            context_diag,
            Utc::now(),
            idempotency_key,
        ) {
            Ok(outcome) => Some(outcome),
            Err(e) => {
                self.record_failure("TOKEN_WRITE_FAILED", &e.to_string());
                None
            }
        }
    }

    /// Finalize this session cleanly on normal exit (or mark `partial`/`incomplete` when
    /// events were dropped or callers pass an explicit failure reason).
    pub fn finalize(&self, status: &str, incomplete_reason: Option<&str>) {
        let duration_ms = self.started_mono.elapsed().as_secs_f64() * 1000.0;
        if let Ok(mut guard) = self.store.lock() {
            // Read dropped count AFTER acquiring the store lock so concurrent write failures
            // on cloned recorders cannot race past finalization as `completed`.
            let dropped = self.dropped_events();
            let (effective_status, effective_reason) = if status == "completed" && dropped > 0 {
                ("partial", incomplete_reason.or(Some("DROPPED_EVENTS")))
            } else {
                (status, incomplete_reason)
            };
            if let Err(e) = guard.finalize_session(
                &self.session_id,
                effective_status,
                effective_reason,
                Utc::now(),
                Some(duration_ms),
                dropped,
            ) {
                self.record_failure("SESSION_FINALIZE_FAILED", &e.to_string());
            }
        } else {
            self.record_failure("LOCK_POISONED", "Insights store mutex poisoned on finalize");
        }
    }

    /// Execute `f` with this recorder installed as the active thread-local session.
    /// Restores the prior context even if `f` panics/unwinds.
    pub fn with_active<R>(&self, f: impl FnOnce() -> R) -> R {
        let prev =
            ACTIVE_CONTEXT.with(|slot| slot.borrow_mut().replace((self.clone(), Vec::new())));
        let _guard = ActiveContextGuard { prev };
        f()
    }

    /// Push a parent span ID while executing `f`, restoring the stack even on unwind.
    pub fn with_parent_span<R>(&self, span_id: &str, f: impl FnOnce() -> R) -> R {
        let pushed = ACTIVE_CONTEXT.with(|slot| {
            if let Some((_, stack)) = slot.borrow_mut().as_mut() {
                stack.push(span_id.to_string());
                true
            } else {
                false
            }
        });
        let _guard = ParentSpanGuard { pushed };
        f()
    }
}

/// Return the currently active thread-local recorder and parent span ID, if any.
pub fn current_active_context() -> Option<(InsightsRecorder, Option<String>)> {
    ACTIVE_CONTEXT.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|(rec, stack)| (rec.clone(), stack.last().cloned()))
    })
}

/// Record a runtime span either into the active thread-local session (preserving parent
/// linkage with zero extra DB open) or into an ephemeral session when standalone CLI
/// execution has opted in. Returns `(span_id, recorder)` when recorded.
#[allow(clippy::too_many_arguments)]
pub fn record_observable_span(
    root: &Path,
    runtime_id: &str,
    span_kind: &str,
    origin: &str,
    tool_name: Option<&str>,
    status: &str,
    error_code: Option<&str>,
    started_at: DateTime<Utc>,
    duration_ms: f64,
    is_engram_overhead: bool,
    payload_bytes: Option<u64>,
    metadata: Option<Value>,
) -> Option<(InsightsRecorder, String, bool)> {
    let (rec, parent_span_id, is_ephemeral) = match current_active_context() {
        Some((r, parent)) => (r, parent, false),
        None => {
            let r = InsightsRecorder::open_if_enabled(root, runtime_id)?;
            (r, None, true)
        }
    };
    let span_id = format!("spn_{}", Uuid::new_v4().simple());
    let outcome = rec.record_span(&SpanRecord {
        span_id: span_id.clone(),
        session_id: rec.session_id().to_string(),
        parent_span_id,
        span_kind: span_kind.to_string(),
        logical_request_id: None,
        attempt_number: None,
        tool_name: tool_name.map(String::from),
        origin: origin.to_string(),
        status: status.to_string(),
        error_code: error_code.map(String::from),
        started_at,
        ended_at: Some(Utc::now()),
        duration_ms: Some(duration_ms),
        is_engram_overhead,
        payload_bytes,
        evidence_level: EvidenceLevel::RuntimeMeasured,
        source_kind: "engram_runtime".to_string(),
        idempotency_key: None,
        metadata,
    });
    if outcome.is_none() {
        if is_ephemeral {
            rec.finalize("incomplete", Some("SPAN_WRITE_FAILED"));
        }
        return None;
    }
    Some((rec, span_id, is_ephemeral))
}
