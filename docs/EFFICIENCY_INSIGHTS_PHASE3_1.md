# Engram Efficiency Insights — Phase 3.1: Independent Accounting & CLI Acceptance Audit

- **Branch:** `feat/efficiency-insights-phase3-1`
- **Base (Phase 3):** `9570cb7770550fffca753e69ed01e1562624abd8`
- **Scope:** Independent audit, deterministic oracle verification, targeted accounting/CLI/export/trust-boundary remediation, and read-only re-review. No Phase 4+ features, no PR, no merge to `main`, no release/tag changes, no new dependencies (`Cargo.toml` and `Cargo.lock` diff = 0 lines).
- **Spend / Network:** $0.00; zero external API calls, model downloads, or network requests.

## 1. Audit Methodology

Phase 3.1 audited Efficiency Insights Phases 1, 1.1, 2, 2.1, and 3 across six areas (**Audits A–F**):

- **Audit A:** Canonical Engram MCP call definition across raw SQLite, `InsightsStore`, `engram stats`, `engram stats session`, `engram stats export` (JSON & CSV), and `engram stats explain`.
- **Audit B:** Cost rounding math, currency isolation, linked and orphan cost record integrity, provenance flags, duplicate/replay invoice rejection, and adversarial SQL mutations across every read surface (`stats`, `stats session`, `stats export --format json|csv`).
- **Audit C:** Four-level nested span trees, cross-session parents, depth-70 chains (no depth-64 truncation), delimiter-containing `span_id`s (`foo|bar`), zero/NULL durations, rootless pure cycles, and negative/`+Inf` duration rejection.
- **Audit D:** CLI output format contracts, missing-database read-only guarantees, strict rejection of unsupported/conflicting flags, and global vs. subcommand `--since` handling.
- **Audit E:** Counterfactual comparison invariants: cross-repository rejection, reversed and mixed-arm rejection, self-comparison rejection, `NULL`/tampered `revision` and `pair_id` linkage, `model_id` mismatch, unknown session `status`, corrupt `INCOMPATIBLE` rows, negative savings, and `ZERO_DENOMINATOR`.
- **Audit F:** Independent RFC-4180 CSV parsing, 36-column schema alignment (including `billing_amount_trust_boundary`), formula-injection neutralization (including malformed negative strings), multi-cost-per-measurement join integrity, orphan cost rows, secret/path redaction, and deduplicated cross-surface reconciliation.

## 2. Synthetic Dataset

All tests reside in `tests/insights_phase3_1_audit_test.rs` (7 integration tests using isolated temporary directories deleted on drop):

- **Audit A (`ses_a`):** 4 canonical Engram MCP calls (`engram_get_context`, `engram_doctor` error, `<unknown>`, and duplicate-idempotency `engram_why` collapsed to 1 row), 2 non-Engram `mcp_call` spans (`origin='other_mcp'`, `origin=''`), plus `context_build`, `index`, and `guard_validate` spans.
- **Audit B (`ses_b`, `ses_b2`):** USD measurement (`1000` uncached, `500` cache_read, `100` cache_write, `200` output) + EUR measurement (`1000` uncached, `100` output) with structurally bound offline `InvoiceVerificationEvidence` (`3600` EUR micros), plus **23 isolated adversarial SQL mutation cases** (missing/empty/malformed invoice evidence, wrong amount/provider/usage SHA/pricing SHA/currency/measurement ID/session ID, bad pricing JSON, tampered estimate, forged `invoice_verified=1`, injected `provider_reported_cost_micros`, tampered orphan cost/missing reason/non-token evidence/zero without in+out/invoice mismatch, uppercase orphan `usage_sha256`, same-session duplicate invoice, and mixed-case cross-session duplicate invoice).
- **Audit C (`ses_other`, `ses_tree`, `ses_part`):** 4-level tree `A(1,100) -> B(0,60) -> C(1,30) -> D(1,10)` plus `A -> E(1,20)`; non-overhead root `R(0,200) -> Rc(1,25) -> Rgc(1,5)`; cross-session parent `X(1,15)` pointing to `other_root` in `ses_other`; zero-duration `Z(1,0)`; interrupted `I(1,NULL)`; partial-session `P(1,999)`; rootless cycle `cyc1 <-> cyc2`; depth-70 non-overhead chain terminating at `d_70(1,500)`; delimiter collision set `foo|bar(1,11) -> foo_bar_child(1,99)` and `foo(1,22) -> bar(1,77)`; and negative (`-5.0`) / `+Inf` (`9e999`) mutations.
- **Audit D:** Missing-DB read-only matrix, export stdout contract for `--format json|csv` with and without `--json`, and invalid/conflicting flags (`--format csv|xml`, `--json --format text`, `--status bogus`, `--limit 0`, conflicting `--since`, global `--since` on `session <id>`/`compare`/`explain`).
- **Audit E (`sc`, `st`, `s_other_repo`, `s_sa`, `p_stale`, `p_neg`, `p_zero`):** Stale `COMPATIBLE` pair, cross-repo pair, reversed/mixed/self comparisons, `NULL` revision, tampered `pair_id`, `model_id` mismatch, empty/NULL `incompatibility_reasons_json`, negative savings (`-600`), and zero denominator (`ZERO_DENOMINATOR`).
- **Audit F (`ses_f1`, `ses_n1..ses_n5`, `ses_sec`):** Multi-line formula-like Unicode `incomplete_reason` (`" =SUM(A1), \"quoted\"\nline2_λ"`), 2 token rows (`tok_f1` uncosted, `tok_f2` joined to both USD and EUR cost rows), 1 orphan USD cost row (`cst_orphan`), 5 negative-number escaping cases (`-1.2.3`, `-.5`, `-1.`, `-12`, `-12.34`), and 1 session carrying a secret token + raw temp path in `pricing.source`.

## 3. Independent Expected Calculations

Expected values in `tests/insights_phase3_1_audit_test.rs` are computed strictly from fixture constants, hand arithmetic, `oracle_ceil_div_million(tokens, rate_per_million)`, and a standalone RFC-4180 parser (`parse_csv_rfc4180`) — never by calling Engram's reporting or aggregation functions:

- **Audit A MCP count:** `sp_m1 + sp_m2 + sp_m3 + sp_dup_1 = 4` (`error_count = 1`); `sp_other`, `sp_noorig`, `sp_ctx`, `sp_idx`, `sp_grd`, and duplicate `sp_dup_2` excluded.
- **Audit B USD estimate:** `ceil(1000*3e6/1e6) + ceil(500*3e5/1e6) + ceil(100*3.75e6/1e6) + ceil(200*15e6/1e6) = 3000 + 150 + 375 + 3000 = 6525` USD micros (`invoice_verified_total_micros = null`).
- **Audit B EUR estimate / asserted invoice:** `ceil(1000*2.5e6/1e6) + ceil(100*12e6/1e6) = 2500 + 1200 = 3700` EUR micros; asserted invoice = `3600` EUR micros.
- **Audit C effective overhead:** base tree `100 (A) + 25 (Rc) + 15 (X) + 0 (Z) = 140.0 ms`; with depth-70 + delimiter cases `140.0 + 500.0 + 11.0 + 22.0 = 673.0 ms`.
- **Audit F totals:** input tokens = `500 + 300 = 800`; USD cost = `(900 + 450) + 2 * (1500 + 750) = 5850` micros; EUR cost = `750 + 360 = 1110` micros.

## 4. Raw DB Reconciliation Matrix

| Surface | Audit A MCP | Audit B USD / EUR Est. | Audit B EUR Invoice | Audit C Overhead | Audit F In / USD / EUR |
| --- | :---: | :---: | :---: | :---: | :---: |
| Raw SQLite (`insights.db`) | `4` (1 err) | `6525` / `3700` | `3600` | `140.0` / `673.0` ms | `800` / `5850` / `1110` |
| `InsightsStore` API | `4` (1 err) | — | — | `140.0` / `673.0` ms | — |
| `engram stats --format json` | `4` (1 err) | `6525` / `3700` | `3600` | `140.0` / `673.0` ms | `800` / `5850` / `1110` |
| `engram stats session --format json` | `4` | verified & TB set | `3600` (TB set) | `140.0` ms | verified |
| `engram stats export --format json` | `4` | — | — | — | `800` / `5850` / `1110` |
| `engram stats export --format csv` (36 cols) | `4` | — | col 31 TB set | — | `800` (dedup) / `5850` / `1110` |

## 5. Findings & Root Causes Closed

1. **MCP predicate divergence (Phase 3 note):** `store.rs` filtered `origin = 'engram_mcp'` while `report.rs` filtered `span_kind = 'mcp_call'`. **Fix:** Exported canonical `ENGRAM_MCP_CALL_SQL_PREDICATE` (`span_kind = 'mcp_call' AND origin = 'engram_mcp'`) and qualified `sp.span_kind` and `sp.origin` in `build_operation_summary`.
2. **Orphan cost validation bypass (Pass 1 HIGH #1, Pass 2 L1):** `build_stats_summary` previously skipped provenance, bucket, estimate, and `usage_sha256` checks when `measurement_id IS NULL`. **Fix:** Unified `validate_and_project_cost_row` validates provenance flags, `provider_reported_cost_micros.is_none()`, lowercase SHA-256 digests, RFC-3339 `measured_at`, token-eligible `input_usage_evidence_level`, `PricingSnapshot` currency/hash, mandatory `input_cost_micros`/`output_cost_micros` and bucket sum (or non-empty unavailable reason), and bidirectional invoice checks.
3. **Session/export cost validation bypass (Pass 1 HIGH #2):** `build_session_detail_from_conn` skipped cost/invoice validation and silently swallowed bad `pricing_snapshot_json` with `.ok()`. **Fix:** Calls the exact same `validate_and_project_cost_row` and threads shared `seen_invoice_bindings` through `session_detail`, `compare_persisted_sessions`, and `export_stats`.
4. **Recursive CTE depth-64 cap & delimiter collision (Pass 1 MEDIUM #3):** SQLite recursive path CTEs capped depth at 64 and concatenated IDs with `'|'`. **Fix:** Replaced both SQL functions with one arbitrary-depth, cycle-safe, delimiter-free iterative Rust DFS (`compute_effective_overhead_ms`) using `HashMap`/`HashSet<&str>`.
5. **Cross-session invoice replay (Pass 1 MEDIUM #4, Pass 2 L3):** `seen_invoice_bindings` keyed on `session_id` and case-sensitive `invoice_id`/`provider`. **Fix:** Keyed across sessions on `(provider.trim().to_ascii_lowercase(), invoice_id.trim().to_ascii_lowercase(), usage_sha256)`.
6. **Comparison validation gaps (Pass 1 MEDIUM #5, Pass 2 L5):** `compare_persisted_sessions` skipped `NULL` `revision`/`pair_id`, fabricated `repo_revision` from pair metadata, allowed self-comparison and mixed `standalone` arms, defaulted unknown DB status to `Incomplete`, ignored `model_id` mismatch, and dropped invalid `started_at`. **Fix:** All fail closed with explicit `Validation`, `CorruptedDatabase`, or `Incompatible`.
7. **Trust-boundary labeling inconsistency (Pass 1 MEDIUM #6, Pass 2 M1):** CSV lacked `billing_amount_trust_boundary`, `CurrencyCostSummary` lacked an inline trust-boundary field, and orphan invoice rows without provider-verified tokens hid invoice presence in `measurement_coverage`. **Fix:** Added `OFFLINE_INVOICE_TRUST_BOUNDARY`, `StatsSummaryReport.invoice_evidence_trust_boundary`, `CurrencyCostSummary.invoice_evidence_trust_boundary`, `CostRecordSummary.billing_amount_trust_boundary`, `EXTERNALLY_ASSERTED_INVOICE_NO_PROVIDER_TOKENS`, renamed `FULL_PROVIDER_AND_INVOICE` to `PROVIDER_TOKENS_AND_EXTERNALLY_ASSERTED_INVOICE`, expanded CSV export to 36 columns, and updated `format_stats_summary`, `format_session_detail`, and `explain_metrics`.
8. **CLI / overflow / redaction / CSV hygiene (Pass 1 & 2 LOWs):** Rejected unsupported `--format`, conflicting flags, global `--since` on `session <id>`/`compare`/`explain`, conflicting global/subcommand `--since`, and invalid `--status` before `open_readonly`; switched `add_opt_u64` and `dropped_events_total` to `checked_add`; redacted `estimated_unavailable_reason`; tightened `csv_escape_text` for leading whitespace and malformed negative numbers.

## 6. Code Changes

- `src/insights/store.rs`: Added `ENGRAM_MCP_CALL_SQL_PREDICATE` and iterative `compute_effective_overhead_ms`; replaced both recursive CTE functions.
- `src/insights/mod.rs`: Re-exported `ENGRAM_MCP_CALL_SQL_PREDICATE`.
- `src/insights/report.rs`: Added `OFFLINE_INVOICE_TRUST_BOUNDARY`, `is_valid_lower_sha256_hex`, `validate_status_filter`, checked `add_opt_u64`, unified `validate_and_project_cost_row`, trust-boundary fields across summary/currency/cost/CSV (36 cols), strict `compare_persisted_sessions`, qualified `sp.origin`, updated `explain_metrics` and formatters, and redacted `estimated_unavailable_reason`.
- `src/main.rs`: Strict `resolve_insights_stdout_format`, consistent `stats export` stdout contract, and global/conflicting `--since` rejection.
- `tests/insights_phase3_test.rs`: Updated mixed/reversed arm assertion and 36-column CSV count check.
- `tests/insights_phase3_1_audit_test.rs`: New independent-oracle Audit A–F test suite (7 tests).
- `docs/EFFICIENCY_INSIGHTS_PHASE3_1.md`: This report.

*(Historical `docs/EFFICIENCY_INSIGHTS_PHASE3.md` was preserved as-written at Phase 3; its known notes regarding MCP predicate divergence, converse invoice check, direct-parent overhead, and `--format` fallback are superseded by this document.)*

## 7. Verification & Test Coverage

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | **PASS** (`FMT_RC=0`) |
| `cargo clippy --locked --all-targets --all-features -- -D warnings` | **PASS** (`CLIPPY_RC=0`) |
| Full suite (`cargo test --locked -- --skip test_rigorous_30_run_live_stdio_benchmark`) | **PASS** (`97` suites, **`978` passed, `0` failed, `0` ignored, `1` filtered**, `FULL_TEST_RC=0`; exact `+1` suite / `+7` tests vs Phase 3's `96/971`) |
| `cargo build --locked --bin engram` | **PASS** (`BUILD_RC=0`; frozen release binary untouched) |
| Change Guard (`target\debug\engram.exe guard --base 9570cb7770550fffca753e69ed01e1562624abd8`) | **ADVISORY / PASS** (`GUARD_RC=0`, `0` blocking, `493` warnings: `482` pre-existing `.engram/` fixture warnings, `7` `GUARD-CONTRACT-003` for the 6 Phase 3.1 code/test files + pre-existing untracked `package_manifest.json`, `4` `GUARD-CONTRACT-005` stale contract files) |
| `Cargo.toml` / `Cargo.lock` diff | `0` lines |

Selected suite results inside the full run: `empirical_cost_adversarial_test` `8/8`, `empirical_metrics_test` `13/13`, `empirical_live_test` `99/99`, `insights_phase1_test` `18/18`, `insights_phase2_test` `10/10`, `insights_phase2_1_test` `8/8`, `insights_phase3_test` `9/9`, `insights_phase3_1_audit_test` `7/7`.

## 8. CLI Behavior Summary

- Read-only commands never create `.engram/` or `insights.db`.
- `engram stats`, `engram stats session`, `engram stats compare`, `engram stats explain`, and `engram insights status` accept text (default) or JSON (`--json` / `--format json`) and reject unsupported formats (e.g., `--format csv|xml`) and conflicting flags (`--json --format text`).
- `engram stats export --format json|csv -o <path>` emits human `Exported ...` text on stdout by default, or pure JSON `ExportResult` when `--json` is passed.
- Invalid `--status` fails before opening the database. Global `--since` is rejected on `stats session <id>`, `stats compare`, and `stats explain`; conflicting global vs. subcommand `--since` is rejected on `stats session --list` and `stats export`.
- CSV schema v`1.0.0` emits **36 columns** (`billing_amount_trust_boundary` at column 31 immediately after `provider_billed_cost_micros`).

## 9. Accounting Formulas & All 5 Duration Definitions

- **Input tokens saved:** `baseline_total_input_tokens - engram_total_input_tokens` (negative values indicate overhead).
- **Savings percentage:** `100 * (baseline - engram) / baseline`; `UNAVAILABLE (ZERO_DENOMINATOR)` when `baseline == 0`.
- **Estimated cost (micro-dollars):** `sum(ceil(bucket_tokens * rate_micros_per_million / 1_000_000))`; strictly labeled `is_estimate = true, invoice_verified = false`.
- **Engram MCP calls:** `COUNT(insights_spans WHERE span_kind = 'mcp_call' AND origin = 'engram_mcp' AND session.status = 'completed')`.
- **Five duration definitions:**
  1. `e2e_duration_ms`: Wall-clock session duration supplied at session finalization.
  2. `duration_ms` (span): Inclusive duration of one recorded span (not exclusive self-time; exclusive duration is not stored separately).
  3. `effective_engram_overhead_ms`: Sum of inclusive `duration_ms` for `is_engram_overhead = 1` spans having no overhead ancestor at any depth in the same session (rootless pure cycles terminate cleanly and are excluded; cross-session parents are treated as in-session roots; negative/`NaN`/`±Inf` fail closed).
  4. Operation summary `total/mean/p50/p95_duration_ms`: Aggregated per-`span_kind` inclusive span durations across completed sessions.
  5. `dropped_events_count` / interrupted spans (`duration_ms = NULL`): Excluded from duration sums rather than coerced to `0`.

## 10. Invoice Trust Boundaries

Engram ships **no** built-in always-true `InvoiceAuthorityVerifier`. When `provider_billed_cost_micros` and `invoice_evidence_json` are read from `.engram/insights.db` offline, Engram performs **structural validation only** (bidirectional presence, non-empty JSON, `InvoiceVerificationEvidence::validate()`, lowercase 64-hex `document_sha256`, matching `provider`, amount, `usage_sha256`, `pricing_sha256`, and cross-session normalized duplicate rejection). Offline reads **cannot** authenticate external billing authorities or cryptographic issuer signatures. All offline surfaces explicitly carry `EXTERNALLY_ASSERTED_STRUCTURALLY_VALIDATED_OFFLINE` (or `"NONE"` / empty CSV cell when absent).

## 11. Remaining Limitations

- **No provider/agent telemetry yet (Phase 4+):** `PROVIDER_VERIFIED` tokens, conversation turns, logical model requests, network retries, model round trips, and external agent tool calls are unavailable from local Engram MCP hooks alone.
- **No `currency` field on `InvoiceVerificationEvidence`:** Relies on `pricing_sha256` binding to `PricingSnapshot.currency`.
- **Lowercase `document_sha256` strictness (`L4`):** `report.rs` intentionally enforces lowercase 64-hex `document_sha256` (stricter than `schema.rs` doc/validator allowing uppercase).
- **CSV line endings & repeated token columns:** Export uses LF line endings; when multiple cost records join to the same `measurement_id`, token columns repeat across joined rows (consumers summing tokens must deduplicate on `(session_id, usage_sha256)`).
- **Pre-existing low hygiene residuals (`L5`):** Token-only rows in `build_session_detail_from_conn` and non-overhead span `duration_ms` in `build_operation_summary` are not re-validated on read; `incomplete_reason`/`runtime_id`/`revision`/`tool_name` are not re-redacted on read; `store.rs::session_effective_overhead_ms` returns `0.0` rather than `Option<f64>`.
- **Pagination-scoped duplicate check in `export_stats`:** Duplicate invoice detection operates across all sessions returned within the requested export page.
- **Rootless pure cycles:** Excluded from `effective_engram_overhead_ms` rather than raising `CorruptedDatabase` (documented in `explain_metrics`).

## 12. Independent Review Result

- **Pass 1 (`a5fafee7-65be-44b9-8701-84036b403762`):** **`FAIL`** (`2 HIGH`, `4 MEDIUM`, `4 LOW`). All findings fixed before Pass 2.
- **Pass 2 (`7de0aea3-0d46-4f8c-b0e3-74a0886329eb`):** **`PASS_WITH_NOTES`** (`0 CRITICAL`, `0 HIGH`, `1 MEDIUM` (`M1`), `7 LOW`). `M1` plus `L1`, `L2`, `L3`, `L5` (delta items), and `L6` fixed immediately.
- **Pass 2 Delta Verification (`7de0aea3-0d46-4f8c-b0e3-74a0886329eb`):** **`PASS`** (**`0 CRITICAL`, `0 HIGH`, `0 MEDIUM`**, `3 LOW` non-blocking/intentional residuals: `L4`, residual pre-existing `L5` notes, `L7` unstaged unrelated files).

## Protected-File Integrity

All 4 protected files exact SHA-256 `MATCH`:
- `docs/TESTING_AND_VALIDATION.md`: `A76CA06D097E7F357410CD76D6789692EA64D3FDEA3DF32D397C1FB3F5B6D2D9` (`MATCH`)
- `docs/phases/phase_8_1_1_2_raw_results.json`: `83087E46C4950924F3FB8DBB64D5F49EC3B15FA9EEFD7C8C394C5D0AF99259EA` (`MATCH`)
- `package_manifest.json`: `5BECDDAF2BE1EC03F07C7230E60009D8BEE7E1C48333780239623ACFB1F54C87` (`MATCH`)
- `target/release/engram.exe`: `C3CFD92082B94C20954EA936AAC40AF1A7C087061F513D380429BB4C08DDF7A7` (`MATCH`)

All `11/11` `tests/**/.engram/` directories remain intact and unstaged.
