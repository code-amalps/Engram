# Engram Efficiency Insights — Phase 1 Technical Contract

**Status:** Phase 1 implemented locally on branch `feat/efficiency-insights-phase1` (uncommitted; Phase 2–6 not started).  
**Scope:** Pure data contracts, provider usage normalizers, integer micro-dollar cost accounting, counterfactual comparability checks, and verified fixes to `empirical_live` cache-write and Anthropic normalization defects.  
**Dependencies added:** None.

## Modules (`src/insights/`)

| Module | Responsibility |
|---|---|
| `src/insights/evidence.rs` | `EvidenceLevel` (`PROVIDER_VERIFIED`, `RUNTIME_MEASURED`, `LOCALLY_TOKENIZED`, `COUNTERFACTUAL_BENCHMARK`), `UnavailableReason`, `MeasurementSource`, `MetricValue<T>`, `MetricRecord<T>`, `RatioMetric`. Enforces `validate_for_level()` on both `MetricRecord` and `RatioMetric` and blocks cross-level coercion via `try_require_evidence()`. |
| `src/insights/schema.rs` | `CanonicalTokenUsage`, `normalize_anthropic_usage` (rejects explicit JSON `null`), `normalize_openai_usage`, `RequestLifecycleCounts`, `ToolCallCounts`, `ContextTokenBreakdown`, `PricingSnapshot` (ISO `YYYY-MM-DD`), `CostBreakdown`, `CacheRateFallbackPolicy`. |
| `src/insights/accounting.rs` | `calculate_token_cost_ceil` (`u128` intermediate, checked `u64` `MicroDollars`), `calculate_cost_breakdown` (enforces provider/model match, prevents residual token drops, handles known cache subsets cleanly), `calculate_token_savings`, `calculate_reduction_ratio`, `calculate_estimated_cost_savings` (enforces matching pricing snapshots). |
| `src/insights/comparison.rs` | `ComparisonDescriptor`, `SessionSnapshot`, `CounterfactualPair`, `IncompatibilityReason`, `ValidPairEvaluation`, `PairEvaluationResult::Valid(Box<...>)` (separates input-only vs total-billed savings), `to_matched_pair_input()` (uses total billed `input + output` and requires `PROVIDER_VERIFIED`). |
| `src/insights/mod.rs` | Re-exports and Phase 1 boundary documentation. |

## Provider Normalization Rules

- **Anthropic (`normalize_anthropic_usage` and `empirical_live::anthropic::from_anthropic_response`):**
  `input_tokens`, `cache_read_input_tokens`, and `cache_creation_input_tokens` are **disjoint** input buckets.
  Omitted cache fields remain `None` in `CanonicalTokenUsage`; `derived_total_input_tokens = input_tokens + cache_read + cache_write` when `input_tokens` is present (checked against overflow).
- **OpenAI (`normalize_openai_usage`):**
  `prompt_tokens` **includes** `prompt_tokens_details.cached_tokens`. `cached_tokens <= prompt_tokens` is enforced.
  When both `prompt_tokens` and `cached_tokens` are present, `uncached_input_tokens = prompt_tokens - cached_tokens` and `derived_total_input_tokens = prompt_tokens`.
  When `cached_tokens` is absent, `uncached_input_tokens` and `derived_total_input_tokens` remain `None` while `provider_reported_total_input_tokens` preserves `prompt_tokens`.

## Verified Defects Fixed in Existing Code

1. **`src/empirical_live/anthropic.rs` (`from_anthropic_response`):** Previously omitted `cache_creation_input_tokens` from `prompt_tokens` and `total_tokens`. Fixed to sum all three disjoint Anthropic input buckets with checked arithmetic.
2. **`src/empirical_live/schema.rs` (`TokenUsage::validate`):** Previously verified only `cached_input_tokens <= prompt_tokens`, allowing `cached_input_tokens + cache_write_tokens > prompt_tokens`. Fixed to enforce checked sum `<= prompt_tokens`.
3. **`src/empirical_live/budget.rs` (`ModelPricing` & `BudgetGuard::reconcile_turn`):** Previously lacked `cache_write_tokens` billing in `calculate_actual_cost()` and `reconcile_turn()`. Added backwards-compatible `calculate_actual_cost_with_cache_write()` (existing 3-arg `calculate_actual_cost` delegates with `None`) and updated `reconcile_turn()` to pass `usage.cache_write_tokens`.
4. **Dual `TokenUsage` structs:** Preserved `src/empirical.rs::TokenUsage` and `src/empirical_live::schema::TokenUsage` for API compatibility; added lossless non-fabricating adapters `CanonicalTokenUsage::from_legacy_empirical_usage()` and `from_empirical_live_usage()`.

## Semantic Distinctions

- `conversation_turns` != `logical_model_requests` != `network_attempts` != `model_round_trips` (`retries = network_attempts - logical_model_requests`).
- `total_agent_tool_calls` returns `Unavailable(UnsupportedMetric)` unless `host_instrumented == true` and all three disjoint counts (`engram_mcp_calls`, `other_mcp_calls`, `non_mcp_tool_calls`) are present.
- `excluded_context_tokens` is diagnostic only and never enters `net_tokens_saved`.
- `estimated_total_cost` never populates `provider_reported_cost` or `provider_billed_cost`.
- Default `CacheRateFallbackPolicy::RequireExplicitRate` returns `Unavailable(MissingPricingRate)` when a nonzero cache bucket lacks an explicit rate.

## Non-Goals / Deferred

No SQLite persistence (Phase 2), no `engram stats` CLI or exports (Phase 3), no agent/editor adapters (Phase 4), no dashboards/trends (Phase 5), and no paired benchmark run (Phase 6).
