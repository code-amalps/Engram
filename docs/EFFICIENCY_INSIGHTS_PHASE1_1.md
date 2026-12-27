# Engram Efficiency Insights — Phase 1.1 Accounting Integrity Corrections

**Status:** Complete, verified, and **uncommitted** on branch `feat/efficiency-insights-phase1` (no commit, push, merge, tag, release, or Phase 2 work performed).  
**Fresh Independent Review Verdict:** **`PASS_WITH_NOTES`** (0 `HIGH` findings; review findings #1, #2, #3, and #5 `CLOSED`).

---

## 1. Baseline and Branch Identity

- **Repository:** `C:\Users\Amal P S\OneDrive\Projects\Engram` (`code-amalps/Engram`)
- **Branch:** `feat/efficiency-insights-phase1` (uncommitted)
- **HEAD / `main` / `origin/main`:** `c5c630be4e1bcf1fd63aa9672a64788a1344650d` (`v1.6.2` merged, untagged and unpublished)

## 2. Exact Files Changed and Diff Statistics

### Modified tracked files (cumulative Phase 1 + 1.1 vs `c5c630b`, `5` files, `+109 / -65`)
- `src/lib.rs` (`+1`) — exposes `pub mod insights;`
- `src/empirical_live/anthropic.rs` (`43` changed lines)
- `src/empirical_live/budget.rs` (`87` changed lines)
- `src/empirical_live/schema.rs` (`26` changed lines)
- `tests/empirical_live_test.rs` (`17` changed lines)

*(Phase 1.1 made zero additional edits to tracked files outside `src/insights/` and `tests/insights_phase1_test.rs`.)*

### New untracked files (`src/insights/`, tests, and Phase 1/1.1 docs)
| File | Total Lines (after Phase 1.1) | Phase 1 Baseline Lines | Delta |
|---|---:|---:|---:|
| `src/insights/mod.rs` | `38` | `36` | `+2` |
| `src/insights/evidence.rs` | `599` | `542` | `+57` |
| `src/insights/schema.rs` | `1,312` | `908` | `+404` |
| `src/insights/accounting.rs` | `686` | `649` | `+37` |
| `src/insights/comparison.rs` | `483` | `413` | `+70` |
| `tests/insights_phase1_test.rs` | `1,735` | `1,232` | `+503` |
| `docs/EFFICIENCY_INSIGHTS_PHASE1.md` | `44` | `44` | `0` |
| `docs/EFFICIENCY_INSIGHTS_PHASE1_1.md` | *(this report)* | — | new |

*(Pre-existing user-owned dirty/untracked files `docs/TESTING_AND_VALIDATION.md`, `docs/phases/phase_8_1_1_2_raw_results.json`, `package_manifest.json`, and 11 `tests/**/.engram/` directories were left untouched.)*

## 3. Root Cause and Resolution for Each of the Three Issues

### Issue 1 — Manually constructed invalid `CanonicalTokenUsage`
- **Root cause:** `CanonicalTokenUsage::validate()` checked exact bucket equality only when all three of `(uncached, cache_read, cache_write)` were `Some`, and used `<=` for partial sums against `derived_total_input_tokens`, allowing manually constructed `{ uncached: Some(100), cache_read: None, cache_write: None, provider_reported_total_input_tokens: None, derived_total_input_tokens: Some(500) }` as well as `derived_total_input_tokens: Some(d)` when `uncached_input_tokens` was `None`. `LocallyTokenized` also accepted provider-only fields (`provider_reported_total_input_tokens`, `provider_reported_total_tokens`, `response_id`, cache buckets, and `raw_usage_metadata`).
- **Resolution (`src/insights/schema.rs`):**
  - Enforced that `derived_total_input_tokens` requires `uncached_input_tokens.is_some()` and **exact equality** `derived == uncached + cache_read.unwrap_or(0) + cache_write.unwrap_or(0)` (checked against overflow).
  - Kept partial-bucket upper-bound checks (`partial_sum <= reported`) for legitimate provider-reported totals where buckets are omitted, without fabricating missing values as `0`.
  - Tightened `LocallyTokenized` to reject `provider_reported_total_input_tokens`, `provider_reported_total_tokens`, `response_id`, `cache_read_input_tokens`, `cache_write_input_tokens`, `raw_usage_metadata`, and blank `provider`/`model_id`.
  - Added `CanonicalTokenUsage::from_json_validated()`.

### Issue 2 — Separating provider-verified usage from estimated cost evidence
- **Root cause:** `CostBreakdown::estimated_total_cost` previously reused `MetricRecord<MicroDollars>` and inherited `EvidenceLevel::ProviderVerified` whenever the input tokens came from a provider response, forcing machine consumers to parse prose limitations to discover the dollar figure was a pricing-table estimate. `MeasurementSource::provider_response` accepted an arbitrary `invoice_verified: bool`, and `validate_for_level(ProviderVerified)` used a case-sensitive `"pricing_estimate"` blocklist instead of an allowlist.
- **Resolution (`src/insights/evidence.rs`, `src/insights/schema.rs`, `src/insights/accounting.rs`):**
  - Kept `EvidenceLevel` strictly at its 4 canonical variants (no 5th variant added).
  - Introduced orthogonal machine-readable `CostEvidenceKind` (`PRICING_TABLE_ESTIMATE`, `PROVIDER_REPORTED_AMOUNT`, `INVOICE_VERIFIED`), `EstimatedCostRecord` (`value`, `cost_evidence`, `is_estimate`, `invoice_verified`, `input_usage_evidence_level`, `source`, `measured_at`, `limitations`), and `InvoiceVerificationEvidence` (`provider`, `invoice_id`, ordered calendar-valid `YYYY-MM-DD` billing period, 64-hex `document_sha256`, `verified_at`).
  - `calculate_cost_breakdown()` always sets `cost_evidence = PRICING_TABLE_ESTIMATE`, `is_estimate = true`, `invoice_verified = false`, while keeping the token input tier separately in `input_usage_evidence_level`.
  - `MeasurementSource::provider_response()` always sets `invoice_verified: false`; added `MeasurementSource::invoice_verified_billing()`, `InvoiceAuthorityVerifier`, and `CostBreakdown::attach_invoice_verified_cost(..., verifier)`. `InvoiceVerificationEvidence` now binds `usage_sha256`, `pricing_sha256`, `billed_amount_micros`, and `authority_source`, and Engram ships no built-in always-true verifier so callers cannot manufacture invoice verification merely by constructing an evidence struct.
  - `MeasurementSource::validate_for_level(ProviderVerified)` now enforces a strict allowlist: `kind == "invoice_verified_billing"` + non-empty `response_id` when `invoice_verified == true`; `kind == "provider_response"` when `invoice_verified == false`. Non-`ProviderVerified` levels always reject `invoice_verified == true`.
  - `CostBreakdown::validate_against()` verifies `provider_billed_cost` cannot be available without valid matching `invoice_evidence` (matching `provider`, `model_id`, `invoice_id`, and `verified_at`), and `provider_reported_cost` requires `kind == "provider_response"` and `invoice_verified == false`.

### Issue 3 — Strengthening `CounterfactualPair` cost provenance
- **Root cause:** `CounterfactualPair` checked `pricing_snapshot` equality between control and treatment, but trusted callers to attach each `CostBreakdown` to the right `SessionSnapshot.token_usage` without cryptographic binding, recalculation, or descriptor-vs-pricing cross-checks (including for `LocallyTokenized` sessions where `token_usage.{provider, model_id}` are `None`).
- **Resolution (`src/insights/schema.rs`, `src/insights/accounting.rs`, `src/insights/comparison.rs`):**
  - Added domain-separated deterministic digests `canonical_usage_sha256()` and `canonical_pricing_sha256()` using existing `sha2 = "0.10"`.
  - Embedded `usage_sha256`, `pricing_sha256`, and `invoice_evidence` on `CostBreakdown`.
  - Added `CostBreakdown::validate_against(&usage)` verifying usage/pricing validation, provider/model alignment, both SHA-256 digests, full deterministic recalculation of all cost buckets and `estimated_total_cost.{value, source}`, `CostEvidenceKind` flags, and invoice rules.
  - Added `CostBreakdown::from_json_validated()`, `CounterfactualPair::from_json_validated()`, and validated constructor `SessionSnapshot::new_with_pricing()`.
  - Updated `CounterfactualPair::check_compatibility()` to run `cost.validate_against(&s.token_usage)` on both sides, compare `pricing_sha256`, and cross-check `cost.pricing_snapshot.{provider, model_id}` against `s.descriptor.{provider, model_id}`.
  - Updated `CounterfactualPair::evaluate()` to validate `token_usage` and `lifecycle` even before early-returning `Incomplete`.
  - Tightened `calculate_estimated_cost_savings()` to require present matching `pricing_snapshot` + `pricing_sha256`, matching `input_usage_evidence_level`, and `!source.invoice_verified`.
  - Upgraded `is_valid_iso_date()` to validate real calendar dates including leap years and reject `year == 0`.
  - Corrected residual-input limitation wording in `src/insights/accounting.rs` (removed inaccurate `"conservatively"` phrasing when cache-write rates exceed uncached input rates).

## 4. Before / After Examples

1. **Manually constructed contradictory `CanonicalTokenUsage`:**
   - `{ uncached: Some(100), cache_read: None, cache_write: None, reported: None, derived: Some(500) }`
   - **Before:** Passed `validate()` and `calculate_cost_breakdown()`.
   - **After:** Rejected with `Err(InsightsError::InvalidTokenTelemetry(...))`; `calculate_cost_breakdown()` returns `Unavailable(InvalidTokenTelemetry)`.
2. **Estimated cost over `PROVIDER_VERIFIED` tokens (`1,000` in / `100` out, Claude 3.7 Sonnet):**
   - **Before:** `estimated_total_cost` carried `evidence_level: "PROVIDER_VERIFIED"` (distinguishable from billed cost only via prose).
   - **After:** Serializes directly as `{"value": ..., "cost_evidence": "PRICING_TABLE_ESTIMATE", "is_estimate": true, "invoice_verified": false, "input_usage_evidence_level": "PROVIDER_VERIFIED", ...}` with no misleading `evidence_level` field; `estimated_total_cost.source.validate_for_level(ProviderVerified)` fails.
3. **Reused or tampered `CostBreakdown` inside `CounterfactualPair`:**
   - Control's `CostBreakdown` attached to treatment (`1,000` in vs `600` in), or JSON edited to set `estimated_total_cost.value.value = 1` with unchanged hashes.
   - **Before:** Silently accepted by `check_compatibility()` and `evaluate()`.
   - **After:** Rejected with `IncompatibilityReason::CostProvenanceMismatch` via both `check_compatibility()` and `CounterfactualPair::from_json_validated()`.

## 5. New Adversarial Tests and Results

Added `3` comprehensive adversarial test functions to `tests/insights_phase1_test.rs` (`15` → `18` tests):
- `test_phase1_1_manual_canonical_token_usage_invariants` — **PASS** (`derived > uncached`, `derived < uncached`, `derived` without `uncached`, omitted cache fields with `derived == uncached`, explicit zeros vs `None`, `LocallyTokenized` leaking provider fields).
- `test_phase1_1_estimated_cost_evidence_and_invoice_verification` — **PASS** (machine-readable JSON check, `LocallyTokenized` estimate input level, valid `InvoiceVerificationEvidence` attachment, rejection of bad SHA-256 / reversed dates / wrong currency / wrong provider / forged `invoice_verified` / missing `invoice_evidence` / `pricing_estimate` promoted to `ProviderVerified`).
- `test_phase1_1_counterfactual_cost_provenance_and_serde_tamper` — **PASS** (valid JSON round-trip, reused cost record, stripped `usage_sha256` & `pricing_sha256`, tampered JSON dollar amounts with valid hashes, mismatched pricing snapshot, case-variant `PRICING_ESTIMATE:...` kind, tampered `estimated_total_cost.source`, `LocallyTokenized` descriptor-vs-pricing mismatch, stripped `None` snapshots in direct `calculate_estimated_cost_savings()`, `CanonicalTokenUsage::from_json_validated()`).

## 6. Formatting, Clippy, Focused-Test, and Full-Suite Results

- `cargo fmt --all -- --check`: **`FMT_RC=0`**
- `cargo clippy --locked --all-targets --all-features -- -D warnings`: **`CLIPPY_RC=0`**
- Focused suites (within final run `task-99407`):
  - `tests/insights_phase1_test.rs`: **`18 passed; 0 failed`** (`0.01s`)
  - `tests/empirical_live_test.rs`: **`99 passed; 0 failed`** (`180.56s`)
  - `tests/empirical_cost_adversarial_test.rs`: **`8 passed; 0 failed`** (`0.01s`)
  - `tests/empirical_metrics_test.rs`: **`13 passed; 0 failed`** (`0.00s`)
- Full suite (`cargo test --locked -- --skip test_rigorous_30_run_live_stdio_benchmark`): **`FULL_TEST_RC=0`**
  - **`93` suites, `944` passed, `0` failed, `0` ignored, `1` filtered**
  - Comparison vs Phase 1 baseline (`93` suites, `941` passed, `0` failed, `0` ignored, `1` filtered): exact **`+3` passed** (`+3` new adversarial test functions listed in Section 5; zero tests removed, skipped, or weakened).

## 7. Independent Reviewer Verdict and Findings

A **fresh, read-only `research` subagent** (`c47f6297-8f10-412c-bea1-d3c02766230e`, independent of the Phase 1 reviewer) audited all Phase 1.1 files across all 7 requested areas:
- Initial pass: **`PASS_WITH_NOTES`** (`0` `HIGH`, `4` `MEDIUM`, `4` `LOW`).
- After closing Findings #1, #2, #3, #5, plus key parts of #4, #6, and #8, verification pass returned **`PASS_WITH_NOTES`**:
  - `#1` (`ProviderVerified` allowlist): **`CLOSED`**
  - `#2` (`validate_against` pricing/source + `LocallyTokenized` descriptor-vs-pricing): **`CLOSED`**
  - `#3` (`calculate_estimated_cost_savings` non-`None` snapshots/hashes & evidence parity): **`CLOSED`**
  - `#4` (`from_json_validated` boundary helpers + `evaluate()` pre-`Incomplete` validation): **`PARTIAL`** (`CanonicalTokenUsage`, `CostBreakdown`, and `CounterfactualPair` have `from_json_validated`; remaining structs still derive `Deserialize` directly; Test #9 hits `MissingProvenanceField` before `derived != partial_sum`)
  - `#5` (`LocallyTokenized` rejecting cache buckets / `raw_usage_metadata` / blank `provider`/`model_id`): **`CLOSED`**
  - `#6` (residual pricing limitation wording & non-Anthropic `None`-cache-to-`0` assumption): **`PARTIAL`** (wording fixed)
  - `#7` (`ValidPairEvaluation::estimated_cost_savings_micros` structured estimate fields): **`OPEN`** (`LOW`)
  - `#8` (minor nits: calendar-accurate `is_valid_iso_date` + `provider_billed_cost` `model_id`/`measured_at` fixed; remaining minor nits listed below): **`PARTIAL`**

## 8. Public API and Serialization Compatibility Assessment

- Existing `src/empirical.rs`, `src/empirical_live/*`, and 3-arg `ModelPricing::calculate_actual_cost` signatures remain compatible.
- Within the uncommitted `engram::insights` module (no external callers yet):
  - `CostBreakdown::estimated_total_cost` changed from `MetricRecord<MicroDollars>` to `EstimatedCostRecord` (adds `cost_evidence`, `is_estimate`, `invoice_verified`, `input_usage_evidence_level`; removes ambiguous `evidence_level`).
  - `CostBreakdown` gained optional `#[serde(default)]` fields `usage_sha256`, `pricing_sha256`, and `invoice_evidence`.
  - `MeasurementSource::provider_response` removed its `invoice_verified: bool` parameter (always `false`; use `MeasurementSource::invoice_verified_billing()` instead).
  - `IncompatibilityReason` added `CostProvenanceMismatch`.
  - `InsightsError` added `CostProvenanceMismatch(String)`.
- All changes are confined to the uncommitted `feat/efficiency-insights-phase1` branch.

## 9. Protected-File Hashes and `.engram/` Preservation

| Artifact | Status | SHA-256 |
|---|---|---|
| `docs/TESTING_AND_VALIDATION.md` | **MATCH** | `A76CA06D097E7F357410CD76D6789692EA64D3FDEA3DF32D397C1FB3F5B6D2D9` |
| `docs/phases/phase_8_1_1_2_raw_results.json` | **MATCH** | `83087E46C4950924F3FB8DBB64D5F49EC3B15FA9EEFD7C8C394C5D0AF99259EA` |
| `package_manifest.json` | **MATCH** | `5BECDDAF2BE1EC03F07C7230E60009D8BEE7E1C48333780239623ACFB1F54C87` |
| `target/release/engram.exe` | **MATCH** | `C3CFD92082B94C20954EA936AAC40AF1A7C087061F513D380429BB4C08DDF7A7` |

- `tests/**/.engram/` directories: **`11/11` preserved**.

## 10. Dependency and Spend Confirmation

- `git diff -- Cargo.toml Cargo.lock`: **empty** (**zero** dependencies added or changed; reused existing `sha2 = "0.10"`).
- Spend: **`$0.00`**. Zero paid API calls, external inference, model downloads, or network telemetry.
- No other project (`AMstraLift` etc.) was touched.

## 11. Remaining Limitations

### Accepted (non-blocking for Phase 1.1)
- Non-Anthropic `None`-cache-to-`0` handling when `uncached = Some(u)` and `reported = None` (bucket fields remain `Unavailable` with prose limitations).
- `normalize_openai_usage` / `from_anthropic_response` map explicit JSON `null` to `None`, while `normalize_anthropic_usage` rejects explicit JSON `null` (none coerces `null` to `0`).
- Direct `calculate_estimated_cost_savings` callers outside `CounterfactualPair` do not recompute hashes or check `usage_sha256.is_some()`.
- `SessionSnapshot::new_with_pricing` returns `Ok` containing an `unavailable_breakdown` if `pricing` is invalid or mismatched (caught by `CounterfactualPair::check_compatibility`).
- `MeasurementSource::invoice_verified_billing` accepts `model_id: Option<String>` (rejected indirectly by `validate_for_level(ProviderVerified)` if `None`).
- `docs/EFFICIENCY_INSIGHTS_PHASE1.md` remains the historical Phase 1 snapshot; this document records Phase 1.1.

### Deferred to Phase 2+ (not blocking contracts)
- Adding `from_json_validated` (or `#[serde(try_from = ...)]`) on remaining externally ingested structs (`PricingSnapshot`, `InvoiceVerificationEvidence`, `RequestLifecycleCounts`, `MetricRecord`, `RatioMetric`, `SessionSnapshot`).
- Structured estimate flags on `ValidPairEvaluation::estimated_cost_savings_micros` (currently `MetricRecord<i128>` with prose limitation).
- Tightening Test #9 to include `provider`/`model_id` so it asserts `InvalidTokenTelemetry` specifically rather than `MissingProvenanceField | InvalidTokenTelemetry`.
- Returning `Err` instead of `Unavailable` for invalid `source` in `calculate_estimated_cost_savings()`.
- Anthropic 5m vs 1h `cache_creation` sub-tiers and `orchestrator.rs` `total_cache_write_tokens` tracking.

## 12. Git Status Confirmation

- **Branch:** `feat/efficiency-insights-phase1`
- **`HEAD` == `main` == `origin/main`:** `c5c630be4e1bcf1fd63aa9672a64788a1344650d`
- **No commit, no push, no merge, no tag, no release, and no Phase 2 work occurred.**
- Tracked modified files: `src/empirical_live/{anthropic,budget,schema}.rs`, `src/lib.rs`, `tests/empirical_live_test.rs` (plus pre-existing `docs/TESTING_AND_VALIDATION.md`, `docs/phases/phase_8_1_1_2_raw_results.json`).
- Untracked files: `src/insights/`, `tests/insights_phase1_test.rs`, `docs/EFFICIENCY_INSIGHTS_PHASE1.md`, `docs/EFFICIENCY_INSIGHTS_PHASE1_1.md` (plus pre-existing `package_manifest.json` and 11 `tests/**/.engram/` directories).
