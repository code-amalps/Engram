# Engram Efficiency Insights — Phase 2.1: Reliability Closure

## 1. Branch & Baseline

- **Branch:** `feat/efficiency-insights-phase2-1`
- **Base commit (`feat/efficiency-insights-phase2`):** `1c319890084352ece1eddd8e77d0364b81eeb23d`
- **Phase 1/1.1 ancestor (`feat/efficiency-insights-phase1`):** `7f6f1d31526e299e7837845770d4e29b06114929`
- **Repository `main` / `origin/main`:** `c5c630be4e1bcf1fd63aa9672a64788a1344650d` (untouched; verified directly against Git)
- **Scope:** Strictly Phase 2.1 reliability closures (B1–B6). Zero CLI/export/dashboard/adapter work, zero new dependencies, zero merges or tags.

## 2. Root Causes & Fixes (B1–B6)

### B1 — SQLite Migration Concurrency (`src/insights/store.rs`)
- **Root cause:** `run_migrations` previously queried `MAX(version)` outside `BEGIN IMMEDIATE`, allowing concurrent cold-start opens against a fresh `.engram/insights.db` to race on inserting migration version `1`.
- **Fix:**
  - `run_migrations` now acquires `TransactionBehavior::Immediate` (`BEGIN IMMEDIATE`) **before** creating/querying `insights_schema_migrations`, re-checks `MAX(version)` inside the lock, rejects future versions (`IncompatibleSchema`), applies all v1 DDL/indexes/metadata/version writes atomically, and commits once. Any mid-migration error rolls back the entire transaction cleanly.
  - `open_at_path` executes Steps 1–4 sequentially with structured busy detection (`OpenStepError::{Busy, Fatal}` backed by `ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked`, zero substring matching, no nested retry loops): (1) `PRAGMA quick_check(1)`, (2) read-only future-schema pre-check before touching journal mode, (3) `PRAGMA journal_mode = WAL; synchronous = FULL; foreign_keys = ON;`, (4) transactional `run_migrations`.
  - Non-fatal failures continue emitting explicit `stderr` diagnostics via `InsightsRecorder::open_if_enabled`.

### B2 — Incomplete & Partial Session Status (`src/insights/store.rs`, `recorder.rs`, `schema.rs`, `compiler.rs`)
- **Root cause:** Failed token-measurement writes in `compiler.rs` could still finalize ephemeral sessions as `"completed"` with `dropped_events_count > 0`; `schema::SessionStatus` lacked `Partial`; `InsightsRecorder::finalize` read `dropped_events()` before acquiring `self.store.lock()`.
- **Fix:**
  - Added `SessionStatus::Partial` (`#[serde(rename_all = "snake_case")]`) in `src/insights/schema.rs` with `is_complete() == false`, so counterfactual comparisons exclude partial sessions cleanly.
  - `InsightsStore::finalize_session` accepts `"completed" | "partial" | "incomplete" | "infrastructure_failure" | "cancelled"` and rejects `"completed"` with `dropped_events_count > 0` (`InsightsStoreError::Validation`).
  - `InsightsRecorder::finalize` reads `dropped_events()` **after** acquiring `self.store.lock()` and automatically downgrades `"completed"` with `dropped > 0` to `("partial", incomplete_reason.or(Some("DROPPED_EVENTS")))`.
  - `compiler.rs` preserves core `context_scoped_optimized` returning `Ok(...)` while finalizing ephemeral sessions as `"partial"` with `"TOKEN_WRITE_FAILED"` (or `"TOKEN_USAGE_INVALID"`) when token persistence fails.
  - `PROCESS_INTERRUPTED` sessions remain guarded against late `finalize_session` overwrites via `WHERE session_id = ?1 AND status = 'active'`.

### B3 — Active-Only Span Finalization (`src/insights/store.rs`, `recorder.rs`, `mod.rs`)
- **Root cause:** `finish_span` updated by `span_id` without checking `status = 'active'`, allowing repeated or post-crash finalization to overwrite terminal spans.
- **Fix:**
  - Added `SpanFinalizeOutcome::{Finalized, AlreadyFinalized}` (re-exported from `src/insights/mod.rs`).
  - `finish_span` rejects non-terminal statuses (including `"active"`), updates only `WHERE span_id = ?1 AND status = 'active'`, returns `NotFound` when absent, and returns `AlreadyFinalized` without mutating already-finalized or interrupted spans.
  - `record_span` validates `span.status` against `"active" | "ok" | "error" | "incomplete" | "cancelled"`.

### B4 — Panic/Unwind Context Cleanup (`src/insights/recorder.rs`)
- **Root cause:** `with_active` and `with_parent_span` restored TLS state only after `f()` returned normally; panics caught via `catch_unwind` leaked stale session/parent context.
- **Fix:** Added zero-`unsafe` RAII `ActiveContextGuard` and `ParentSpanGuard` structs implementing `Drop` using `ACTIVE_CONTEXT.try_with(...)` (safe during TLS teardown). Panics propagate unchanged while nested scopes restore their exact prior state.

### B5 — Exact MCP Tool-Name Allowlist (`src/mcp.rs`)
- **Root cause:** Prefix/charset filtering accepted arbitrary client strings sharing the `engram_` prefix.
- **Fix:** Added `REGISTERED_MCP_TOOLS` (exact 20-tool registry matching every `mcp_call_raw` arm, including the `engram_prepare` alias and excluding prompt-only names `engram_preflight_handshake`/`engram_postflight_audit`) and `sanitize_mcp_tool_name`, returning static `"<unknown>"` for all non-registered names. MCP `stdout` framing remains pure (`stderr`-only diagnostics).

### B6 — Additional Reliability Hardening (`src/insights/store.rs`)
- Applied `to_sql_u64`/`from_sql_u64` uniformly across `finalize_session`, `finish_span`, `record_span`, `record_token_measurement` (all 11 columns), `record_cost_breakdown` (all 7 columns), `load_session` (`dropped_events_count`), `load_token_usage` (all 7 columns), and `load_cost_breakdown` (all 5 bucket comparisons plus `provider_billed_cost_micros`).
- Enforced `parse_rfc3339_strict` in `load_token_usage` and `load_cost_breakdown` (malformed timestamps return `CorruptedDatabase`).
- Verified `estimated_unavailable_reason` equality in `load_cost_breakdown`.
- Enforced strict `0 | 1` check on `tokenizer_is_exact` and mapped unknown `evidence_level` strings to `CorruptedDatabase` in `load_token_usage`.
- Extended `purge_expired` to also prune `insights_recorder_diagnostics` rows older than the retention cutoff within the same `BEGIN IMMEDIATE` transaction.

## 3. State Transitions

- **Session:** `active` → `completed` (requires `dropped_events_count == 0`) | `partial` (normal exit with dropped/failed measurements, e.g. `DROPPED_EVENTS`, `TOKEN_WRITE_FAILED`) | `incomplete` (e.g. `SPAN_WRITE_FAILED`, `PROCESS_INTERRUPTED`) | `infrastructure_failure` | `cancelled`. Terminal sessions are immutable under `finalize_session`.
- **Span:** `active` → `ok` | `error` | `incomplete` | `cancelled` (single-shot; subsequent `finish_span` returns `AlreadyFinalized`).

## 4. Files Changed & Diff Statistics

Modified tracked files (`6 files, +578 / -203`):
- `src/compiler.rs` (`+11 / -4`)
- `src/insights/mod.rs` (`+2 / -2`)
- `src/insights/recorder.rs` (`+58 / -29`)
- `src/insights/schema.rs` (`+1 / -0`)
- `src/insights/store.rs` (`+470 / -158`)
- `src/mcp.rs` (`+36 / -10`)

New files:
- `tests/insights_phase2_1_test.rs` (`790` lines, 8 deterministic integration tests)
- `docs/EFFICIENCY_INSIGHTS_PHASE2_1.md` (this report)

Dependencies: `git diff -- Cargo.toml Cargo.lock` = `0` lines (zero new crates).

## 5. Verification Results

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | **PASS** (`FMT_RC=0`) |
| `cargo clippy --locked --all-targets --all-features -- -D warnings` | **PASS** (`CLIPPY_RC=0`) |
| Focused suites (`insights_phase1_test`, `insights_phase2_test`, `insights_phase2_1_test`, `empirical_cost_adversarial_test`, `empirical_metrics_test`) | **PASS** (`18/18`, `10/10`, `8/8`, `8/8`, `13/13` — `57/57`, `FOCUSED_RC=0`) |
| Full suite (`cargo test --locked -- --skip test_rigorous_30_run_live_stdio_benchmark`) | **PASS** (`95` suites, **`962` passed, `0` failed, `0` ignored, `1` filtered**, `FULL_TEST_RC=0`; `+1` suite / `+8` tests vs Phase 2's `94/954`) |
| `cargo build --locked --bin engram` | **PASS** (`BUILD_RC=0`; release binary untouched) |
| Change Guard (`target\debug\engram.exe guard --base 1c319890084352ece1eddd8e77d0364b81eeb23d`) | **ADVISORY / PASS** (`GUARD_RC=0`, `0` blocking, `468` warnings: `455` pre-existing `.engram/` fixture warnings, `8` `GUARD-CONTRACT-003`, `4` `GUARD-CONTRACT-005`, `1` `GUARD-IMPACT-001` blast radius `729` vs max `50`) |

## 6. Independent Review Findings

- **Pass 1 Review (`PASS_WITH_NOTES`):** Flagged 2 `MEDIUM` items (`retry_on_busy` substring matching + nested 12×12 retries; missing `SessionStatus::Partial`) and `LOW` hardening notes (remaining `as i64`/`as u64` casts, `dropped_events()` read before lock, `tokenizer_is_exact` / `evidence_level` strictness). All addressed before Pass 2.
- **Pass 2 Read-Only Review (`PASS_WITH_NOTES`):** Confirmed **all 5 Pass 1 findings FIXED**, zero `CRITICAL`, zero `HIGH`, and zero unresolved `MEDIUM` findings.

### Remaining Low / Informational Notes
- **LOW:** In `src/insights/store.rs:326`, Step 4 wraps `run_migrations(&mut conn).map_err(OpenStepError::Fatal)` inside `retry_busy_step`, so `SQLITE_BUSY` escaping `conn.busy_timeout(5_000ms)` during `run_migrations` would not trigger a retry (ordinary contention is still covered by the 5s SQLite busy timeout).
- **FYI:** Worst-case foreign-lock wait with `busy_timeout(5_000ms)` and 12 attempts is ~60s per step.
- **FYI:** Direct test cases for `tokenizer_is_exact = 2` and invalid `evidence_level` in `load_token_usage` can be added in follow-up test expansion (both paths verified by inspection).
- **FYI:** `purge_expired` uses RFC-3339 string comparison (consistent for internal UTC `+00:00` rows; external `Z` writers could differ at boundaries) and `PurgeReport` does not include pruned diagnostics row count.

## 7. Protected-File Integrity, Spend & Network

- All 4 protected files exact SHA-256 `MATCH`:
  - `docs/TESTING_AND_VALIDATION.md`: `MATCH`
  - `docs/phases/phase_8_1_1_2_raw_results.json`: `MATCH`
  - `package_manifest.json`: `MATCH`
  - `target/release/engram.exe`: `MATCH` (`C3CFD92082B94C20954EA936AAC40AF1A7C087061F513D380429BB4C08DDF7A7`)
- All `11/11` `tests/**/.engram/` directories intact and unstaged.
- Spend: $0.00; zero runtime or test network calls; zero changes to unrelated repositories.
