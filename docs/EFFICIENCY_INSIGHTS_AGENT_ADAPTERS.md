# Engram Efficiency Insights — Agent Telemetry Adapters (Phase 4 / 4.1 / 5.1)

All agent telemetry adapters are **local-only**, **explicitly opt-in**, **disabled by default**, and transmit **zero data over any network**.

## 1. Opt-In & Safety Model

Two explicit gates must both be enabled before any event is persisted:

1. Global insights tracking (`insights.enabled: true` via `engram insights enable`).
2. Per-adapter opt-in (`insights.adapters.<adapter>.enabled: true` via `engram insights adapter enable <adapter>`).

Setting `ENGRAM_INSIGHTS=0` (or `false`, `off`, `no`) overrides both gates OFF immediately without touching `.engram/config.yaml`.

Disabling an adapter (`engram insights adapter disable <adapter>`) preserves historical records. Disabling or re-enabling global tracking preserves per-adapter settings.

## 2. Implemented Adapters

### `claude-code` (`PARTIALLY_SUPPORTED`)
- **Mechanism:** Local JSONL ingestion of captured `--output-format stream-json` / hook event output via:
  ```powershell
  engram insights adapter enable claude-code
  engram insights adapter ingest claude-code --input .\session.jsonl
  # or from a pipe (host wrapper may append `; if ($LASTEXITCODE -ne 0) { ... }` to avoid blocking the agent):
  Get-Content .\session.jsonl | engram insights adapter ingest claude-code --input -
  ```
- **Does NOT:** spawn Claude Code, call any API, open network sockets, or read `~/.claude` session history.
- **Privacy enforcement:**
  - `assistant.message.content` `text` and `thinking` blocks are ignored in memory.
  - `tool_use.input` arguments are dropped in memory (only `id`, `name`, and classified `tool_origin` are kept).
  - `tool_result.content` outputs are dropped in memory (only `tool_use_id` and `is_error` → `tool_success` are kept).
  - `user` prompts without `tool_result` blocks are ignored in memory.
  - Oversized lines (`> 65,536` bytes) are drained and rejected without OOM.
  - Error codes and diagnostics pass through `redact_diagnostic`.
- **Tool origin classification:**
  - `mcp__engram__*` or exact Engram governed tool names → `engram_mcp`
  - Other `mcp__*` → `other_mcp`
  - Everything else → `non_mcp`
- **Cost honesty:** Any `total_cost_usd` on a `result` event is parsed via exact integer decimal arithmetic (rejecting negatives, exponents, and `> 6` fractional digits) and stored strictly as `evidence_level = RUNTIME_MEASURED`, `cost_is_estimate = true`, never as `PROVIDER_VERIFIED` or invoice-verified billing.
- **Live verification status:** Local CLI help/version (`2.1.285`) and synthetic `stream-json` fixtures are verified, but **live Claude Code `stream-json` capture has not been executed** ($0 spend / no external inference). Status remains strictly `PARTIALLY_SUPPORTED`.
- **Unknown subtypes/types:** Counted cleanly as `ignored_lines` without fabricating events.

### `canonical` (`SUPPORTED`)
- **Mechanism:** Local JSONL ingestion of strict `AgentTelemetryEvent` `v1.0.0` records:
  ```powershell
  engram insights adapter enable canonical
  engram insights adapter ingest canonical --input .\events.jsonl
  ```
- **Schema protection:** `#[serde(deny_unknown_fields)]` rejects undeclared fields (`prompt`, `messages`, `source_code`, `env`, `headers`, `api_key`, etc.). Unknown `schema_version` values fail closed.

### Unimplemented Candidates (`cursor`, `github-copilot`, `openai-codex`, `windsurf`, `factory-droid`)
- Listed honestly by `engram insights adapters` with their exact `NOT_VERIFIABLE` / `UNSUPPORTED` classification and limitations.
- `engram insights adapter enable <id>` refuses to enable them until official local telemetry surfaces are verified.

## 3. CLI Reference

```powershell
# Inspect adapters and opt-in state (read-only; never creates .engram/ or insights.db)
engram insights adapters
engram insights adapter status
engram insights adapter status claude-code

# Enable / disable (preserves unrelated config keys and historical rows)
engram insights enable
engram insights adapter enable claude-code
engram insights adapter disable claude-code

# Ingest locally captured JSONL (fails closed with non-zero exit when disabled or any line rejected)
engram insights adapter ingest claude-code --input .\session.jsonl
engram insights adapter ingest canonical --input -

# Inspect agent workflow reconciliation and efficiency deltas (read-only)
engram stats agent
engram stats agent --session <session-id>
engram stats agent --since <RFC3339>
engram stats efficiency
engram stats efficiency --session <treatment-id> --baseline-session <baseline-id>
engram stats efficiency --pair-file .\pair.json

# Export (consistent session/status/since/offset/limit filtering across JSON and CSV)
engram stats export --format json -o agent-insights.json
engram stats export --format json --session <session-id> --status completed --since <RFC3339> --offset 0 --limit 50 -o page.json
engram stats export --format csv --agent -o agent-insights.csv
engram stats export --format csv --agent --session <session-id> --status completed --since <RFC3339> --offset 0 --limit 50 -o page.csv

# Purge ONLY agent telemetry tables (preserves core insights sessions/spans)
engram insights adapter purge --confirm
```

### Export Filtering & Safety Cap Semantics

- **`stats export --since <RFC3339>`** (both JSON and `--agent` CSV) selects sessions whose `insights_sessions.started_at >= timestamp` (matching `stats session --list --since`). This intentionally differs from **`stats agent --since <RFC3339>`** and **`stats efficiency --since <RFC3339>`**, which include full sessions containing **any** agent event with `timestamp >= timestamp`.
- **JSON export (`--format json`)** restricts embedded `agent_events` strictly to the exact `sessions` page returned after `--session`, `--status`, `--since`, `--offset`, and `--limit` (`1..=1000` sessions). Empty pages omit `agent_events`. If matching events exceed `100,000`, `agent_events` is capped at `100,000` rows with `agent_events_truncated: true`.
- **Agent CSV export (`--format csv --agent`)** applies the exact same session selection filters (`--session`, `--status`, `--since`, `--offset`, `--limit`, including validating `--status` even when `.engram/insights.db` is absent) and **fails closed** with a validation error if matching events exceed `100,000` rows so CSV output is never silently truncated.
- **Session-summary CSV export (`--format csv` without `--agent`)** supports the same session filters and skips loading `agent_events`.
- **Legacy Rust wrapper:** `export_agent_events_csv` (6-arg signature) preserves event-count `limit` (`1..=100,000`) and event-timestamp `since`.

## 4. Storage, Migration, Timestamps & Retention

- SQLite schema upgrades transactionally from `v1` → `v2` (adding `insights_agent_events` and `insights_agent_ingest_runs`).
- Read-only commands (`engram stats agent`, `engram stats efficiency`, `engram insights adapters`) gracefully handle absent databases and `v1` databases without mutating them.
- `engram insights adapter purge --confirm` deletes only `insights_agent_events` and `insights_agent_ingest_runs`.
- `engram insights purge --confirm` deletes `.engram/insights.db{,-wal,-shm}` entirely.
- **Timestamps:** New `insights_sessions.started_at` values from both runtime instrumentation (`start_session`) and agent ingestion (`record_agent_event`) use canonical fixed-width UTC nanoseconds (`SecondsFormat::Nanos, true`, e.g. `2026-12-28T12:00:10.000000000Z`). Persisted `insights_agent_events.timestamp` values continue using microsecond UTC (`SecondsFormat::Micros, true`) to avoid disrupting existing row idempotency checks. All session listing, pagination, `session_detail(None)`, `--since`, `SessionStart` backfill, and `purge_expired` comparisons parse RFC-3339 timestamps as UTC `DateTime<Utc>` instants (safe across mixed pre-existing `+00:00` / `Micros Z` / `Nanos Z` rows).
- Event ingestion deduplicates idempotently via `idempotency_key UNIQUE` (explicit key or deterministic SHA-256 of `(source_adapter, session_id, event_id)`). Conflicting same-`event_id` or same-`idempotency_key` replays are **rejected without overwriting** the original row and increment `rejected_lines` / `rejected_lines_logged`.
- Every persisted row is strictly re-validated on read.

## 5. Non-Blocking Host Integration

Strict fail-closed validation means `engram insights adapter ingest` returns a non-zero exit code when disabled, when an input line is malformed/oversized, or when untrusted fields are rejected. Host hook wrappers should treat telemetry ingestion as non-fatal so an adapter error never fails the developer's coding task.
