# Engram

[![License: AGPL-3.0-or-later](https://img.shields.io/badge/License-AGPL--3.0--or--later-blue.svg)](LICENSE)
[![Built with Rust](https://img.shields.io/badge/Built_with-Rust_2024_Edition-orange.svg)](https://www.rust-lang.org/)
[![Protocol: MCP stdio](https://img.shields.io/badge/Protocol-MCP_stdio-purple.svg)](https://modelcontextprotocol.io/)
[![Version: v1.6.2 (Candidate)](https://img.shields.io/badge/Version-v1.6.2_(Candidate)-blue.svg)](https://github.com/code-amalps/Engram/releases)
[![Platforms: 4](https://img.shields.io/badge/Platforms-Win_x64_%7C_Linux_musl_%7C_macOS_x64_%2F_ARM64-lightgrey.svg)](https://github.com/code-amalps/Engram/releases)

**Local engineering memory, AST dependency intelligence, and deterministic change-boundary governance for AI coding agents — with zero cloud dependencies and zero outbound telemetry.** *(Optional local-only Efficiency Insights tracking in `v1.6.2` is disabled by default.)*

> **Release status (`v1.6.2` candidate):** Release candidate prepared on verified `main` ([`af2e927c`](https://github.com/code-amalps/Engram/commit/af2e927c46ba422bc6abf511847cda44a9796474), PRs #6–#15 merged), adding validation hot-path improvements, hardened Windows installer UX, opt-in local Efficiency Insights (Phases 1–5.1), MCP/storage closure tests, CycloneDX 1.5 SBOM release automation, `InsightsConfig` caching and large-DB SQL read scaling (PR #14 / `LIM-EI4`), and porcelain `-z` rename/copy parsing with fail-closed Git status/diff handling (PR #15). Official `v1.6.2` binary archives and `SHA256SUMS` are published on [GitHub Releases](https://github.com/code-amalps/Engram/releases) upon tag publication; until `v1.6.2` is published, [`v1.6.1`](https://github.com/code-amalps/Engram/releases/tag/v1.6.1) (`63f84e70`) remains the most recent published archive.

Engram is a standalone Rust CLI and Model Context Protocol (MCP) server over `stdio`. It parses repositories locally with Tree-sitter, maintains a persistent SQLite/WAL symbol and knowledge graph, compiles token-budgeted context, records durable architectural decisions, and validates edits against explicit Change Contracts before commit.

> **Core principle:** *"Engram analyzes and decides; the AI agent executes."*

---

## Table of Contents

1. [Why Engram](#1-why-engram)
2. [Architecture](#2-architecture)
3. [Core Capabilities & Supported Languages](#3-core-capabilities--supported-languages)
4. [Installation & Release Checksums](#4-installation--release-checksums)
5. [5-Minute Quickstart (Verified CLI Output)](#5-5-minute-quickstart-verified-cli-output)
6. [CLI Reference](#6-cli-reference)
7. [MCP Server Integration](#7-mcp-server-integration)
8. [Scoped Symbol Queries & Ambiguity Contract](#8-scoped-symbol-queries--ambiguity-contract)
9. [Change Contracts, Constitution & Change Guard](#9-change-contracts-constitution--change-guard)
10. [Engineering Memory & Local Cache Layout](#10-engineering-memory--local-cache-layout)
11. [Opt-In Local Efficiency Insights](#11-opt-in-local-efficiency-insights)
12. [Evaluation Evidence & Benchmarks](#12-evaluation-evidence--benchmarks)
13. [Known Limitations](#13-known-limitations)
14. [Roadmap (Shipped vs Planned)](#14-roadmap-shipped-vs-planned)
15. [Security, Privacy & Build Provenance](#15-security-privacy--build-provenance)
16. [Development, Testing & Contributing](#16-development-testing--contributing)
17. [License](#17-license)

---

## 1. Why Engram

AI coding agents struggle with three recurring engineering failure modes:

1. **Unfocused discovery:** Repeated `grep` / full-file reads burn context on unrelated boilerplate when only a few signatures, callers, and tests matter.
2. **Silent blast radius:** Editing a shared helper or constant breaks downstream callers or tests that were never surfaced before the change.
3. **Session amnesia:** Architectural decisions and repository rules disappear when a chat session ends.

Engram addresses these locally with AST-parsed symbols, cross-file dependency traversal, scoped ambiguity handling, budgeted context compilation, explicit Change Contracts, and YAML-backed institutional memory.

---

## 2. Architecture

Engram executes entirely on the developer machine over CLI or MCP `stdio` — it opens **no network sockets** and transmits **no code, diffs, or telemetry**.

```mermaid
flowchart TD
    subgraph Host ["Developer Machine"]
        Agent["AI Coding Agent (Claude / Cursor / VS Code / Windsurf / Factory)"]
        Term["Developer Terminal"]
    end

    subgraph Interface ["Local Transport"]
        Stdio["MCP JSON-RPC 2.0 (stdio)"]
        CLI["CLI Parser (clap)"]
    end

    subgraph Core ["Engram Core (Rust, local-only)"]
        Parser["Tree-sitter Analyzers (7 Languages)"]
        KG["Micro-Knowledge Graph (Schema 2.0.0)"]
        Compiler["Context Compiler & Budget Slicer"]
        Guard["Change Contracts, Constitution & Guard"]
        Memory["Engineering Memory & Audit Chain"]
    end

    subgraph State ["Storage & Repository"]
        Cache["User Cache SQLite/WAL (derived_symbols.db + knowledge_graph.db)"]
        Repo["Target Repo (.engram/*.yaml, .engramignore, Source & .git)"]
    end

    Agent <-->|stdio| Stdio
    Term <--> CLI
    Stdio <--> Core
    CLI <--> Core

    Parser --> Repo
    Parser --> Cache
    KG <--> Cache
    Compiler <--> Cache
    Guard <--> Repo
    Memory <--> Repo
```

See [`docs/architecture.md`](docs/architecture.md) for subsystem internals.

---

## 3. Core Capabilities & Supported Languages

| Language | Extensions | Extracted Constructs & Graph Intelligence |
|---|---|---|
| **Rust** | `.rs` | Functions, methods, structs, enums, traits, impls, module/crate ownership, macro call tokens, `std::`/`core::`/`alloc::` isolation |
| **Go** | `.go` | Functions, methods, receiver-qualified calls, types, interfaces, selectors, aliases, exported callback refs, same-package grouping |
| **TypeScript** | `.ts`, `.tsx` | Functions, classes, methods, interfaces, types, `export const` & `UPPER_SNAKE_CASE` constant refs, barrel/namespace re-exports, module-scoped resolution |
| **JavaScript** | `.js`, `.jsx`, `.mjs`, `.cjs` | Functions, classes, ES modules, CommonJS (`exports.*`, `module.exports`), top-level arrow/function expressions, prototype methods |
| **Python** | `.py` | Functions, classes, methods, `as` alias & re-export resolution, `UPPER_SNAKE_CASE` module constants (literals, constructors, simple helper calls) |
| **C#** | `.cs` | Namespaces, classes, interfaces, methods, `.csproj` `<RootNamespace>` ownership, test method callers |
| **Java** | `.java` | Packages, classes, interfaces, methods, imports, Maven/Gradle test conventions |

Key subsystems:
- **Incremental Indexing:** Content-addressed SHA-256 hashing with `file_meta_cache` (`mtime`/`size`).
- **Context Compiler:** Adaptive BM25 + graph-ranked excerpts with omission manifests and configurable token budgets.
- **Test-Impact Tiering:** Strictly separates `direct_tests` / `exercised_tests`, `indirect_tests`, `shared_integration_tests`, and `weak_naming_tests`.
- **Change Guard & Recovery:** Pre-flight contract locking, post-flight diff verification, Constitution rule evaluation (`PATTERN`, `DEPENDENCY`, `ARCHITECTURE`), optional Git pre-commit hook, and non-destructive recovery plans (max 2 attempts).
- **Tamper-Evident Telemetry Chain:** Local append-only audit event chain verified by `engram doctor`.

---

## 4. Installation & Release Checksums

Releases and prebuilt archives are distributed on **[GitHub Releases](https://github.com/code-amalps/Engram/releases)**:
- **`v1.6.2` release candidate** (branch `main` at `af2e927c46ba422bc6abf511847cda44a9796474`, PRs #6–#15 merged): prepared for publication and awaiting owner release authorization; official release archives, CycloneDX 1.5 JSON SBOM (`engram-v1.6.2-sbom.cdx.json`), and `SHA256SUMS` are generated only when the `v1.6.2` tag workflow runs.
- **Most recent published release prior to `v1.6.2`:** [`v1.6.1`](https://github.com/code-amalps/Engram/releases/tag/v1.6.1) (`publishedAt: 2026-12-23T15:31:13Z`, release commit `63f84e70fad29c5f0d68a96871416188211f4883`, `dirty: false`, built with `rustc 1.100.1`). Previous stable release: [`v1.6.0`](https://github.com/code-amalps/Engram/releases/tag/v1.6.0) (`8418b1c566db0527daba2d7adc6e9da3bd748a81`).

### Windows (PowerShell)

Installs to `%LOCALAPPDATA%\Programs\Engram\bin\engram.exe`, verifies `SHA256SUMS` integrity fail-closed (optional `-VerifyAttestation` adds Sigstore publisher provenance via `gh`), checks archives for path traversal, runs a staged smoke test, detects `PATH` conflicts, and updates User `PATH` (works on Windows PowerShell 5.1; PowerShell 7 untested locally; never changes execution policies):

```powershell
# Quick install (latest published release)
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/code-amalps/Engram/main/install.ps1)))

# Pinned version (use -Version v1.6.2 once published, or pin an earlier tag such as v1.6.1)
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/code-amalps/Engram/main/install.ps1))) -Version v1.6.2

# Custom installation directory
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/code-amalps/Engram/main/install.ps1))) -InstallDir "$env:USERPROFILE\tools\engram"
```

Verify in a **new** terminal with `engram --version` (or inspect conflicts via `Get-Command engram -All`). Upgrade by re-running the command; uninstall with `-Uninstall` (plus `-InstallDir` for custom paths).

See [`docs/WINDOWS_INSTALLATION.md`](docs/WINDOWS_INSTALLATION.md) for inspect-first verification, `Unblock-File` / process-only `-ExecutionPolicy Bypass`, manual archive installation (no scripts), and execution-policy troubleshooting.

### Linux / macOS (`install.sh`)

Installs to `/usr/local/bin` (if writable) or `~/.local/bin`, verifies `SHA256SUMS` fail-closed:

```sh
# Install latest published release
curl -fsSL https://raw.githubusercontent.com/code-amalps/Engram/main/install.sh | sh

# Or pin a specific release tag (use v1.6.2 once published, or an earlier tag such as v1.6.1)
curl -fsSL https://raw.githubusercontent.com/code-amalps/Engram/main/install.sh | sh -s -- --tag v1.6.2
```

Supported flags: `--tag|--version <ver>`, `--dir|--install-dir <path>`, `--token|--auth <token>`, `--repo <owner/name>`.

### Build from Source

```sh
cargo build --release --locked
```

### `v1.6.2` Release Assets & Verification Policy

Once `v1.6.2` is tagged and published by [`.github/workflows/release.yml`](.github/workflows/release.yml), the release publishes these verified assets from a clean CI checkout:
- `engram-v1.6.2-x86_64-pc-windows-msvc.zip`
- `engram-v1.6.2-x86_64-unknown-linux-musl.tar.gz`
- `engram-v1.6.2-aarch64-apple-darwin.tar.gz`
- `engram-v1.6.2-x86_64-apple-darwin.tar.gz`
- `engram-v1.6.2-sbom.cdx.json` *(CycloneDX 1.5 JSON SBOM reconciled against locked `Cargo.lock`)*
- `SHA256SUMS`, `release-manifest.json`, `install.ps1`, `install.sh`

> **Checksum policy:** Official `v1.6.2` SHA-256 digests are generated exclusively during clean tag publication and distributed in the release's `SHA256SUMS` and `release-manifest.json` assets. Pre-release documentation intentionally does **not** fabricate checksums or copy local developer build hashes. Always verify downloaded assets against the published release `SHA256SUMS` and Sigstore provenance (`gh attestation verify <asset> --repo code-amalps/Engram`).

### Historical Baseline: Verified `v1.6.1` Release Assets (`63f84e70`)

Until `v1.6.2` is published, the active published asset digests are those of [`v1.6.1`](https://github.com/code-amalps/Engram/releases/tag/v1.6.1):

| Asset | Bytes | SHA-256 | Provenance |
|---|---:|---|---|
| `engram-v1.6.1-x86_64-pc-windows-msvc.zip` | `5,488,997` | `2d0cd7b9aa5e5f8237f5d6e3dbde962e1d87f24ef61d6793577f2af85267ac42` | Sigstore attested (`engram.exe`: `7ffdc23d...`) |
| `engram-v1.6.1-x86_64-unknown-linux-musl.tar.gz` | `5,486,742` | `f90f6e6b071187a4954a576d355402e87c21cc208daa0d65cc6f81da6c0ed9ff` | Sigstore attested |
| `engram-v1.6.1-aarch64-apple-darwin.tar.gz` | `4,815,154` | `55e842b9a5655c65bad14cfb9f3cbe8ade626d73e5bbc66a02edd6bce0e8523d` | Sigstore attested |
| `engram-v1.6.1-x86_64-apple-darwin.tar.gz` | `5,073,081` | `6f602378d396014bd5625a7eab9ea938abc75d13e9f0a7a12bb1a2c72956df27` | Sigstore attested |
| `install.ps1` | `13,326` | `d13a55c701d9c5fb06cbb613bbf0866d4a5d4f65008e75d2e6c0186d26e426b9` | Release script |
| `install.sh` | `9,496` | `f1b492f342996ebe239415cce90b1f281b3df8f143cb90d853e3b44a0a21f20b` | Release script |
| `release-manifest.json` | `1,405` | `39c5498f027e244ff1c4dc017b3d9a5f7e94ed3515977762abfdb85af4c541b6` | Release metadata |
| `SHA256SUMS` | `436` | `e6f8ff9a9aeaf9d26c9c55180b091862a3ac23997cbd194b5225e0de77340cef` | Checksum manifest |

*Prebuilt Linux ARM64 and Windows ARM64 binaries are not currently published; build from source on those targets.*

---

## 5. 5-Minute Quickstart (Verified CLI Output)

Commands below were executed directly against a clean Python demo repo (`src/auth.py`, `src/api.py`, `tests/test_auth.py`):

```sh
# 1. Inspect what `init` would create without touching the workspace
engram init --read-only --json

# 2. Initialize language-neutral config (or add --no-engramignore to write only under .engram/)
engram init --json

# 3. Parse ASTs and populate the SQLite/WAL symbol & knowledge graph
engram analyze

# 4. Compile task context within a fixed token budget
engram context "update verify_token" --token-budget 800

# 5. Query exact scoped blast radius (callers + tests)
engram graph impact "src/auth.py::verify_token" --json

# 6. Lock a Change Contract before editing, then verify afterward
engram preflight "update verify_token in src/auth.py" --json
engram postflight --json

# 7. Check memory liveness and audit-chain integrity
engram doctor
```

Excerpted real output from `engram analyze`, `engram graph impact`, `engram preflight`, and `engram doctor`:

```text
Engram Repository Analysis
  Indexed Files:  3
  Changed Files:  3
  Active Symbols: 4
  Status: Analysis refreshed in WAL storage

{
  "target": "src/auth.py::verify_token",
  "affected_files": ["src/api.py", "src/auth.py", "tests/test_auth.py"],
  "affected_symbols": ["handle_request", "test_verify", "verify_token"],
  "exercised_tests": ["tests/test_auth.py"],
  "direct_tests": ["tests/test_auth.py"],
  "indirect_tests": [],
  "shared_integration_tests": []
}

Audit Event Telemetry Chain: EVENT_CHAIN_VALID
  Verification: EVENT_CHAIN_VALID: Verified 1 event(s) across tamper-evident cryptographic hash chain
```

*Note:* If you run `engram preflight` immediately after default `engram init` without committing or ignoring `.engramignore`, `postflight` reports `.engramignore` as `UNEXPECTED` (it is a tracked-eligible root file). Either commit/gitignore it or initialize with `engram init --no-engramignore`.

**Upgrading from earlier releases:** Pre-existing `.engram/` caches created under older releases should run `engram analyze` / `engram graph reindex` after upgrading. No SQLite schema breaking changes were introduced in `v1.6.x`.

---

## 6. CLI Reference

Global flags: `-C, --root <DIR>` (default `.`), `--json`, `--format <FMT>`, `--build-info`.

| Command | Purpose |
|---|---|
| `engram init [--read-only] [--no-engramignore]` | Create language-neutral `.engram/{constitution,config}.yaml` (and `.engramignore` unless opted out); never overwrites existing user files |
| `engram analyze [--incremental]` | Parse ASTs and refresh local SQLite/WAL symbol + knowledge graph caches |
| `engram context <TASK> [--token-budget N] [--explain] [--subpath P] [--language L]` | Compile budgeted context with BM25 + graph relevance |
| `engram inspect <TARGET> [--depth N]` | Deep symbol inspection, blast radius, contract authorization, and memories |
| `engram impact <TARGET>` | Reverse dependency query for a symbol or file |
| `engram graph <status\|query\|impact\|call-path\|trace\|subsystems\|dependencies\|rdeps\|explain\|reindex>` | Micro-Knowledge Graph queries (`query`/`impact` accept `--file <PATH>`) |
| `engram preflight <TASK> [--token-budget N] [--forbidden ...]` | Lock a Change Contract to current baseline and predict impact |
| `engram postflight [--contract-id ID] [--strict] [--staged] [--base REF] [--ci]` | Evaluate changes against contract, constitution, and tests |
| `engram validate <TASK_ID>` | Validate working-tree changes against task/contract and constitution rules |
| `engram guard [check\|install\|uninstall] [--base REF] [--staged] [--strict] [--format json]` | Local and CI Change Guard policy enforcement / optional pre-commit hook |
| `engram recover [CONTRACT_ID]` | Generate non-destructive repair plan (max 2 attempts) |
| `engram memory <...>` / `engram decision ...` / `engram update-memory <TASK_ID>` | Manage durable YAML ADRs and rule overrides |
| `engram history <...>` / `engram drift ...` / `engram why <TARGET>` | Git co-change mining, decision drift, and architectural provenance |
| `engram setup [client] [--list\|--check\|--dry-run\|--apply\|--remove]` | Configure/check Cursor, VS Code, Claude, Windsurf, or Factory integrations |
| `engram mcp [--all-tools]` | Start MCP stdio server (default 5-tool core surface; `--all-tools` exposes 17) |
| `engram insights <enable\|disable\|status\|adapters\|adapter\|purge>` | Configure opt-in local Efficiency Insights tracking (`--confirm` required for `purge`), manage local agent telemetry adapters, and ingest JSONL |
| `engram stats [session\|compare\|explain\|agent\|efficiency\|export] [--since TS]` | Inspect read-only local Efficiency Insights metrics, session comparisons, formulas/trust levels, and JSON/CSV exports |
| `engram doctor` / `engram ecosystem` / `engram gc` | Memory & audit-chain health, manifest detection, cache cleanup |
| `engram bench [-v] [--external DIR]` | Run offline deterministic fixture benchmarks |

---

## 7. MCP Server Integration

Engram runs over standard input/output (`stdio`). Full tool reference: [`docs/MCP_INTEGRATION.md`](docs/MCP_INTEGRATION.md).

### Tool Surfaces & Environment Variables

| Surface | Count | Activation | Tools |
|---|---:|---|---|
| **Core (default)** | `5` | `engram mcp` | `engram_engage`, `engram_get_context`, `engram_inspect_symbol`, `engram_preflight`, `engram_postflight` |
| **Specialist** | `17` | `--all-tools` or `ENGRAM_ALL_TOOLS=1` (`ENGRAM_SPECIALIST_TOOLS=1`) | Adds `engram_prepare_task`, `engram_why`, `engram_get_impact`, `engram_get_cochanges`, `engram_get_memory`, `engram_record_decision`, `engram_check_constitution`, `engram_get_ecosystem`, `engram_doctor`, `engram_recover`, `engram_drift`, `engram_ratify_decision` |
| **Trace / Graph (optional)** | `+2` (`19` total) | `ENGRAM_ENABLE_TRACE=1` (`ENGRAM_TRACE_TOOL=1` / `ENGRAM_GRAPH_TOOLS=1`) | Adds `engram_trace_feature`, `engram_graph_explain` |

- **Resources (`4`):** `engram://memories`, `engram://constitution`, `engram://contract/active`, `engram://ecosystem`.
- **Prompts (`2`, dispatched via `prompts/get`, not `tools/call`):** `engram_preflight_handshake`, `engram_postflight_audit`. They are intentionally excluded from the `tools/call` telemetry allowlist (`REGISTERED_MCP_TOOLS`).
- **Response byte ceiling:** `ENGRAM_MCP_MAX_BYTES` (default `16384`, clamped `1024..=65536`) with 7-level progressive shedding.

### Client Configurations

**Claude Desktop** (`%APPDATA%\Claude\claude_desktop_config.json` on Windows, `~/Library/Application Support/Claude/claude_desktop_config.json` on macOS):
```json
{
  "mcpServers": {
    "engram": { "command": "engram", "args": ["mcp"] }
  }
}
```

**Cursor** (`.cursor/mcp.json`):
```json
{
  "mcpServers": {
    "engram": { "command": "engram", "args": ["mcp"] }
  }
}
```

**VS Code (Cline / Roo Code)** (`cline_mcp_settings.json`):
```json
{
  "mcpServers": {
    "engram": {
      "command": "engram",
      "args": ["mcp"],
      "autoApprove": ["engram_get_context", "engram_inspect_symbol"]
    }
  }
}
```

**Windsurf** (`~/.codeium/windsurf/mcp_config.json`):
```json
{
  "mcpServers": {
    "engram": { "command": "engram", "args": ["mcp"] }
  }
}
```

Use `engram setup --list` and `engram setup <client> --dry-run` to preview workspace instruction and MCP configuration plans (`cursor`, `vscode`, `claude`, `windsurf`, `factory`).

---

## 8. Scoped Symbol Queries & Ambiguity Contract

When a symbol exists in multiple modules or variants (for example `v3/ZodError.ts::ZodError` vs `v4/ZodError.ts::ZodError`), Engram **fails closed** instead of silently merging unrelated definitions:

- **Qualified targets:** `path::Symbol`, `path::ns.member`, `variant/stem.member`, or `file:<path>`.
- **Explicit file scope:** CLI `--file <path>` on `engram graph query` / `engram graph impact`; MCP `"file"` parameter on `engram_inspect_symbol` and `engram_get_impact`.
- **Missing scoped symbol:** `engram inspect path::Missing` exits non-zero with `"Symbol 'Missing' not found in file 'path'"` (no silent fallback to file-level impact). `engram graph impact path::Missing --json` returns empty arrays.
- **Ambiguity JSON:** `engram graph query <BareSymbol> --json` emits `{"target", "file", "ambiguous": true, "ambiguous_candidates": [...], "edges": [], "message"}` on stdout; non-ambiguous queries keep the `[GraphEdge, ...]` array format. `engram_get_impact` returns `"ambiguous": true` with sorted `"matches"` / `"ambiguous_candidates"`.

---

## 9. Change Contracts, Constitution & Change Guard

Define optional machine-evaluable rules in `.engram/constitution.yaml` (`type`: `PATTERN`, `DEPENDENCY`, or `ARCHITECTURE`; `severity`: `INFO`, `WARNING`, or `ERROR`):

```yaml
schema_version: 1
architecture:
  pattern: neutral
rules:
  - id: NO-PRINT-DBG
    name: Avoid stray print calls
    type: PATTERN
    severity: WARNING
    pattern: "print\\("
    enabled: true
```

`engram init` generates **language-neutral** defaults (no framework rules are injected unless a single unambiguous framework manifest is detected). Existing `.engram/constitution.yaml`, `.engram/config.yaml`, and `.engramignore` files are **never** overwritten.

Install an optional local pre-commit guard with `engram guard install --dry-run` (then drop `--dry-run`).

---

## 10. Engineering Memory & Local Cache Layout

- **Repository files (user-owned, version-controllable):**
  - `.engram/constitution.yaml` — machine-evaluable architectural rules
  - `.engram/config.yaml` — detected languages, default budget (`1200`), half-life (`200` commits)
  - `.engram/memory.yaml` — durable ADRs (agent-proposed entries stay `PROVISIONAL` until human ratification)
  - `.engramignore` — categorized ignore patterns (`SECRET:`, `VENDORED:`, `BUILD:`, `GENERATED:`), skipped with `--no-engramignore`
  - `.engram/insights.db` *(optional, introduced in `v1.6.2`)* — isolated SQLite WAL database for opt-in local Efficiency Insights; **disabled by default** and never created by read-only `insights status` / `stats` commands
- **Local derived SQLite/WAL cache (outside repo working tree):**
  - Windows: `%LOCALAPPDATA%\Engram\cache\<project_id>\`
  - Linux / macOS: `$XDG_CACHE_HOME/engram/<project_id>/` (default `~/.cache/engram/<project_id>/`)
  - Files: **`derived_symbols.db`** (symbols, entities, tasks, decisions, telemetry chain) and **`knowledge_graph.db`** (Schema `2.0.0` nodes, edges, provenance).

---

## 11. Opt-In Local Efficiency Insights

Introduced across PR #9 (`daa82a05`), PR #10 (`d1921521`), and PR #14 (`a408650f`, bounded 64-entry LRU `InsightsConfig` caching and batched/chunked SQLite readers) for `v1.6.2`, Efficiency Insights is an **optional, strictly local-first** observability module stored in `.engram/insights.db` (separate from `derived_symbols.db` and `knowledge_graph.db`).

- **Default state:** **Disabled by default** (`ENGRAM_INSIGHTS=0` overrides config). Read-only commands (`engram insights status`, `engram stats`, `engram stats export`) **never create** `.engram/insights.db`.
- **Lifecycle commands:**
  - `engram insights enable` / `engram insights disable` / `engram insights status`
  - `engram insights purge --confirm` — deletes only `.engram/insights.db` and its WAL/SHM sidecars
  - `engram insights adapters` / `engram insights adapter <status|enable|disable|ingest|purge>` — manages local JSONL ingestion (`--confirm` on `adapter purge` deletes only agent events and ingest audit rows without deleting core spans)
- **Reporting & comparison commands:**
  - `engram stats [--since <RFC3339>]` — summary metrics
  - `engram stats session [--list]` — single-session details or chronological listing
  - `engram stats compare --pair-file <PATH>` (or session / `pair_id`) — counterfactual comparisons with compatibility checks
  - `engram stats explain` — metric definitions, formulas, evidence levels, and billing limits
  - `engram stats agent` — agent telemetry reconciled with server-recorded Engram MCP spans
  - `engram stats efficiency` — observational workflow deltas (explicitly labeled non-causal)
  - `engram stats export` — stable JSON or CSV export (read-only on DB; CSV formula-injection escaped)

### Evidence & Trust Levels

| Level | Meaning |
|---|---|
| `PROVIDER_VERIFIED` | Directly reported by an authoritative provider response (requires `provider`, and `model` on `MODEL_RESPONSE` tokens; does **not** imply invoice verification) |
| `RUNTIME_MEASURED` | Directly observed by an instrumented runtime or host adapter (host-reported costs such as Claude Code `total_cost_usd` stay `cost_is_estimate = true`) |
| `LOCALLY_TOKENIZED` | Computed by a local tokenizer or byte estimator; never summed with `PROVIDER_VERIFIED` tokens |
| `COUNTERFACTUAL_BENCHMARK` | Derived from a matched baseline-vs-treatment comparison (summary level only) |
| `EXTERNALLY_ASSERTED_STRUCTURALLY_VALIDATED_OFFLINE` | Externally asserted billing record structurally checked offline; cannot authenticate external billing authorities |

### Cost Trust-Tier Separation & Privacy Boundaries

- **Separated cost tiers:** Both per-response (`MODEL_RESPONSE`) and `SESSION_END` summary costs are separated into `estimated`, `provider_reported`, and `externally_asserted` maps per currency. For backwards compatibility, legacy `session_summary_costs_by_currency` marks mixed multi-tier currencies with `is_estimate = true` and `trust_boundary = "MIXED_SESSION_SUMMARY_COSTS_NOT_INVOICE_VERIFIED"`.
- **Privacy & redaction:** Canonical JSONL enforces `deny_unknown_fields` (rejecting all undeclared fields, including `prompt`, `completion`, `source_code`, `env`, `headers`, `api_key`), drops Claude Code message text/thinking/tool arguments/tool output contents in memory before persistence, caps event lines at `65,536` bytes, redacts diagnostic strings, and uses zero network transport.

### Agent Adapter Support Status

| Adapter | Status | Notes |
|---|---|---|
| `canonical` | `SUPPORTED` | Local JSONL/stdin schema `v1.0.0` (`docs/EFFICIENCY_INSIGHTS_AGENT_METRICS.md`) |
| `claude-code` | `PARTIALLY_SUPPORTED` | Local JSONL ingestion of captured `--output-format stream-json` / `--include-hook-events` output; live trace emission unverified at `$0` spend (`docs/EFFICIENCY_INSIGHTS_AGENT_COMPATIBILITY.md`) |
| `cursor`, `github-copilot`, `openai-codex` | `NOT_VERIFIABLE` (not implemented) | No verifiable local host telemetry contract available offline |
| `windsurf`, `factory-droid` | `UNSUPPORTED` (not implemented) | MCP stdio / instruction files only |

> **Explicit billing limitation:** Provider invoice-level cost verification is **unavailable** offline, `is_complete_telemetry` remains `false` because `provider_billed_cost` is missing, and live provider-billed benchmarks remain `UNVERIFIED_AT_ZERO_SPEND`.

---

## 12. Evaluation Evidence & Benchmarks

> **Disclosure on Live Provider Claims:** All measurements below are **offline (`$0.00`)**. Commercial LLM provider-billed token savings, live agent turn counts, and live tool-call reductions remain **`UNVERIFIED_AT_ZERO_SPEND`**.

Measurements are kept strictly separated by evaluation class:

### A. Sealed Holdout Evaluation — P9 (`5` repos, `50` tasks; frozen R11.7 candidate `c3cfd920...`)
*Cohort: `psf/requests`, `honojs/hono`, `tokio-rs/bytes`, `go-chi/chi`, `fastify/fastify`. `VIEW_A` (unscoped) and `VIEW_C` (scoped) are two views of the same 50 tasks.*
- **Retrieval (`1,200` budget):** Any-Hit R@5 **`1.00`**, R@1 **`0.96`**, MRR **`0.98`** (`95%` CI `[0.96, 1.00]`), `0` false externals, `0` payload truncations.
- **View B1 Direct Tests (strict):** Precision **`1.0000`** (`47/47` VA, `52/52` VC); Recall `0.7581` VA / `0.8387` VC.
- **View B1 Direct Callers:** `0.8636` P / `0.8143` R (VA); `0.8493` P / `0.8857` R (VC); `CALLS`-only P `0.9057` VA / `0.9074` VC.
- **Indirect Tests (conservative ceiling):** `findings` hop ≥ 2: `3/25 = 0.12` R (`3/6 = 0.50` P). Post-`v1.6.1` exact reconstruction showed `3/25` more in `TestImpactReport.indirect_tests`, `13/25` in `shared_integration_tests`, `1/25` (`req_07`) fixed in `v1.6.0`, and `5/25` beyond depth-2 static edges.

### B. Non-Holdout Validation — R11.7 (`5` repos, `50` tasks + separate `10`-task `TokenGate` secondary)
- **Primary (`zod`, `clap`, `cobra`, `httpx`, `express`):** Any-Hit R@5 `0.98`, Full-Set R@5 `0.84`, MRR `0.945`, `0` cross-variant leaks (down from `2`), `inspect_ok` `49/49` View C (excl. disputed `zod_07`), View B2 adjudicated callers `58/58 = 1.0` & strict tests `63/63 = 1.0`.
- **Secondary (`TokenGate`, `10` tasks):** Any-Hit R@5 `1.0`, MRR `0.95`, `inspect_ok` `10/10`.

### C. `v1.6.1` Isolated Live-Stdio Paired Benchmark (`tests/engage_bench_test.rs`, `150` paired runs)
- **Wire byte savings:** `EQ-01` `36.89%`, `EQ-02` `34.80%`, `EQ-03` `3.79%`, `EQ-04` `32.84%`, `BYPASS-01` `11.64%`.
- **Debug latency (`paired` / `aggregate`):** `EQ-01..04` `-62.30%` to `-151.16%` / `-55.89%` to `-124.81%`; `BYPASS-01` `+44.57%` / `+45.75%`.

### D. Post-`v1.6.1` Validation Latency Paired A/B (Windows x64, 25-file repo, alternating `n=25`)
*After replacing redundant `git rev-parse HEAD` / `git status` spawns with pure-Rust `read_git_head()` + `revision_from_changed()`:*
- **OS / Git floors:** `engram --version` `16.74 ms` p50; single `git status --porcelain=v1 -z -uall` `78.72 ms` p50.
- **Clean `validate`:** `114.08 → 111.13 ms` p50 (`-2.59%`, p95 `-17.00%`).
- **Dirty `validate` (1 modified file):** **`316.23 → 156.33 ms` p50 (`-50.56%`, p95 `-47.93%`, paired diff `-152.92 ms`)**.
- **Dirty `validate` with `PATTERN` rule (`1` violation):** **`306.15 → 172.03 ms` p50 (`-43.81%`, p95 `-45.51%`, paired diff `-141.95 ms`)**.

### E. Post-`v1.6.1` Deterministic Agent-Efficiency Harness (`6` scripted tasks, `tiktoken o200k_base`)
*Reproducible zero-cost harness (`engram-eval/tools/agent_efficiency_harness.py`) comparing naive grep+read vs live MCP stdio (`engram_get_context(compact=true)` + `engram_inspect_symbol`):*
- **Tool calls:** `50 → 13` (**`-74.0%`**); **Scripted turns:** `12 → 7`; **Completion & Parity:** **`100%` (`6/6`)**; **Missed impact:** **`0.0%`**; **Tight-budget recovery:** **`1/1`**.
- **Estimated context tokens (`o200k_base`):** Small ~80-line modules showed **`+8.63%` to `+69.98%` overhead** due to fixed JSON framing, while the ~380-line module showed **`-37.8%` reduction (`6,908 → 4,297` tokens)**; aggregate across all 6 tasks: `26,241 → 30,563` (`+16.47%` overhead). **Provider-billed usage: `UNVERIFIED_AT_ZERO_SPEND`.**

---

## 13. Known Limitations

Full tracked register: [`docs/KNOWN_LIMITATIONS_REGISTER.md`](docs/KNOWN_LIMITATIONS_REGISTER.md). Highlights:

- **Indirect-test recall (`LIM-A1`):** Static depth=2 hub suppression keeps direct-test strict precision at `1.0000` at the cost of `3/25` `findings` hop ≥ 2 recall (`13/25` remain visible in `shared_integration_tests`).
- **Windows CLI `validate` floor (`LIM-A2`):** `<= 15 ms` full CLI-spawn target is unreachable on Windows x64 (`~16.7 ms` process spawn + `~78.7 ms` single `git status`).
- **Provider billing unverified (`LIM-A3`):** Zero-spend local harnesses do not prove live LLM billing or reasoning turn savings.
- **Small-file JSON overhead (`LIM-A4`):** Calling both `engram_get_context` and `engram_inspect_symbol` on small (<100-line) files adds framing overhead; prefer single-call `engram_get_context(compact=true, adaptive=true)` on tiny edits.
- **Boundary enforcement ≠ semantic correctness (`LIM-A8`):** Always pair Change Guard with native compilers and test suites.
- **Large TS cold analyze (`LIM-A6`):** `hono`-scale cold analyze takes `~91 s` (warm incremental runs use `file_meta_cache`).
- **Release targets (`LIM-A9`):** No prebuilt Linux ARM64 or Windows ARM64 archives yet.

---

## 14. Roadmap (Shipped vs Planned)

See [`docs/ROADMAP.md`](docs/ROADMAP.md) for full milestones:
- **Published (`v1.6.0`–`v1.6.1`):** 7-language AST/KG engine, scoped resolution & ambiguity parity, Python helper-call constants, explicit `init` mutation contract, lean 5-tool MCP surface, 4-platform Sigstore-attested releases, Node 24 SHA-pinned CI.
- **Prepared for `v1.6.2` (merged on `main` at `af2e927c`, pending release tag):** Post-`v1.6.1` validation latency & MCP schema parity (PR #6), hardened Windows installer UX (PR #7), `1.6.2` version bump (PR #8), opt-in local Efficiency Insights Phases 1–5.1 (PR #9), P1 MCP registry & purge-rollback closure (PR #10), CycloneDX 1.5 JSON SBOM release automation (PR #11), tracker consistency syncs (PRs #12–#13), `InsightsConfig` caching & large-DB SQL read scaling (PR #14 / `LIM-EI4`), and porcelain `-z` rename/copy parsing with fail-closed Git status/diff handling (PR #15).
- **Planned / Proposed:** Live Claude Code `stream-json` trace verification, in-process Git status backend, optional live provider-billed benchmark, compact single-call MCP mode, opt-in coverage-assisted indirect-test attribution, large TS cold-analyze profiling, Linux/Windows ARM64 release targets.

---

## 15. Security, Privacy & Build Provenance

- **100% local-first:** No outbound HTTP requests, telemetry beacons, or code uploads (optional Efficiency Insights stays local in `.engram/insights.db` and is disabled by default).
- **Workspace containment:** MCP file/target inputs reject null bytes, `..` traversal, external absolute paths, and symlink/junction escapes (`validate_workspace_path`).
- **Subprocess safety:** External commands use argument arrays (never shell string interpolation).
- **Installer integrity:** `install.ps1` enforces HTTPS GitHub origins, checks zip entries against path traversal, verifies `SHA256SUMS` fail-closed (integrity, not publisher identity; optional `-VerifyAttestation` runs `gh attestation verify`), holds a per-directory mutex, and aborts if the target `engram.exe` is running on Windows. `install.sh` verifies `SHA256SUMS` fail-closed.
- **Deterministic build & SBOM provenance:** Inspect exact commit, dirty flag, `rustc` version, target triple, linker hash, and fingerprint via `engram --version` or `engram --build-info --json`. Official `v1.6.2+` release tags also generate a locked CycloneDX 1.5 JSON SBOM (`engram-<tag>-sbom.cdx.json`) via pinned `cargo-cyclonedx` `0.5.10`, attach `SHA256SUMS` + `release-manifest.json`, and generate Sigstore build provenance attestations (an SBOM inventories dependencies/licenses and does not constitute a complete security audit).
- **Report security issues:** Open a private security advisory on GitHub (`code-amalps/Engram`).

---

## 16. Development, Testing & Contributing

Requirements: Rust `stable` (Edition `2024`; CI verified on `1.100.1`), Git.

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked
engram guard --base main
```

Contribution expectations:
1. Keep changes scoped and preserve `.engram/` policy integrity (never bypass Change Guard).
2. Add deterministic regression tests under `tests/` for every behavior change or bug fix.
3. Do not fabricate benchmark claims or mix synthetic/local tokenizer counts with provider-billed telemetry.
4. Ensure `fmt`, `clippy -D warnings`, and the relevant test suites pass before opening a PR.

Project history and status: [`docs/PROJECT_TRACKER.md`](docs/PROJECT_TRACKER.md) · [`CHANGELOG.md`](CHANGELOG.md) · [`docs/TESTING_AND_VALIDATION.md`](docs/TESTING_AND_VALIDATION.md).

---

## 17. License

Licensed under the **GNU Affero General Public License v3.0 or later (`AGPL-3.0-or-later`)** — see [`LICENSE`](LICENSE).
