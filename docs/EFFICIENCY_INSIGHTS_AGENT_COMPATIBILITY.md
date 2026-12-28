# Engram Efficiency Insights — Phase 4A: Coding-Agent Compatibility Audit

- **Date:** 2026-12-28
- **Base Commit:** `4666de90503cda0b5a03cdaad10032ef4836b302` (`feat/efficiency-insights-phase3-1`)
- **Audit Scope:** Strictly local repository inspection (`src/setup.rs`, `src/instructions.rs`, `src/mcp.rs`, `docs/agent-integration.md`, `docs/MCP_INTEGRATION.md`, `extensions/vscode/`) and local CLI `--help` output only. Zero network requests, zero paid API calls, zero software installs, and zero inspection of private user chat histories or credentials.

## 1. Classification Key

- `SUPPORTED`: Mechanism and exact semantics verified in local repository code/schemas or local CLI help without assumptions.
- `PARTIALLY_SUPPORTED`: Local mechanism exists and exposes a subset of telemetry, or exact payload fields depend on host output mode and cannot all be verified offline at $0 spend.
- `UNSUPPORTED`: No local runtime telemetry surface exists beyond MCP tool calls or static instruction files.
- `NOT_VERIFIABLE`: Client/CLI/docs are unavailable locally or expose no verifiable public type/hook contract offline.

## 2. Candidate Summary

| Candidate | Local Evidence Inspected | Integration Mechanism | Adapter Status in Phase 4 |
| --- | --- | --- | --- |
| **Canonical Event Stream (`canonical`)** | `src/insights/` Phase 1–3.1 schemas & new Phase 4B schema `v1.0.0` | Local opt-in JSONL ingestion (`engram insights adapter ingest canonical --input <path\|->`) | **Implemented (`SUPPORTED`)** |
| **Claude Code (`claude-code`)** | Local `claude.exe` `2.1.285` (`--help`, `gateway --help`), `src/setup.rs`, `docs/MCP_INTEGRATION.md`, `src/empirical_live/anthropic.rs` | Local opt-in JSONL ingestion of captured `--output-format stream-json` / `--include-hook-events` output (no subprocess spawning, no `~/.claude` reads) | **Implemented (`PARTIALLY_SUPPORTED`)** |
| **Cursor (`cursor`)** | `src/setup.rs` (`CursorProvider`), `src/instructions.rs`, `docs/agent-integration.md` | MCP stdio (`.cursor/mcp.json`) + `.cursorrules` only | Not implemented (`NOT_VERIFIABLE`) |
| **GitHub Copilot / VS Code (`github-copilot`)** | `src/setup.rs` (`VsCodeProvider`), `extensions/vscode/src/*.ts`, `extensions/vscode/node_modules/@types/vscode/index.d.ts` | MCP stdio (`.vscode/mcp.json`) + `vscode.lm.registerTool` + `.github/copilot-instructions.md` | Not implemented (`NOT_VERIFIABLE`) |
| **OpenAI Codex (`openai-codex`)** | `codex` CLI not installed locally (`NOT_FOUND`); no Codex telemetry integration docs in repository | None verified locally | Not implemented (`NOT_VERIFIABLE`) |
| **Windsurf (`windsurf`)** | `src/setup.rs`, `src/instructions.rs`, `docs/agent-integration.md` | MCP stdio (`mcp_config.json`) + `.windsurfrules` only | Not implemented (`UNSUPPORTED`) |
| **Factory AI / Droid (`factory-droid`)** | `src/setup.rs`, `src/instructions.rs`, `src/main.rs` | MCP stdio (`.factory/mcp.json`) + `AGENTS.md` only | Not implemented (`UNSUPPORTED`) |

## 3. Detailed Capability Matrix

### 3.1 Canonical Event Stream (`canonical` — Phase 4B Contract)

| Capability | Classification | Notes |
| --- | --- | --- |
| Model request events | `SUPPORTED` | Explicit `MODEL_REQUEST` event type with optional `request_id`. |
| Input/output tokens | `SUPPORTED` | Separate `input_tokens` (uncached) and `output_tokens` fields; missing stays `None`. |
| Cached tokens | `SUPPORTED` | Separate `cached_input_tokens`, `cache_write_input_tokens`, and `cached_output_tokens`. |
| Model identity | `SUPPORTED` | Optional `model`; required when `PROVIDER_VERIFIED` tokens appear on `MODEL_RESPONSE`. |
| Provider identity | `SUPPORTED` | Optional `provider` (`anthropic`, `openai`, `other(...)`); required for `PROVIDER_VERIFIED` tokens/costs. |
| Tool calls | `SUPPORTED` | Explicit `AGENT_TOOL_CALL` with disjoint `tool_origin` (`engram_mcp`, `other_mcp`, `non_mcp`). |
| Tool results | `SUPPORTED` | Explicit `AGENT_TOOL_RESULT` with `tool_success` and `parent_event_id`. |
| Retries | `SUPPORTED` | Explicit `MODEL_RETRY` with `retry_number >= 1`. |
| Request identifiers | `SUPPORTED` | Optional `request_id` string (secret/path-rejected). |
| Session identifiers | `SUPPORTED` | Required `session_id` string + `SESSION_START` / `SESSION_END`. |
| Cost | `SUPPORTED` | Integer `cost_micros` + ISO `currency` + explicit `cost_is_estimate` & trust boundary; never auto-promoted to invoice-verified billing. |
| Integration mechanism | `SUPPORTED` | Local JSONL file or stdin pipe; zero network transport. |
| Privacy | `SUPPORTED` | `deny_unknown_fields` rejects `prompt`, `completion`, `source_code`, `env`, `headers`, `api_key`; diagnostic strings redacted; 64 KiB max event size. |

### 3.2 Claude Code (`claude-code` — First Real Coding-Agent Adapter)

Verified strictly from local `claude --version` (`2.1.285`), `claude --help`, `claude gateway --help`, `src/setup.rs`, and `src/empirical_live/anthropic.rs`. No live paid Claude API run was executed.

| Capability | Classification | Notes |
| --- | --- | --- |
| Model request events | `PARTIALLY_SUPPORTED` | `claude --help` confirms `--print --output-format json\|stream-json` and `--include-hook-events`, but standalone pre-response request events are not verifiable offline without a live trace. Adapter only emits `MODEL_REQUEST` if an explicit request record is present. |
| Input/output tokens | `PARTIALLY_SUPPORTED` | Anthropic Messages API usage fields (`input_tokens`, `output_tokens`) are verified in `src/empirical_live/anthropic.rs` and `src/insights/schema.rs`; adapter maps them as `PROVIDER_VERIFIED` only when explicitly present with `message.model`. Live CLI emission completeness was not re-run at $0 spend. |
| Cached tokens | `PARTIALLY_SUPPORTED` | `cache_read_input_tokens` and `cache_creation_input_tokens` are mapped distinctly when present; `cached_output_tokens` is **unsupported** (`None`). |
| Model identity | `PARTIALLY_SUPPORTED` | `--model <model>` confirmed in local `claude --help`; mapped from `message.model` when present. Live `stream-json` payload emission was not executed at $0 spend. |
| Provider identity | `PARTIALLY_SUPPORTED` | Defaults to `anthropic` only when explicitly tagged or Anthropic message shape is present; `--betas` note in `--help` confirms Bedrock/Vertex/Foundry third-party providers exist, so provider override stays possible via explicit payload field. |
| Tool calls | `PARTIALLY_SUPPORTED` | Anthropic `content[].type == "tool_use"` (`id`, `name`) maps to `AGENT_TOOL_CALL`; `input` payload is **dropped in memory** and never stored. `mcp__engram__*` classifies as `engram_mcp`, other `mcp__*` as `other_mcp`, remaining tools as `non_mcp`. |
| Tool results | `PARTIALLY_SUPPORTED` | Anthropic `content[].type == "tool_result"` (`tool_use_id`, `is_error`) maps to `AGENT_TOOL_RESULT`; `content` payload is **dropped in memory** and never stored. |
| Retries | `NOT_VERIFIABLE` | Local `claude --help` does not document retry event JSON fields; adapter maps `MODEL_RETRY` only if an explicit `api_retry` / retry payload carries `retry_number >= 1` and `timestamp`. |
| Request identifiers | `PARTIALLY_SUPPORTED` | Anthropic `message.id` maps to `request_id` when present. |
| Session identifiers | `PARTIALLY_SUPPORTED` | `--session-id <uuid>` confirmed in local `claude --help`; mapped from `session_id` field when present. Live `stream-json` payload emission was not executed at $0 spend. |
| Cost | `PARTIALLY_SUPPORTED` | Local `--max-budget-usd <amount>` confirms client-side cost tracking, **not** authoritative provider invoicing. Any `total_cost_usd` field on a `result` line is parsed via exact decimal-to-micros arithmetic with `cost_is_estimate = true` and `evidence_level = RUNTIME_MEASURED` (never `PROVIDER_VERIFIED` billed cost or invoice-verified). |
| Integration mechanism | `SUPPORTED` | Local pipe/file JSONL ingestion of `--output-format stream-json` / `--include-hook-events` output. `claude gateway --config <path>` exists for enterprise telemetry but is out of scope for local-only $0 integration. |
| Privacy | `SUPPORTED` | Adapter discards message text, thinking blocks, tool arguments, tool output contents, and unknown fields in memory before persistence; rejects events > 64 KiB; requires explicit opt-in; never reads `~/.claude` session history. |

### 3.3 Cursor (`cursor`)

| Capability | Classification | Notes |
| --- | --- | --- |
| Model request events | `NOT_VERIFIABLE` | Not installed locally; repo only configures `.cursor/mcp.json` and `.cursorrules`. |
| Input/output tokens | `NOT_VERIFIABLE` | No local hook or API verified in repo. |
| Cached tokens | `NOT_VERIFIABLE` | No local hook or API verified in repo. |
| Model identity | `NOT_VERIFIABLE` | Not exposed to Engram MCP server. |
| Provider identity | `NOT_VERIFIABLE` | Not exposed to Engram MCP server. |
| Tool calls | `UNSUPPORTED` | Engram MCP sees only its own `engram_*` tool invocations (`insights_spans`), not Cursor's built-in file/shell tools. |
| Tool results | `UNSUPPORTED` | Not exposed to Engram MCP server. |
| Retries | `NOT_VERIFIABLE` | Not exposed to Engram MCP server. |
| Request identifiers | `NOT_VERIFIABLE` | Not exposed to Engram MCP server. |
| Session identifiers | `PARTIALLY_SUPPORTED` | Engram generates its own local `ses_*` ID per MCP stdio process; Cursor's internal session ID is not exposed. |
| Cost | `NOT_VERIFIABLE` | No authoritative billing API verified locally. |
| Integration mechanism | `PARTIALLY_SUPPORTED` | MCP stdio only (Engram-side operations only). |
| Privacy | `SUPPORTED` | MCP server records allowlisted metadata only; no prompt/source collection. |

### 3.4 GitHub Copilot / VS Code (`github-copilot`)

Checked `extensions/vscode/src/languageModelTools.ts`, `extensions/vscode/src/mcpRegistration.ts`, and `extensions/vscode/node_modules/@types/vscode/index.d.ts`.

| Capability | Classification | Notes |
| --- | --- | --- |
| Model request events | `UNSUPPORTED` | `@types/vscode` `namespace lm` exposes `selectChatModels`, `registerTool`, and `invokeTool`, but no observer hook for Copilot Chat's own model requests. |
| Input/output tokens | `UNSUPPORTED` | No token usage API present in the repository's `@types/vscode` definitions for third-party extensions observing Copilot Chat. |
| Cached tokens | `UNSUPPORTED` | Not exposed via `@types/vscode` `lm` namespace. |
| Model identity | `NOT_VERIFIABLE` | Not exposed to MCP servers or passive `lm.registerTool` providers. |
| Provider identity | `NOT_VERIFIABLE` | Not exposed to MCP servers or passive `lm.registerTool` providers. |
| Tool calls | `PARTIALLY_SUPPORTED` | Engram sees its own registered `engram_*` tools only; other Copilot tools remain unobserved. |
| Tool results | `PARTIALLY_SUPPORTED` | Same scope: Engram's own tools only. |
| Retries | `UNSUPPORTED` | Not exposed to Engram MCP or `lm.registerTool`. |
| Request identifiers | `UNSUPPORTED` | Not exposed. |
| Session identifiers | `PARTIALLY_SUPPORTED` | Engram assigns its own MCP process session ID; Copilot Chat's internal ID is not exposed. |
| Cost | `UNSUPPORTED` | No billing/cost API exposed to third-party VS Code extensions. |
| Integration mechanism | `PARTIALLY_SUPPORTED` | MCP stdio (`.vscode/mcp.json`) and `vscode.lm.registerTool` only. |
| Privacy | `SUPPORTED` | Engram collects only allowlisted local metadata when opted in. |

### 3.5 OpenAI Codex (`openai-codex`)

All runtime capabilities are `NOT_VERIFIABLE` offline (`codex` CLI is not installed on `PATH`, and the repository contains no Codex adapter or schema docs). Only `Privacy` is N/A until a documented local mechanism is verified.

### 3.6 Windsurf (`windsurf`) and Factory AI / Droid (`factory-droid`)

Repository code (`src/setup.rs`, `src/instructions.rs`) only writes MCP stdio config and instruction files (`.windsurfrules`, `AGENTS.md`). Both remain `UNSUPPORTED` for full-workflow model request, token, cache, retry, non-Engram tool, and cost telemetry until official local hooks are verified.

## 4. Engram MCP Server Baseline Visibility

Engram's built-in `engram mcp` stdio server (`src/mcp.rs`, Phase 2–3.1) **does** directly record:
- `engram_mcp_calls` (`span_kind = 'mcp_call' AND origin = 'engram_mcp'`, `RUNTIME_MEASURED`)
- `context_build_ops` (`RUNTIME_MEASURED` durations + `LOCALLY_TOKENIZED` `chars_div_ceil_4` estimates)
- `indexing_ops` and `guard_validate_ops` (`RUNTIME_MEASURED`)

It **cannot** observe host model requests, provider tokens, cached tokens, retries, external MCP calls, or built-in editor/shell tool calls without an opted-in host adapter.

## 5. Recommendation

1. Implement the versioned canonical agent telemetry model (`v1.0.0`) and SQLite schema migration (`v1 → v2`) inside `src/insights/` (no duplicate telemetry stack).
2. Ship **`claude-code`** as the first real coding-agent adapter (strictly opt-in, disabled by default, local JSONL ingestion only, dropping prompts/code/tool arguments immediately, treating CLI `total_cost_usd` strictly as `RUNTIME_MEASURED` estimate — never invoice-verified billing).
3. Ship **`canonical`** as the documented reference adapter for local harnesses and future verified integrations implementing schema `v1.0.0`.
4. Keep `cursor`, `github-copilot`, `openai-codex`, `windsurf`, and `factory-droid` explicitly disabled and non-enableable until official local telemetry mechanisms are verified.
