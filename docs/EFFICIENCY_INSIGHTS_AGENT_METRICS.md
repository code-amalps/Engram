# Engram Efficiency Insights — Agent Telemetry Schema & Metrics (Phase 4 / 4.1 / 5.1)

## 1. Canonical Event Schema (`v1.0.0`)

`AgentTelemetryEvent` (`src/insights/agent.rs`) defines nine distinct event types:

1. `MODEL_REQUEST`
2. `MODEL_RESPONSE`
3. `MODEL_ERROR`
4. `MODEL_RETRY`
5. `AGENT_TOOL_CALL`
6. `AGENT_TOOL_RESULT`
7. `SESSION_START`
8. `SESSION_END`
9. `ENGRAM_OPERATION`

Key invariants:
- `schema_version` must equal `"1.0.0"`.
- `provider` uses `ProviderKind`'s existing `snake_case` serde tag on canonical JSONL (`"anthropic"`, `"open_ai"`, or `{"other": "<name>"}`).
- `deny_unknown_fields` rejects `prompt`, `completion`, `source_code`, `env`, `headers`, `api_key`, and any undeclared keys.
- All optional measurements stay `None` (`null` in JSON, empty cell in CSV) when unexposed; `None` is never converted to `0`.
- `input_tokens` represents **uncached** input tokens; `cached_input_tokens`, `cache_write_input_tokens`, and `cached_output_tokens` stay separate.
- `cached_output_tokens` requires `output_tokens` to be present and `cached_output_tokens <= output_tokens`.
- `retry_number >= 1` is required on `MODEL_RETRY` and disallowed on all other event types.
- `token`/`cost` fields are allowed only on `MODEL_RESPONSE` and `SESSION_END`.
- `cost_micros` and ISO-4217 `currency` must be supplied together as integer micro-currency units.
- `PROVIDER_VERIFIED` costs require `provider`, explicit `cost_is_estimate = false`, and reject any `cost_trust_boundary` (cannot claim an invoice trust boundary).
- `SESSION_END` rejects `session_status: "active"`; omitted `session_status` (`None`) normalizes identically to `"completed"` in both `store.rs` and `agent_report.rs` conflict checks (while same-`event_id` replay validation still requires exact field equality).
- `idempotency_key` defaults to SHA-256(`"engram-agent-event-v1\0" + source_adapter + "\0" + session_id + "\0" + event_id`).
- `duration_ms` must be finite and `>= 0.0`.
- Per-line size ceiling: `65,536` bytes (`MAX_AGENT_EVENT_BYTES`).

## 2. Evidence & Trust Levels

| Level | Meaning | Cost Rules |
| --- | --- | --- |
| `PROVIDER_VERIFIED` | Directly reported by an authoritative provider response | Requires `provider` (and `model` on `MODEL_RESPONSE` for tokens). Requires explicit `cost_is_estimate = false`. Does **not** imply invoice verification. |
| `RUNTIME_MEASURED` | Directly observed by an instrumented runtime or host adapter | Host-reported costs (e.g., Claude Code `total_cost_usd`) must set `cost_is_estimate = true` and cannot claim an invoice trust boundary. |
| `LOCALLY_TOKENIZED` | Computed by a local tokenizer or byte-ratio estimator | Never summed with `PROVIDER_VERIFIED` tokens. Costs must set `cost_is_estimate = true`. |
| `COUNTERFACTUAL_BENCHMARK` | Derived from a matched baseline-vs-treatment comparison | Permitted on summary comparisons only, never raw request events. |
| `EXTERNALLY_ASSERTED_STRUCTURALLY_VALIDATED_OFFLINE` | Externally asserted billing/invoice record structurally checked offline | Requires `provider`, explicit `cost_is_estimate = false`, and exact `cost_trust_boundary`. Offline reads cannot authenticate external billing authorities. |

## 3. Semantic Separation (Never Conflated)

- **Conversation turns** != **logical model requests** (`model_requests`) != **retries** (`model_retries`) != **model round trips** (`model_round_trips`).
- **Total agent tool calls** (`total_agent_tool_calls`) != **Engram MCP calls** (`engram_mcp_calls`) != **other MCP calls** (`other_mcp_calls`) != **non-MCP tool calls** (`non_mcp_tool_calls`).
- Host-reported `engram_mcp_calls` is shown side-by-side with Engram's server-side `engram_mcp_server_recorded_calls` (`insights_spans` using canonical `span_kind = 'mcp_call' AND origin = 'engram_mcp'`).
- `total_agent_tool_calls` is `UNAVAILABLE` (`None`) whenever no tool calls were observed or any call lacks a classified `tool_origin`.
- `model_round_trips` is `UNAVAILABLE` (`None`) whenever no explicit `MODEL_REQUEST` events exist, any `MODEL_REQUEST` lacks a `request_id`, or any `MODEL_REQUEST` lacks a response/error.
- Per-response `MODEL_RESPONSE` costs are deduplicated per `(session_id, request_id)` and split into three trust-tier maps: `estimated_costs_by_currency`, `provider_reported_costs_by_currency`, and `externally_asserted_costs_by_currency`.
- `SESSION_END` summary costs are kept strictly separate from per-response costs and split into three matching trust-tier maps: `session_summary_estimated_costs_by_currency`, `session_summary_provider_reported_costs_by_currency`, and `session_summary_externally_asserted_costs_by_currency`.
- For backwards compatibility, `session_summary_costs_by_currency` remains populated as a currency-keyed legacy summary: when only one trust tier exists for a currency it matches that tier identically; when multiple trust tiers coexist in one currency it sets `is_estimate = true` and `trust_boundary = "MIXED_SESSION_SUMMARY_COSTS_NOT_INVOICE_VERIFIED"` so it can never be mistaken for an invoice-verified total. Consumers should read the three trust-tier maps directly.
- `unaggregated_runtime_token_events` counts anchored `MODEL_RESPONSE` / `SESSION_END` events carrying tokens that are not aggregated into `provider_verified_tokens` or `locally_tokenized_tokens` (missing-usage responses with no token fields remain `None` and do not increment this counter).
- Partial token buckets across multiple responses fail closed (`None` instead of treating missing responses as `0`) and increment `incomplete_token_responses`.

## 4. Token & Efficiency Calculations

- **Disjoint total input tokens (per evidence level):**
  `total_input_tokens = uncached_input_tokens + cached_input_tokens.unwrap_or(0) + cache_write_input_tokens.unwrap_or(0)`
  *(Computed ONLY when `uncached_input_tokens` is `Some`; remains `None` otherwise so cached tokens are never double-counted as uncached input and missing uncached totals are never faked as `0`.)*
- **Input token savings (paired baseline vs treatment, same evidence level only):**
  `net_input_tokens_saved = baseline_input_tokens - treatment_input_tokens` *(positive = savings, negative = overhead; negative values preserved)*
- **Output token savings:**
  `net_output_tokens_saved = baseline_output_tokens - treatment_output_tokens` *(positive = savings, negative = overhead)*
- **Input token savings percent:**
  `((baseline_input_tokens - treatment_input_tokens) / baseline_input_tokens) * 100`
  *(Returns `UNAVAILABLE (ZERO_DENOMINATOR)` with raw `numerator` and `denominator` when `baseline_input_tokens == 0`.)*
- **Request and tool count deltas:**
  `model_request_delta = treatment_model_requests - baseline_model_requests`
  `tool_call_delta = treatment_total_agent_tool_calls - baseline_total_agent_tool_calls`
  *(Note opposite sign convention from savings fields: negative = fewer calls / reduction, positive = more calls / overhead.)*
- **Observational caveat:** `engram stats efficiency --session <T> --baseline-session <B>` rejects self-comparison, incomplete sessions, provider mismatches, and model mismatches. Valid observational deltas are labeled as non-causal and never describe estimates as provider-billed savings.

## 5. Reconciliation Checks & `SESSION_END` Conflict Rules

`engram stats agent` computes:

1. `missing_responses`: `MODEL_REQUEST` lacking a matching `MODEL_RESPONSE` or `MODEL_ERROR` in the same session.
2. `duplicate_events_logged`: sum of `duplicate_count` recorded across `insights_agent_ingest_runs` (SQLite `UNIQUE(idempotency_key)` prevents double storage). Scope reported in `duplicate_events_scope` (`GLOBAL_INGEST_RUNS`, `SINCE_FILTERED_INGEST_RUNS`, or `UNAVAILABLE`).
3. `rejected_lines_logged`: sum of `rejected_count` across `insights_agent_ingest_runs` (shares `duplicate_events_scope`; includes malformed lines and conflicting same-`event_id`/same-`idempotency_key` replays; excluded from `total_issues`).
4. `orphaned_events`: `parent_event_id` referencing a missing event within the same session.
5. `unmatched_retries`: `MODEL_RETRY` lacking a matching `MODEL_REQUEST` `request_id` in the same session.
6. `partial_sessions`: sessions missing `SESSION_START` or `SESSION_END`, ending with non-`completed` status, or containing conflicting `SESSION_END` events.
7. `inconsistent_timestamps`: child earlier than parent, `SESSION_END` earlier than `SESSION_START`, `MODEL_RESPONSE` earlier than `MODEL_REQUEST`, or conflicting `SESSION_END` `timestamp`/`duration_ms` (`-0.0` normalized equal to `+0.0`).
8. `invalid_token_accounting`: conflicting duplicate `MODEL_RESPONSE` token counts for the same `(session_id, request_id)` or conflicting `SESSION_END` cost/currency/evidence/estimate/trust_boundary/provider/model/token fields (plus ingest/read validation rejecting `cached_output_tokens > output_tokens` and missing provider/model on `PROVIDER_VERIFIED` tokens).
9. `inconsistent_parent_child`: parent-child cycles, `AGENT_TOOL_RESULT` attached to an invalid parent event type, or conflicting `SESSION_END` `session_status`/`error_code`.

**Symmetric `SESSION_END` deduplication:**
- Identical duplicate `SESSION_END` events (same `event_id` or different `event_id`s with matching summary fields) are idempotent and counted once.
- When a session contains both a non-`completed` and a `completed` `SESSION_END` in **any** timestamp or ingestion order, the earliest non-`completed` event is selected symmetrically as the anchor so a conflicting `completed` cost is never absorbed.
- Conflicting `SESSION_END` events are preserved in `insights_agent_events` for auditability, never summed or silently overwritten, and downgrade `'completed'` rows in `insights_sessions` to `'partial'`.

## 6. Telemetry Coverage

Coverage is evaluated strictly over 6 structural dimensions:
1. `session_lifecycle`
2. `model_requests_and_responses`
3. `provider_verified_tokens`
4. `tool_calls_and_origins`
5. `engram_operations`
6. `provider_billed_cost`

`is_complete_telemetry` is `true` **only** when all 6 dimensions are observed, `sessions_partial_or_incomplete == 0`, and `reconciliation.total_issues == 0`. Because offline ingestion cannot authenticate external billing authorities, `provider_billed_cost` remains missing (`is_complete_telemetry = false`) until authoritative verification exists.

## 7. Agent Events CSV Schema (`--agent`, 28 Columns)

`schema_version,record_type,event_id,session_id,parent_event_id,request_id,event_type,timestamp,source_adapter,evidence_level,provider,model,input_tokens,output_tokens,cached_input_tokens,cache_write_input_tokens,cached_output_tokens,tool_name,tool_origin,tool_success,retry_number,duration_ms,currency,cost_micros,cost_is_estimate,cost_trust_boundary,error_code,session_status`

All text cells pass through `csv_escape_text` (neutralizing leading `=`, `+`, `@`, `\t`, `\r`, `\n`, leading whitespace before formula prefixes, and malformed negative numbers) with RFC-4180 quoting.
