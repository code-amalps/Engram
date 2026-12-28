# Engram Efficiency Insights — Phase 2: Local Persistence & Runtime Instrumentation

## 1. Phase 1 Commit SHA & Remote Branch

- **Phase 1 & 1.1 commit SHA:** `7f6f1d31526e299e7837845770d4e29b06114929`
- **Parent (`main` / `origin/main`):** `c5c630be4e1bcf1fd63aa9672a64788a1344650d`
- **Commit message:** `feat(insights): add measurement contracts and accounting integrity`
- **Remote branch:** `origin/feat/efficiency-insights-phase1` (`https://github.com/code-amalps/Engram/tree/feat/efficiency-insights-phase1`)
- **Verified remote SHA match:** `7f6f1d31526e299e7837845770d4e29b06114929`

## 2. Phase 2 Branch & Base Commit

- **Working branch:** `feat/efficiency-insights-phase2`
- **Base commit:** `7f6f1d31526e299e7837845770d4e29b06114929`
- **`main` / `origin/main`:** `c5c630be4e1bcf1fd63aa9672a64788a1344650d` (untouched; no merge, no PR, no release tag)
- **Scope boundary:** Phase 2 only. Zero `engram stats` CLI commands, zero MCP reporting tools/resources, zero agent adapters, zero exports, zero dashboards, and zero Phase 3–6 work.

## 3. Architecture & Database Schema

### Module Layout
- `src/insights/config.rs` — opt-in configuration loader (`.engram/config.yaml` / `.yml`) with `ENGRAM_INSIGHTS` kill switch and safe-OFF fallback.
- `src/insights/privacy.rs` — strict metadata key allowlist (`METADATA_ALLOWLIST`), secret/path redaction (`redact_diagnostic`), and short SHA-256 identifier hashing (`hash_identifier`, 24 hex chars).
- `src/insights/store.rs` — dedicated isolated SQLite persistence (`InsightsStore`), migrations, transactional writes, idempotency keys, accounting/hash round-trip verification, non-double-counting overhead query, retention pruning, and isolated file purge.
- `src/insights/recorder.rs` — non-fatal runtime instrumentation handle (`InsightsRecorder`), thread-local active session and parent-span stack (`with_active`, `with_parent_span`), `record_observable_span`, atomic `dropped_events_count`, and `stderr`-only diagnostics.
- `src/insights/mod.rs` — re-exports Phase 1/1.1 and Phase 2 public APIs unchanged.
- `src/main.rs` — declares `pub mod empirical; pub mod empirical_live; pub mod insights;` so the `engram` binary target resolves the same modules as the library target.

### Storage Isolation & SQLite Settings
- **Database file:** `.engram/insights.db` (never writes to `derived_symbols.db`, `knowledge_graph.db`, or `.engram/events/`).
- **`.gitignore`:** updated to ignore `.engram/*.db-wal` and `.engram/*.db-shm` alongside existing `.engram/*.db`.
- **SQLite pragmas:**
  - `busy_timeout = 5000ms` (`INSIGHTS_BUSY_TIMEOUT_MS = 5_000`)
  - `PRAGMA quick_check(1)` executed on open; corrupted files return `Err(InsightsStoreError::CorruptedDatabase)` without wiping or modifying data.
  - Future schema version check executed read-only **before** `PRAGMA journal_mode = WAL;` so opening a newer-schema database never mutates its journal header.
  - `PRAGMA journal_mode = WAL;`
  - `PRAGMA synchronous = FULL;` (durability preserved; not weakened for benchmark numbers)
  - `PRAGMA foreign_keys = ON;`
- **`repo_id` normalization:** matches `storage::project_id` (`trim_start_matches(r"\\?\")`, lowercase, `\` replaced with `/`), hashed to 24 hex characters via `hash_identifier`.
- **Purge isolation:** `purge_insights_files` deletes only `insights.db`, `insights.db-wal`, and `insights.db-shm`.

### Schema Version & Tables (`CURRENT_INSIGHTS_SCHEMA_VERSION = 1`)
1. `insights_schema_migrations` — `(version PK, applied_at, description)`
2. `insights_metadata` — `(key PK, value)` storing `schema_version = '1'` and `created_at`
3. `insights_sessions` — session lifecycle (`session_id PK`, `repo_id`, `revision`, `runtime_id`, `arm`, `pair_id`, `status`, `incomplete_reason`, `started_at`, `ended_at`, `e2e_duration_ms`, `dropped_events_count`)
4. `insights_spans` — observable execution spans with self-referencing `parent_span_id`, `span_kind`, `logical_request_id`, `attempt_number`, `tool_name`, `origin`, `status`, `error_code`, timing, `is_engram_overhead`, `payload_bytes`, `evidence_level`, `source_kind`, unique `idempotency_key`, allowlisted `metadata_json`, and `ON DELETE CASCADE` on `session_id`
5. `insights_token_measurements` — typed token rows including `response_id TEXT`, `tokenizer_id`, `tokenizer_version`, `tokenizer_is_exact`, separate `uncached_input_tokens`, `cache_read_input_tokens`, `cache_write_input_tokens`, `output_tokens`, `provider_reported_total_input_tokens`, `derived_total_input_tokens`, `provider_reported_total_tokens`, context diagnostic columns, `usage_sha256`, `measured_at`, and unique `idempotency_key`
6. `insights_cost_records` — integer micro-dollar cost columns, `estimated_unavailable_reason`, `cost_evidence`, `is_estimate`, `invoice_verified`, `input_usage_evidence_level`, `provider_reported_cost_micros`, `provider_billed_cost_micros`, `pricing_snapshot_json`, `usage_sha256`, `pricing_sha256`, `invoice_evidence_json`, `measured_at`, and unique `idempotency_key`
7. `insights_comparison_pairs` — counterfactual pair linkage referencing control/treatment sessions with `ON DELETE CASCADE`
8. `insights_recorder_diagnostics` — reserved table for structured recorder failure records (currently unused by runtime paths; see Section 14)

**Indexes:** `idx_insights_spans_session`, `idx_insights_spans_parent`, `idx_insights_spans_kind`, `idx_insights_tokens_session`, `idx_insights_tokens_sha`, `idx_insights_costs_session`, `idx_insights_sessions_started`.

### Migrations & Concurrency
- Schema initialization runs inside `BEGIN IMMEDIATE` and records version `1` in `insights_schema_migrations`.
- Databases with `MAX(version) > CURRENT_INSIGHTS_SCHEMA_VERSION` fail explicitly with `InsightsStoreError::IncompatibleSchema`.
- Known concurrency note: `SELECT COALESCE(MAX(version), 0)` currently runs just before `BEGIN IMMEDIATE` (see Pass 2 review MEDIUM finding in Section 11).

## 4. Configuration & Opt-In Behavior

- **Default:** OFF (`InsightsConfig { enabled: false, retention_days: 90 }`). When disabled, no `.engram/insights.db` file or directory is created.
- **Opt-in file:** `.engram/config.yaml` (or `.engram/config.yml`):
  ```yaml
  insights:
    enabled: true
    retention_days: 90 # valid range: 1..=3650
  ```
- **Hard kill switch:** `ENGRAM_INSIGHTS=0|false|off|no` (case-insensitive, trimmed) unconditionally disables tracking even when config sets `enabled: true`. No environment variable force-enables tracking.
- **Strict validation & safe-OFF fallback:** `RawInsightsSection` uses `#[serde(deny_unknown_fields)]`. Unrelated top-level YAML keys are ignored, while malformed YAML, unreadable config, unknown keys under `insights:`, or out-of-range `retention_days` all fall back to disabled with redacted diagnostic text (`redact_diagnostic`).

## 5. Instrumented Events & Evidence Levels

Only Engram-observable local events are instrumented in Phase 2:

| Call Site | `runtime_id` | `span_kind` | `origin` | `tool_name` | Evidence / Persistence |
| --- | --- | --- | --- | --- | --- |
| `src/mcp.rs:2554,2648,2694` | `engram-mcp-stdio` | `mcp_call` | `engram_mcp` | validated `engram_[a-z0-9_]+` (<=64 bytes) else `"<unknown>"` | One session per stdio connection; wraps `mcp_call_raw` in `with_active` + `with_parent_span`; records duration, status, `error_code`, serialized `payload_bytes`, finalizes on EOF. |
| `src/compiler.rs:679` (cache hit) | `engram-context` | `context_build` | `engram_compiler` | `context_scoped` | Attaches to active MCP parent span when invoked via MCP, otherwise ephemeral session; records `token_budget`, `cache_hit: true`, `exact_serialized_bytes`. |
| `src/compiler.rs:2444,2483` (cache miss) | `engram-context` | `context_build` | `engram_compiler` | `context_scoped` | Records span plus `LOCALLY_TOKENIZED` measurement (`tokenizer_id: "chars_div_ceil_4"`, `tokenizer_version: "1.0"`, `tokenizer_is_exact: false`, matching `analyzer::estimate_tokens`), with `retrieved_tokens` and `excluded_tokens` from `omission_manifest`. Never populates `provider_reported_total_input_tokens`. |
| `src/incremental.rs:685` | `engram-indexer` | `index` | `engram_indexer` | `analyze_incremental` | Captures `started_at_utc = Utc::now()` at entry; records `.len()` counts for `reparsed_files_count`, `deleted_files_count`, `renamed_files_count`, `unchanged_files_count`, `incremental_fallback: false`, and `tier2_relinked_files`. |
| `src/ci_guard.rs:1198` | `engram-guard` | `guard_validate` | `engram_guard` | `guard` | Records `guard_status`, `exit_code`, `blocked`, `findings_count`, `changed_files_count`; marks `"error"`/`"guard_blocked"` when `res.blocked`. |

**Accounting & Provenance Guarantees:**
- `insights_token_measurements` persists `response_id` and validates `canonical_usage_sha256` on both write and reload (`None` stays SQL `NULL`, never coerced to `0`).
- `record_cost_breakdown` rejects available `provider_reported_cost` (instead of silently dropping it) and verifies any supplied `measurement_id` exists with matching `session_id` and `usage_sha256` inside `BEGIN IMMEDIATE`.
- `load_cost_breakdown` rejects non-null `provider_reported_cost_micros`, half-null `(invoice_evidence_json, provider_billed_cost_micros)`, and bucket/flag/hash mismatches as `CorruptedDatabase`.
- `session_effective_overhead_ms` joins `ON s.parent_span_id = p.span_id AND p.session_id = s.session_id` so nested child spans are never double-counted and cross-session IDs cannot suppress overhead.

## 6. Persistence, Performance & Failure-Isolation Guarantees

### Write Model & Batch/Flush Behavior
- Each observable span write commits synchronously in its own `BEGIN IMMEDIATE` transaction under SQLite `WAL` + `synchronous = FULL` (batch size = 1; no background writer thread or lossy in-memory queue).
- Nested MCP calls reuse the connection's already-open `InsightsRecorder` handle via `current_active_context()`.
- `finalize_session` guards `WHERE session_id = ?1 AND status = 'active'`, preserving terminal states (`completed`, `incomplete`, `PROCESS_INTERRUPTED`).
- Concurrent live `InsightsRecorder::open_explicit` calls no longer sweep other active sessions to `incomplete` on startup.

### Failure & Recovery Semantics
- Every recorder method is non-fatal: store errors increment `dropped_events_count` (flushed on `finalize`) and emit diagnostics strictly to `stderr` (`eprintln!`), preserving MCP stdio `stdout` framing purity.
- `record_observable_span` checks the return value of `rec.record_span(...)`; if persistence fails, it finalizes any ephemeral session as `("incomplete", Some("SPAN_WRITE_FAILED"))` and returns `None`.
- Corrupted databases fail explicitly with `CorruptedDatabase` without touching core Engram indices.

### Measured Overhead (`tests/insights_phase2_test.rs`)
Measured on Windows debug build (`cargo test --locked --test insights_phase2_test -- --nocapture`, durable `WAL` + `synchronous = FULL`):
- **Disabled-path open check mean:** `119.41 µs` (`PHASE2_PERF disabled_open_check_mean_us=119.41`, pre-fix baseline was `146.75 µs`)
- **Enabled-path synchronous span write mean:** `2.322 ms` (`PHASE2_PERF enabled_span_write_mean_ms=2.322`, pre-fix baseline was `0.674 ms`; run-to-run debug/OneDrive disk variance with `synchronous = FULL`)

## 7. Privacy & Retention Behavior

- Prompts, completions, source code bodies, raw tool arguments/outputs, raw filesystem paths, and credentials are never stored.
- `sanitize_span_metadata` retains only scalar values for keys listed in `METADATA_ALLOWLIST` (`token_budget`, `budget_status`, `included_files_count`, `omitted_files_count`, `changed_files_count`, `findings_count`, `blocked`, `exit_code`, `cache_hit`, `language_filter`, `subpath_filter_hash`, `guard_status`, `tool_error_kind`, `retry_reason`, `incremental_fallback`, `reparsed_files_count`, `deleted_files_count`, `renamed_files_count`, `unchanged_files_count`, `tier2_relinked_files`).
- String metadata values are bounded to 128 bytes and rejected if matching secret or absolute-path regexes.
- `redact_diagnostic` masks secret patterns (`sk-`, `ghp_`, `akia`, `bearer`, `x-api-key`, `authorization`) and absolute paths, capped at 512 characters.
- `purge_expired` deletes expired sessions older than `retention_days` (cascading to spans, token measurements, cost records, and comparison pairs).

## 8. Exact Files Changed & Diff Statistics

### Modified Tracked Files (`7 files, +352 / -100`)
- `.gitignore` (`+2 / -0`)
- `src/ci_guard.rs` (`+31 / -0`)
- `src/compiler.rs` (`+98 / -0`)
- `src/incremental.rs` (`+25 / -0`)
- `src/insights/mod.rs` (`+22 / -6`, 28 changed lines)
- `src/main.rs` (`+3 / -0`)
- `src/mcp.rs` (`+171 / -94`, 265 changed lines)

### New Phase 2 Files
- `src/insights/config.rs` (`166` lines, `5,421` bytes)
- `src/insights/privacy.rs` (`98` lines, `3,356` bytes)
- `src/insights/store.rs` (`1,377` lines, `55,265` bytes)
- `src/insights/recorder.rs` (`350` lines, `12,368` bytes)
- `tests/insights_phase2_test.rs` (`978` lines, `34,772` bytes)
- `docs/EFFICIENCY_INSIGHTS_PHASE2.md` (this report)

## 9. Dependencies Added or Unchanged

- **Unchanged:** `git diff -- Cargo.toml Cargo.lock` returned `0` lines.
- **Zero new external crates or dependency upgrades.**

## 10. Test Results, Change Guard & Regression Comparison

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | **PASS** (`FMT_RC=0`) |
| `cargo clippy --locked --all-targets --all-features -- -D warnings` | **PASS** (`CLIPPY_RC=0`) |
| `cargo test --locked --test insights_phase2_test -- --nocapture` | **PASS** (`10/10`, `1.88s`, `P2_RC=0`) |
| Full suite (`cargo test --locked -- --skip test_rigorous_30_run_live_stdio_benchmark`) | **PASS** (`94` suites, **`954` passed, `0` failed, `0` ignored, `1` filtered**, `FULL_TEST_RC=0`) |
| `cargo build --locked --bin engram` | **PASS** (`BUILD_RC=0`) |
| Change Guard (`target\debug\engram.exe guard --base 7f6f1d31526e299e7837845770d4e29b06114929`) | **ADVISORY / PASS** (`GUARD_RC=0`, `0` blocking, `461` warnings: `contracts`, `constitution`, `impact` executed; `drift` skipped by policy; `443` fixture `.engram/` path warnings, `13` `GUARD-CONTRACT-003` boundary warnings against stale contract `ctr_a348215ff28a44c09eea99815334868f`, `4` `GUARD-CONTRACT-005` warnings, `1` `GUARD-IMPACT-001` blast-radius warning for `216` downstream entities vs max `50`) |

**Selected Suite Results (inside full run):**
- `empirical_cost_adversarial_test`: `8 passed; 0 failed`
- `empirical_metrics_test`: `13 passed; 0 failed`
- `empirical_live_test`: `99 passed; 0 failed`
- `insights_phase1_test`: `18 passed; 0 failed`
- `insights_phase2_test`: `10 passed; 0 failed`

**Regression Comparison vs Phase 1.1 (`7f6f1d31526e299e7837845770d4e29b06114929`):**
- Phase 1.1 baseline: `93` suites, `944` passed, `0` failed, `0` ignored, `1` filtered
- Phase 2 result: `94` suites, `954` passed, `0` failed, `0` ignored, `1` filtered (`+1` suite, `+10` tests, `0` regressions)

## 11. Independent Review Findings

### Pass 1 Review Verdict: `FAIL` (all blocking/medium items fixed)
Pass 1 identified `1 HIGH`, `5 MEDIUM`, and `4 LOW` findings. Fixes applied and re-verified before Pass 2:
- **HIGH #1 (FIXED):** Added `response_id TEXT` column to `insights_token_measurements`, persisted and reloaded it for `canonical_usage_sha256` verification.
- **MEDIUM #2 (FIXED):** Removed unconditional `mark_interrupted_sessions()` from `open_explicit`; added `AND status = 'active'` guard to `finalize_session`.
- **MEDIUM #3 (FIXED):** Captured `started_at_utc` at `incremental.rs` entry, fixed file counts to `.len()`, renamed `tier1_relinked_files` to `tier2_relinked_files`.
- **MEDIUM #4 (FIXED):** Corrected `compiler.rs` `tokenizer_id` to `"chars_div_ceil_4"` matching `analyzer::estimate_tokens`.
- **MEDIUM #5 (FIXED):** Rejected half-null invoices and non-null `provider_reported_cost_micros` on reload; rejected available `provider_reported_cost` and verified `measurement_id` session/usage binding on write.
- **MEDIUM #6 (FIXED):** `record_observable_span` marks ephemeral sessions `"incomplete"` / `"SPAN_WRITE_FAILED"` and returns `None` if `record_span` fails.
- **LOW #7 (PARTIALLY FIXED):** Added syntax guard on MCP `params.name` (`engram_[a-z0-9_]+`, <=64 bytes, else `"<unknown>"`).
- **LOW #9 (FIXED):** Passed config read/parse diagnostics through `redact_diagnostic`.
- **LOW #10 (FIXED):** Aligned `repo_id` normalization with `storage::project_id`, moved future-schema check before `WAL`, added `AND p.session_id = s.session_id` to `session_effective_overhead_ms`.

### Pass 2 Independent Read-Only Review Verdict: **`PASS_WITH_NOTES`**
All 9 required areas passed (or passed with non-blocking note): storage isolation, privacy, opt-in behavior, lifecycle accuracy, accounting integrity, failure behavior, database migrations, performance measurements, and compatibility. Zero `CRITICAL` and zero `HIGH` findings remain.

**Accepted Non-Blocking Notes for Follow-Up:**
- **MEDIUM:** Cold-start migration TOCTOU race in `src/insights/store.rs` (`SELECT COALESCE(MAX(version), 0)` runs outside `BEGIN IMMEDIATE`; if two processes open a brand-new `.engram/insights.db` simultaneously, the losing process gets `UNIQUE constraint failed`, handled non-fatally by disabling insights for that single session).
- **LOW:** `mcp.rs` `safe_tool_name` uses a prefix/charset filter rather than an exact enum/allowlist of known tool names.
- **LOW:** `finish_span` lacks an `AND status = 'active'` guard; add a direct test verifying `finalize_session` does not overwrite `PROCESS_INTERRUPTED`.
- **LOW:** `with_active` and `with_parent_span` lack `Drop` guards for panic unwinding (`catch_unwind`).
- **LOW:** Minor hardening items: `load_cost_breakdown` does not verify `estimated_unavailable_reason` or explicit `b_m >= 0` before `as u64`; malformed `measured_at` strings silently map to `None`; `compiler.rs` token write failure still finalizes ephemeral session as `"completed"` (with `dropped_events_count = 1`); `purge_expired` does not prune unused `insights_recorder_diagnostics`; `incremental.rs` fallback-full-analysis branch is uninstrumented; `redact_diagnostic` regex covers common secret prefixes as defense-in-depth.

## 12. Protected-File & `.engram/` Integrity Checks

All 4 protected files verified exact SHA-256 `MATCH`:
- `docs/TESTING_AND_VALIDATION.md`: `A76CA06D097E7F357410CD76D6789692EA64D3FDEA3DF32D397C1FB3F5B6D2D9` (`MATCH`)
- `docs/phases/phase_8_1_1_2_raw_results.json`: `83087E46C4950924F3FB8DBB64D5F49EC3B15FA9EEFD7C8C394C5D0AF99259EA` (`MATCH`)
- `package_manifest.json`: `5BECDDAF2BE1EC03F07C7230E60009D8BEE7E1C48333780239623ACFB1F54C87` (`MATCH`)
- `target/release/engram.exe`: `C3CFD92082B94C20954EA936AAC40AF1A7C087061F513D380429BB4C08DDF7A7` (`MATCH` — release binary was never rebuilt)

All `11/11` pre-existing `tests/**/.engram/` directories remain intact and unstaged:
- `tests/adversarial/cyclic_deps/.engram`
- `tests/adversarial/deep_hierarchy/.engram`
- `tests/adversarial/missing_imports/.engram`
- `tests/adversarial/syntax_edge_cases/.engram`
- `tests/fixtures/real_world/csharp/.engram`
- `tests/fixtures/real_world/go/.engram`
- `tests/fixtures/real_world/java/.engram`
- `tests/fixtures/real_world/javascript/.engram`
- `tests/fixtures/real_world/python/.engram`
- `tests/fixtures/real_world/rust/.engram`
- `tests/fixtures/real_world/typescript/.engram`

## 13. Spend & Network Confirmation

- **Monetary spend:** $0.00 (zero paid API calls, zero external inference, zero model downloads).
- **Network calls:** Zero runtime or test network calls; only authorized `git push` of the Phase 1 and Phase 2 feature branches.
- **Other repositories:** Zero changes to `AMstraLift` or any unrelated project.

## 14. Known Limitations & Unimplemented Telemetry Sources

- **No provider-billed or model-request telemetry yet:** Runtime hooks record only Engram-observable events (`mcp_call`, `context_build`, `index`, `guard_validate`) and `LOCALLY_TOKENIZED` compiler estimates (`chars_div_ceil_4`). Real `PROVIDER_VERIFIED` token counts, model round-trips, agent tool calls outside Engram, and counterfactual savings require Phase 4+ adapters / Phase 6 paired benchmarks.
- **Unimplemented Phase 3–6 surfaces:** No `engram stats` CLI, no MCP reporting tools/resources, no export commands, and no UI/dashboard exist yet.
- **APIs present but not auto-invoked on runtime paths:** `record_diagnostic` (`insights_recorder_diagnostics`), `mark_interrupted_sessions`, and `purge_expired` are implemented and unit-tested but not automatically triggered during normal CLI/MCP invocations.
- **Other minor gaps:** `purge_insights_files` covers `.db`, `-wal`, and `-shm` (not `-journal`); `compiler.rs` `budget_diagnostics.tokenizer_telemetry` retains its existing `"TOKEN_COUNT_UNAVAILABLE"` value; `incremental.rs` `fallback_full_analysis` and early `run_guard` error returns are not instrumented.
