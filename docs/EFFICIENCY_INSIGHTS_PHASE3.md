# Engram Efficiency Insights — Phase 3: Local CLI & Reporting

## 1. Branch & Baseline

- **Branch:** `feat/efficiency-insights-phase3`
- **Base commit (`feat/efficiency-insights-phase2-1`):** `fd09c75c8b6241a759be3bbfad1398dcbb32a1ba`
- **Phase 2 ancestor:** `1c319890084352ece1eddd8e77d0364b81eeb23d`
- **Phase 1/1.1 ancestor:** `7f6f1d31526e299e7837845770d4e29b06114929`
- **Repository `main` / `origin/main`:** `c5c630be4e1bcf1fd63aa9672a64788a1344650d` (untouched; zero merge, PR, tag, or release)
- **Scope:** Strictly Phase 3 local CLI and reporting (`engram stats`, `engram insights`). Zero Phase 4+ adapters, dashboards, provider API clients, or new external dependencies.

## 2. Command Reference

All commands honor Engram's global `-C / --root <PATH>`, `--json`, and `--format <FMT>` flags.

```text
engram stats [--since <RFC3339>]
engram stats session [SESSION_ID] [--list] [--status <FILTER>] [--since <RFC3339>] [--offset <N>] [--limit <N>]
engram stats compare [CONTROL_OR_PAIR_ID] [TREATMENT_ID] [--pair-file <PATH>]
engram stats explain [METRIC]
engram stats export --format <json|csv> -o <PATH> [--force] [--status <FILTER>] [--since <RFC3339>] [--offset <N>] [--limit <N>]

engram insights enable [--retention-days <1..=3650>]
engram insights disable
engram insights status
engram insights purge --confirm
```

- `engram stats export` reuses Engram's global `--format` flag (default `json`) to avoid duplicate flag conflicts in `clap`.
- All read-only commands (`stats`, `stats session`, `stats compare`, `stats explain`, `stats export`, `insights status`) open `.engram/insights.db` with `SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX` and never create `.engram/` or `insights.db`.
- `--json` writes pure JSON to `stdout` with zero progress banners or diagnostics.

## 3. Actual Captured CLI Smoke Outputs

Captured against a disposable empty temporary repository (confirming `.engram/` is not created):

```text
$ engram -C <tmp> stats
Engram Efficiency Insights (schema v1.0.0)
  Tracking:   DISABLED (source: default_absent)
  Database:   not created
  Coverage:   NO_DATABASE
  Retention:  90 days

Missing telemetry categories: provider_verified_tokens, conversation_turns, logical_model_requests, network_attempts_and_retries, model_round_trips, external_agent_tool_calls, invoice_verified_billing, counterfactual_baseline_pairs

Tracking is disabled by default and no local database exists. No historical metrics were collected. Run `engram insights enable` to opt in.

$ engram -C <tmp> insights status
Tracking:   DISABLED (source: default_absent)
Retention:  90 days
Database:   .engram/insights.db (absent)
Hint:       Run `engram insights enable` or set `insights.enabled: true` in `.engram/config.yaml`.

$ engram -C <tmp> stats explain engram_mcp_calls
Engram Efficiency Insights Metric Reference (schema v1.0.0)

Provider-billed savings cannot be verified without authoritative invoice or billing-export evidence checked by an external verifier. Provider-reported API token counts (`PROVIDER_VERIFIED`) confirm token quantities only — not final billed charges after discounts, credits, or tiering. Pricing-table calculations are always labeled `is_estimate: true, invoice_verified: false`.

Disjoint Request & Tool Lifecycle Counts:
  1. conversation_turns — human/assistant exchanges (NOT observed by Engram MCP)
  2. logical_model_requests — unique LLM invocations excluding retries (NOT observed by Engram MCP)
  3. network_attempts & retries — physical HTTP attempts including retries (NOT observed by Engram MCP)
  4. model_round_trips — full request -> tool call -> follow-up cycles (NOT observed by Engram MCP)
  5. agent_tool_calls — total tools invoked by host agent (NOT observed by Engram MCP)
  6. engram_mcp_calls — MCP tool calls handled inside Engram's server (RUNTIME_MEASURED)

Metrics:

  engram_mcp_calls
    Meaning:     Number of MCP `tools/call` invocations handled by Engram's stdio server.
    Source:      src/mcp.rs runtime instrumentation.
    Evidence:    RUNTIME_MEASURED (MEASURED)
    Formula:     COUNT(insights_spans WHERE span_kind = 'mcp_call' AND session.status = 'completed')
    Limitations: Engram cannot observe external agent tool calls, shell commands, or editor reads outside its own MCP server.
```

## 4. Metric Definitions, Evidence Levels & Honesty Rules

- **Evidence levels (never coerced):**
  - `PROVIDER_VERIFIED` — authoritative provider API response tokens (does not imply invoice verification)
  - `RUNTIME_MEASURED` — directly observed Engram runtime events (spans, durations, statuses, MCP calls)
  - `LOCALLY_TOKENIZED` — local estimator counts (`chars_div_ceil_4`, `is_exact = false`)
  - `COUNTERFACTUAL_BENCHMARK` — matched control-vs-treatment comparison deltas
- **Disjoint lifecycle counts:** conversation turns, logical model requests, network attempts/retries, model round trips, external agent tool calls, and Engram MCP calls are never conflated.
- **Unavailable vs zero:** missing metrics remain `None` / `null` / empty CSV cell (`""`), never fabricated as `0`.
- **Complete-session aggregates:** primary `engram stats` operational/token/cost aggregates include `completed` sessions only; `partial`, `incomplete`, `active`, `infrastructure_failure`, and `cancelled` sessions are counted separately and explicitly excluded.
- **Non-double-counted overhead:** `effective_engram_overhead_ms` sums overhead spans lacking an overhead parent span in the same session.
- **Cost provenance & currency isolation:** pricing-table estimates (`is_estimate: true, invoice_verified: false`) are isolated from `invoice_verified` billing figures and grouped separately by currency (`BTreeMap<String, CurrencyCostSummary>`). `build_stats_summary` validates `is_estimate = 1`, `invoice_verified = 0`, and `invoice_evidence_json IS NOT NULL` whenever `provider_billed_cost_micros IS NOT NULL`.
- **SQL-counted MCP calls:** `SessionDetailReport.mcp_call_count` uses `SELECT COUNT(*) ... WHERE session_id = ?1 AND span_kind = 'mcp_call'` so truncated span views never undercount MCP calls.

## 5. Comparison Methodology & Interpreting Negative Savings / Incomplete Data

- `engram stats compare` delegates directly to Phase 1/1.1 `CounterfactualPair::evaluate()`.
- Stored `pair_id` lookups read `compatibility_status` and `incompatibility_reasons_json` directly from `insights_comparison_pairs`, failing closed on `INCOMPATIBLE` rows or corrupted status/reason JSON (never stamping compatible metadata onto incompatible pairs).
- Each session's own `insights_sessions.revision` (when present) is preserved for compatibility checks.
- Linked cost selection filters strictly on `measurement_id` and rejects multi-cost ambiguity.
- **Interpreting negative savings:** when treatment uses more tokens or cost than control, deltas stay negative (e.g., `-500`, `-125.00% (-500 / 400)`), indicating Engram overhead exceeded baseline usage on that task.
- **Zero denominator:** percentage reports `UNAVAILABLE (ZERO_DENOMINATOR, num / 0)`.
- **Incomplete or partial sessions:** excluded as `EXCLUDED (INCOMPLETE)` with explicit session status and reason.
- **Human-readable output:** `format_compare_report` prints signed deltas, `% (numerator / denominator)` ratios, lowercase statuses, and currency-qualified estimates without raw Rust `Debug` dumps.

## 6. Export Schema (`STATS_EXPORT_SCHEMA_VERSION = "1.0.0"`)

### JSON (`StatsExportBundle`)
- `schema_version` (`"1.0.0"`), `exported_at_utc`, `tracking_enabled`, `retention_days`, `total_matching_sessions`, `offset`, `limit`, `sessions: Vec<SessionDetailReport>`.
- Each session detail includes `session` (`repo_id` hash only), `effective_engram_overhead_ms`, `spans_total`, `mcp_call_count`, `spans_truncated`, `spans`, `token_measurements`, and `cost_records` (including `usage_sha256`, `pricing_sha256`, `pricing_source`, `pricing_effective_date`, `is_estimate`, `invoice_verified`).

### CSV (35 fixed columns, deterministic `ORDER BY started_at ASC, session_id ASC`)
`schema_version,record_type,session_id,repo_id,runtime_id,status,incomplete_reason,started_at,ended_at,e2e_duration_ms,dropped_events_count,effective_engram_overhead_ms,span_count,mcp_call_count,evidence_level,source_kind,provider,model_id,uncached_input_tokens,cache_read_input_tokens,cache_write_input_tokens,output_tokens,derived_total_input_tokens,provider_reported_total_tokens,currency,estimated_total_cost_micros,estimated_unavailable_reason,cost_evidence,is_estimate,invoice_verified,provider_billed_cost_micros,pricing_source,usage_sha256,pricing_sha256,measured_at`

- **Exact relational join:** token measurements and cost records join strictly on `measurement_id` (never by array index). Unlinked/orphan costs emit standalone rows with empty token columns.
- **Missing vs zero:** missing values serialize as empty cells (`""`), never `"0"`.
- **Formula-injection defense:** `csv_escape_text` prefixes text values starting with `=`, `+`, `@`, `\t`, `\r`, `\n`, leading-whitespace formulas, or non-numeric `-` with `'`, while preserving plain negative numbers unprefixed.

## 7. Privacy, Path Safety, Tracking Control & Purge Behavior

- Exports and session details exclude prompts, completions, source code, credentials, raw `metadata_json`, raw `invoice_evidence_json`, and raw repository paths (`repo_id` is a 24-char SHA-256 hash; error/source strings pass through `redact_diagnostic`).
- `validate_export_path` checks lexical **and** `fs::canonicalize(parent)` paths to block exports (including symlinked parents) inside `.engram/` or `.git/`, rejects symlinks/directories/missing parent directories, and refuses overwriting existing files without `--force`.
- `atomic_write_bytes` writes to a sibling temporary file with `sync_all()` and verifies `fs::symlink_metadata(target)` before backup-swapping on Windows.
- `engram insights enable [--retention-days <N>]` and `disable` preserve unrelated top-level YAML keys, reject non-mapping `insights:` values, validate retention bounds (`1..=3650`, using `u32::try_from` when preserving existing values), and allow explicit `--retention-days` to recover from invalid/overflowing existing values. Disabling preserves historical `.engram/insights.db`.
- `engram insights purge --confirm` refuses execution without `--confirm` and delegates to `purge_insights_files`, removing **only** `.engram/insights.db`, `.engram/insights.db-wal`, and `.engram/insights.db-shm`.
- `engram insights status` reports `database_diagnostic` if `.engram/insights.db` is corrupted or uses an incompatible schema version.

## 8. Files Changed & Diff Statistics

Modified tracked files (`3 files, +576 / -295`):
- `src/insights/mod.rs` (`+11 / -0`)
- `src/insights/store.rs` (`+273 / -295` — extracted `load_token_usage_from_conn` / `load_cost_breakdown_from_conn`, derived `Serialize`/`Deserialize` on `PurgeFilesReport`)
- `src/main.rs` (`+292 / -0`)

New Phase 3 files:
- `src/insights/report.rs` (`2,790` lines)
- `tests/insights_phase3_test.rs` (`1,143` lines, 9 test functions covering all 24 Phase 3 categories plus review regressions)
- `docs/EFFICIENCY_INSIGHTS_PHASE3.md` (this report)

Dependencies: `git diff -- Cargo.toml Cargo.lock` = `0` lines (zero new crates).

## 9. Verification Results & Regression Comparison

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | **PASS** (`FMT_RC=0`) |
| `cargo clippy --locked --all-targets --all-features -- -D warnings` | **PASS** (`CLIPPY_RC=0`) |
| `insights_phase3_test` | **PASS** (`9/9`, `0.72s` inside full run; `P3_RC=0`) |
| Full suite (`cargo test --locked -- --skip test_rigorous_30_run_live_stdio_benchmark`) | **PASS** (`96` suites, **`971` passed, `0` failed, `0` ignored, `1` filtered**, `FULL_TEST_RC=0`; `+1` suite / `+9` tests vs Phase 2.1's `95/962`) |
| `cargo build --locked --bin engram` | **PASS** (`BUILD_RC=0`; release binary untouched) |
| Change Guard (`target\debug\engram.exe guard --base fd09c75c8b6241a759be3bbfad1398dcbb32a1ba`) | **ADVISORY / PASS** (`GUARD_RC=0`, `0` blocking, `477` warnings: `467` pre-existing `.engram/` fixture warnings, `6` `GUARD-CONTRACT-003` against stale contract, `4` `GUARD-CONTRACT-005`) |

Selected suite results inside full run: `empirical_cost_adversarial_test` `8/8`, `empirical_metrics_test` `13/13`, `empirical_live_test` `99/99`, `insights_phase1_test` `18/18`, `insights_phase2_test` `10/10`, `insights_phase2_1_test` `8/8`, `insights_phase3_test` `9/9`.

## 10. Independent Review History

- **Pass 1 (`FAIL`):** Flagged 1 `HIGH` (CSV index-zipping), 5 `MEDIUM` (stored `pair_id` descriptor loss & cost ambiguity, symlinked parent bypass & `target.exists()` TOCTOU, truncated `mcp_call_count`, `format_compare_report` `Debug` dumps, `--since` omitted on `comparison_pair_count`), and `LOW` cleanups. All fixed before Pass 2.
- **Pass 2 (`FAIL`):** Verified CSV join, path canonicalization, SQL `mcp_call_count`, `format_compare_report`, `--since`, and LOW cleanups fixed; caught 1 `HIGH` issue where stored `INCOMPATIBLE` pairs in `insights_comparison_pairs` could still evaluate as `VALID`, plus 1 `--retention-days` recovery nit. Both fixed before Pass 3.
- **Pass 3 (`PASS_WITH_NOTES`):** Confirmed all items fixed with **zero `CRITICAL`, zero `HIGH`, and zero `MEDIUM` issues** remaining. Non-blocking notes: empty/missing `incompatibility_reasons_json` still fails closed (`Incompatible`); minor JSON parsing cleanup (`from_value`), cross-checking matching session revisions against stored `repo_revision` on `COMPATIBLE` pairs, and optional extra test assertions.

## 11. Protected-File Integrity, Spend & Network

All 4 protected files exact SHA-256 `MATCH`:
- `docs/TESTING_AND_VALIDATION.md`: `A76CA06D097E7F357410CD76D6789692EA64D3FDEA3DF32D397C1FB3F5B6D2D9` (`MATCH`)
- `docs/phases/phase_8_1_1_2_raw_results.json`: `83087E46C4950924F3FB8DBB64D5F49EC3B15FA9EEFD7C8C394C5D0AF99259EA` (`MATCH`)
- `package_manifest.json`: `5BECDDAF2BE1EC03F07C7230E60009D8BEE7E1C48333780239623ACFB1F54C87` (`MATCH`)
- `target/release/engram.exe`: `C3CFD92082B94C20954EA936AAC40AF1A7C087061F513D380429BB4C08DDF7A7` (`MATCH`)

All `11/11` `tests/**/.engram/` directories intact and unstaged. Spend: $0.00; zero runtime or test network calls.

## 12. Known Limitations & Deferred Work

- **No provider/agent telemetry yet (Phase 4+):** `PROVIDER_VERIFIED` token usage, conversation turns, logical model requests, network retries, model round trips, and external agent tool calls are unavailable from local Engram MCP instrumentation alone.
- **No built-in invoice verifier:** `invoice_verified` billing requires an external authoritative `InvoiceAuthorityVerifier`.
- **Minor non-blocking notes:** see Pass 3 review notes above (plus `store.rs::session_mcp_call_counts` filters `origin = 'engram_mcp'` while `report.rs` filters `span_kind = 'mcp_call'`; `build_stats_summary` does not additionally check converse `invoice_evidence_json IS NOT NULL` when `provider_billed_cost_micros IS NULL`; `effective_engram_overhead_ms` checks direct parent only; global `--format json` echoes export summary JSON to stdout while `--format csv` prints human text; non-export `--format csv` falls back to human text).
- **Deferred phases:** Phase 4 (agent adapters / VS Code integration), Phase 5 (dashboard / historical analytics), Phase 6 (full paired benchmark programme).
