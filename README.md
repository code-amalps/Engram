# Engram

[![License: AGPL v3](https://img.shields.io/badge/License-AGPL_v3-blue.svg)](LICENSE)
[![Built with Rust](https://img.shields.io/badge/Built_with-Rust_1.85%2B-orange.svg)](https://www.rust-lang.org/)
[![Protocol: MCP](https://img.shields.io/badge/Protocol-MCP_stdio-purple.svg)](https://modelcontextprotocol.io/)
[![Version: v1.5.5](https://img.shields.io/badge/Crate-v1.5.5_(R11.8)-green.svg)](Cargo.toml)
[![Tests: 912 Passing](https://img.shields.io/badge/Tests-912_Passing-brightgreen.svg)](docs/PROJECT_TRACKER.md)

**Local engineering memory, AST code intelligence, and change boundary controls for AI coding agents.**

Engram is a standalone, local CLI engine and Model Context Protocol (MCP) server written in Rust. It equips AI coding assistants—including **Cursor, Claude Desktop, VS Code (Copilot / Cline / Roo Code), and Windsurf**—with structural repository intelligence, cross-module dependency graphs, and enforceable change boundaries.

---

## Table of Contents

1. [Product Identity & Value Proposition](#1-product-identity--value-proposition)
2. [Key Architectural Differentiation](#2-key-architectural-differentiation)
3. [Supported Languages & Capabilities](#3-supported-languages--capabilities)
4. [Fast 5-Minute Quickstart](#4-fast-5-minute-quickstart)
5. [Model Context Protocol (MCP) Integration](#5-model-context-protocol-mcp-integration)
6. [Empirical Benchmarks & Token Reduction](#6-empirical-benchmarks--token-reduction)
7. [Change Contracts & Boundary Control](#7-change-contracts--boundary-control)
8. [Engineering Memory (`memory.yaml`)](#8-engineering-memory-memoryyaml)
9. [Security & Privacy Guarantees](#9-security--privacy-guarantees)
10. [Build & Release Identity](#10-build--release-identity)
11. [Architecture Overview](#11-architecture-overview)
12. [Testing & Verification Evidence](#12-testing--verification-evidence)
13. [Known Limitations](#13-known-limitations)
14. [Contributing Guide](#14-contributing-guide)
15. [License & Attribution](#15-license--attribution)

---

## 1. Product Identity & Value Proposition

AI coding agents are highly effective at writing code, but they suffer from three core operational vulnerabilities:
1. **Repository Discovery Amnesia:** Agents waste thousands of prompt tokens iteratively running naive `find`, `grep`, or directory listings, filling prompt context with entire files when only discrete signatures were needed.
2. **Uncontrolled Blast Radius:** Agents frequently introduce unauthorized changes to tangential files, breaking downstream callers or modifying critical configuration files without realizing the cross-module impact.
3. **Forgotten Architectural Decisions:** Crucial architectural patterns and engineering rules established in prior sessions are forgotten once a chat context window closes.

**Engram eliminates these failure modes** by running a 100% local, high-performance intelligence layer directly in your project repository:
- **AST-Grounded Context:** Parses code into discrete AST symbols and dependency relationships using Tree-sitter.
- **Budgeted Context Compilation:** Assembles minimal sufficient context tailored to the task within a strict token budget.
- **Change Contracts & Change Guard:** Locks agent modifications to declared boundaries and validates working tree diffs before commits.
- **Durable Engineering Memory:** Retains Architectural Decision Records (ADRs) across sessions in human-readable YAML.

---

## 2. Key Architectural Differentiation

Engram runs entirely within your development environment. It has **zero cloud dependencies, zero external telemetry, and zero outbound network calls**.

```mermaid
flowchart TD
    subgraph Host ["Developer Environment"]
        Agent["AI Coding Assistant (Cursor / Claude / Copilot / Cline)"]
        CLI["Developer Terminal (engram init / analyze / context)"]
    end

    subgraph Interface ["Local Communication Layer"]
        Stdio["JSON-RPC 2.0 via Stdio"]
        CLIRuntime["CLI Argument Parser (clap)"]
    end

    subgraph Core ["Engram Intelligence Core (Rust 1.85+)"]
        Parser["Tree-sitter Language Analyzers (7 Languages)"]
        GraphEngine["AST Dependency Graph (Schema 2.0.0)"]
        StorageEngine["SQLite WAL Cache (index.db + knowledge_graph.db)"]
        Compiler["Context Compiler & Token Budget Slicer"]
        ContractEngine["Change Contracts & Change Guard"]
        RecoveryEngine["Stateful Recovery (Max 2 Retries)"]
        MemoryStore["Engineering Memory (.engram/memory.yaml)"]
    end

    subgraph Workspace ["Target Repository"]
        SourceFiles["Source Code & Git Working Tree"]
        GitRepo["Git Repository (.git)"]
    end

    Agent <-->|MCP Protocol| Stdio
    CLI <--> CLIRuntime
    Stdio <--> Core
    CLIRuntime <--> Core

    Parser -->|Parse AST| SourceFiles
    StorageEngine <-->|Read / Write| SourceFiles
    ContractEngine <-->|Diff & Rev-Parse| GitRepo
    MemoryStore <-->|Load / Persist ADRs| SourceFiles
```

*For complete technical specifications, see [`docs/architecture.md`](docs/architecture.md).*

---

## 3. Supported Languages & Capabilities

Engram extracts concrete syntax trees and maps directional dependency relationships across 7 primary language families:

| Language Family | Supported Extensions | Extracted AST Constructs | Relationship Extraction Focus |
|---|---|---|---|
| **Rust** | `.rs` | Structs, Enums, Traits, Impl Blocks, Functions, Macros | `use`, `mod`/`pub use`, `Cargo.toml` crate ownership, stdlib (`std::`/`core::`/`alloc::`) isolation, caller/macro/type usage |
| **TypeScript** | `.ts`, `.tsx` | Classes, Interfaces, Types, Functions, Arrow Functions, Methods, Exported Constants | ES `import`/`export *`/namespace barrels, member calls, inheritance, interface implementations |
| **JavaScript** | `.js`, `.jsx`, `.mjs`, `.cjs` | Classes, Functions, Arrow Functions, Methods, Objects | ES/CJS (`exports.*`, `module.exports.*`), `index.js` resolution, call graphs |
| **Python** | `.py` | Classes, Methods, Functions, Decorators, Module Constants | `import`/`from ... import` aliases & re-exports, runtime type checks, inheritance |
| **Go** | `.go` | Structs, Interfaces, Functions, Methods, Packages | `go.mod` directives, receiver/package selector calls, callback argument refs, aliases, structural interface matching |
| **Java** | `.java` | Classes, Interfaces, Records, Methods, Annotations | Package imports, class extensions, interface implementations, Maven/Gradle manifests |
| **C#** | `.cs` | Classes, Interfaces, Structs, Records, Methods, Properties | `.csproj` `<RootNamespace>`, `using` directives, interface implementations, inheritance |

Engram classifies change impact across 7 deterministic categories (`src/impact.rs`):
- `DIRECT`: The target symbol or enclosing definition.
- `TEST`: Test suites asserting against the target (`TESTS`).
- `IMPLEMENTATION`: Struct ↔ Interface structural implementation (`IMPLEMENTS`).
- `CALLER`: Functions or methods invoking the target.
- `IMPORT_DEPENDENT`: Packages or modules importing the target (`IMPORTS`).
- `CONFIGURATION`: Ecosystem manifests and configuration files.
- `HISTORICAL`: Statistically mined Git co-change coupling.

*See [`docs/supported-languages.md`](docs/supported-languages.md) for detailed extraction rules.*

---

## 4. Fast 5-Minute Quickstart

Get Engram running on your project in three commands:

```bash
# 1. Initialize workspace (.engram/ folder, database, .engramignore)
engram init

# 2. Parse AST symbols and construct dependency graph
engram analyze

# 3. Retrieve budget-allocated context for a task
engram context "How does the storage engine handle SQLite WAL migrations?"
```

### Inspect & Verify Health
```bash
# Inspect symbol impact, blast radius, causal provenance, and active contracts
engram inspect add

# Disambiguate colliding symbols across modules/variants via CLI or embedded target syntax
engram graph impact ZodError --file packages/zod/src/v3/ZodError.ts
engram graph query "packages/zod/src/v4/classic/coerce.ts::coerce.string"
engram graph impact v4/classic/coerce.string

# Run environment, Git, database, and parser health checks
engram doctor
```

#### Scoped Query Contract (CLI & MCP)
- **Supported Target Forms:** Bare `<Symbol>` (auto-resolves when unique; prefers production over test/bench files, non-`IMPL` over `IMPL`, and bare top-level definitions over same-named methods), `<path>::<Symbol>`, `<path>::<ns>.<member>`, `<variant>/<module>.<Symbol>`, `file:<path>`, separate MCP `file` parameter (`engram_inspect_symbol` and `engram_get_impact`), and CLI `--file <path>` (`engram graph query` / `engram graph impact`).
- **Explicit Ambiguity & Agent Workflow:** When an unqualified symbol exists in multiple distinct modules (e.g., Zod `v3` vs `v4`, or `v4/classic` vs `v4/mini`), `KnowledgeGraphIndex`, `engram_inspect_symbol`, `engram_get_impact`, and `engram graph query --json` surface deterministic sorted `path::Symbol` candidates so an agent can retry with a qualified `target` or separate `file` scope (`packages/zod/src/v3/ZodError.ts::ZodError` or `file: "packages/zod/src/v3/ZodError.ts"`). Missing symbols inside existing files (`path::NonExistentSymbol`) return explicit errors rather than falling back to file-level targets, and cross-variant `REFERENCES` / hop-2 BFS leaks are isolated via span and import/barrel verification.
- **Residual Scope Differences:** `engram inspect`, `engram graph dependencies`, `reverse-dependencies`, and `explain` take embedded `path::Symbol` / `variant/module.Symbol` targets without a separate `--file` CLI flag.

*For complete step-by-step instructions and exit code definitions, see [`docs/QUICKSTART.md`](docs/QUICKSTART.md).*

---

## 5. Model Context Protocol (MCP) Integration

Engram runs a local Model Context Protocol (MCP) server over standard input/output (`stdio`). By default, `engram mcp` exposes **5 core workflow tools** (`engram_engage`, `engram_get_context`, `engram_inspect_symbol`, `engram_preflight`, `engram_postflight`) to minimize tool-schema overhead; setting `ENGRAM_SPECIALIST_TOOLS=1` (or `ENGRAM_ALL_TOOLS=1`) unlocks the full **17-tool** catalog, and `ENGRAM_ENABLE_TRACE=1` (`ENGRAM_GRAPH_TOOLS=1`) adds `engram_trace_feature` and `engram_graph_explain` (**19 total**):

- **Core Context & Task Planning:**
  - `engram_engage`: Consolidated single-shot engagement: binds baseline, compiles context, evaluates constitution, locks contract.
  - `engram_prepare_task`: Single-shot task preparation: context, rules, boundaries, and contract in one atomic round-trip.
  - `engram_get_context`: Compiles focused context with durable memories and co-change alerts.
- **Graph & Code Intelligence:**
  - `engram_inspect_symbol`: Queries blast radius impact, contract authorization, and memory lookup for a target symbol.
  - `engram_why`: Architectural archaeology: explains rationale, governing decisions, and commit history.
  - `engram_get_impact`: Fast 1-hop reverse dependency and blast radius query.
  - `engram_get_cochanges`: Retrieves historical Git co-change coupling signals.
  - `engram_drift`: Analyzes architectural decision drift, boundary erosion, and scoped staleness.
- **Engineering Memory:**
  - `engram_get_memory`: Retrieves durable architectural decisions, policies, and institutional memory.
  - `engram_record_decision`: Proposes an architectural decision (marked `PROVISIONAL` until human ratification).
  - `engram_ratify_decision`: Explicitly ratifies an architectural decision with human authorization.
- **Boundary Guard & Recovery:**
  - `engram_check_constitution`: Evaluates architectural constitution rules and boundary policies against changed files.
  - `engram_preflight`: Pre-flight handshake: compiles context, checks blast radius, locks Change Contract.
  - `engram_postflight`: Post-flight guard check: evaluates mutation against Change Contract and tests.
  - `engram_recover`: Formulates structured, non-destructive recovery recipe for contract violations (max 2 retries).
- **Diagnostics & Ecosystem:**
  - `engram_doctor`: Runs diagnostic health checks on memory storage, index integrity, and append-only chains.
  - `engram_get_ecosystem`: Detects workspace ecosystem, primary language, manifest dependencies, and build tools.

In addition, Engram provides MCP Resources (`engram://memories`, `engram://constitution`, `engram://contract/active`, `engram://ecosystem`) and MCP Prompts (`engram_preflight_handshake`, `engram_postflight_audit`).

### Client Configuration Snippets

#### Claude Desktop (`claude_desktop_config.json`)
```json
{
  "mcpServers": {
    "engram": {
      "command": "engram",
      "args": ["mcp"]
    }
  }
}
```

#### Cursor IDE (`.cursor/mcp.json`)
```json
{
  "mcpServers": {
    "engram": {
      "command": "engram",
      "args": ["mcp"]
    }
  }
}
```

#### VS Code (Cline / Roo Code MCP Settings)
```json
{
  "mcpServers": {
    "engram": {
      "command": "engram",
      "args": ["mcp"],
      "autoApprove": [
        "engram_get_context",
        "engram_inspect_symbol",
        "engram_why",
        "engram_get_impact",
        "engram_get_memory",
        "engram_check_constitution"
      ]
    }
  }
}
```

*For complete tool schemas, parameter types, and Windsurf setup, see [`docs/MCP_INTEGRATION.md`](docs/MCP_INTEGRATION.md).*

---

## 6. Empirical Benchmarks & Token Reduction

> [!IMPORTANT]
> **Empirical Qualification & Benchmark Audit Disclosure:**
> The token reduction figures documented below represent **independently audited local-tokenizer estimates** verified in Phase 10.3.1.1 using OpenAI's `cl100k_base` tokenizer (`tiktoken` v0.14.0) across **18 paired experimental runs** on the authoritative Engram codebase.
> 
> - **Scope of Measurement:** Figures measure **retrieved source context payload reduction against naive full-file ingestion (Measurement A)**. When modeling complete agent prompts including system instructions, 17 MCP tool schemas, and conversation history (Measurement B), Engram achieves a modeled **~85.0% reduction** in complete agent input tokens (task mean: ~84.0%).
> - **Accounting Standard:** `ESTIMATED_TOKEN_COUNT` (local tokenizer estimation).
> - **Billing Status:** No live LLM provider billing telemetry was accessible (`ACTUAL_TOKEN_USAGE_UNAVAILABLE`); actual billing tokens depend on commercial provider tokenizers, API formatting, and prompt caching.
> - **Audit Status:** Audited and certified with scope limitations in Phase 10.3.1.1 (`BENCHMARK_AUDIT_CERTIFIED_WITH_LIMITATIONS`).

### Phase 10.3.1 Canonical Results Matrix (18 Paired Runs across 6 Tasks)

| Task ID | Task Category & Name | Baseline Mean Input Tokens | Engram Mean Input Tokens | Input Token Reduction (%) | Retrieval Precision Baseline -> Engram | Ground-Truth Context Coverage |
|---|---|:---:|:---:|:---:|:---:|:---:|
| **TASK-01** | Feature Discovery: Preflight Verification | 50,828 | 2,419 | **95.24%** | 60.0% -> 100.0% | 100% Present |
| **TASK-02** | Bug Investigation: Cyclic Dependencies | 61,653 | 2,414 | **96.08%** | 75.0% -> 100.0% | 100% Present |
| **TASK-03** | Small Feature: Token Budget Estimation | 45,591 | 2,410 | **94.71%** | 75.0% -> 100.0% | 100% Present |
| **TASK-04** | Cross-Module Change: Rule Violation Propagation | 29,881 | 2,410 | **91.93%** | 75.0% -> 100.0% | 100% Present |
| **TASK-05** | Refactoring: Incremental Invalidation Cache | 33,441 | 2,066 | **93.82%** | 66.7% -> 100.0% | 100% Present |
| **TASK-06** | Regression Investigation: Junction Symlink Policy | 27,446 | 2,064 | **92.48%** | 66.7% -> 100.0% | 100% Present |
| **AGGREGATE** | **Overall 18-Run Summary** | **41,473** | **2,297** | **Median: 94.26% (Mean: 94.04%)** | **69.7% -> 100.0%** | **100% Present** |

### Cross-Repository Graph, Retrieval & Impact Validation (R11.2 / R11.3)

Evaluated offline with zero network calls on **50 frozen tasks across 5 independent third-party repositories** (`encode/httpx`, `colinhacks/zod`, `clap-rs/clap`, `spf13/cobra`, `expressjs/express`; sensitivity `N=49` excluding disputed task `zod_07` noted separately) plus **10 separate secondary tasks** on owner repository `TokenGate` (`o200k_base` local tokenizer for payload estimates; no provider billing telemetry, no LLM calls, and 5 sealed holdout repositories untouched):

| Metric (Primary Third-Party N=50) | Frozen R10.5 Baseline | R11.2 (`main`) | R11.3 (`r11-3-precision-closure`) | Verified Notes |
|---|:---:|:---:|:---:|---|
| Retrieval Any-Hit Recall@5 (`1200` budget) | 0.96 | 0.98 | **0.98** | `49/50` tasks hit >=1 gold file in top 5 |
| Retrieval Full-Set Recall@5 (`1200` budget) | 0.78 | 0.84 | **0.84** | Test/support demotion preserves implementation files |
| Retrieval MRR (`engram_get_context`) | 0.7147 | 0.9450 | **0.9450** | `+0.2303` MRR improvement vs Stage C |
| Direct Caller Recall / Precision (micro) | 0.4769 / 0.3010 | 0.7231 / 0.4273 | **0.7077 / 0.4466** | Cobra Go calls `0 -> 2,622`; `0` false externals |
| Direct Test Strict Recall / Precision (micro) | 0.3125 / 0.0469 | 0.7292 / 0.4268 | **0.7500 / 0.4500** | `clap` strict test precision `0.4167 -> 0.5556`; indirect test R/P `0.40 / 0.6667` |
| `engram_inspect_symbol` Success (`N=50` / excl. `zod_07`) | 35/50 (70%) | 49/50 (100% of N=49) | **49/50 (100% of N=49)** | `0` payload truncations; `100%` language accuracy |

- **Per-repository R11.3 pass summary:** `encode/httpx` (`9/9` gates), `spf13/cobra` (`8/8` gates; `1.00` strict test recall & precision), `clap-rs/clap` (`6/6` R11.1 gates), and separate secondary `TokenGate` (`5/5` gates) pass all R11.1 targeted gates; `expressjs/express` passes `8/9` (`MRR=1.0`, `R@5=1.0`); `colinhacks/zod` retains `9/9` inspect excl. `zod_07` and `0.107 <= 0.12` ambiguous ratio (remaining precision/latency caveats detailed in [Known Limitations](#13-known-limitations)).
- **R11.4 Evaluation Integrity & Sensitivity Audit:** Independent re-verification of all `101` R11.3 precision false positives (`57` callers + `44` strict tests) attributes `39/57` caller FPs to scorer defects (`15` `gq_file`/`tfile` sibling confluence, `24` Rust type/impl `REFERENCES` merged into callers), `42` across callers/tests to omitted/misclassified frozen Stage B ground truth, `11` to shared-regression/spec ambiguity, and `9` (`zod_08`/`zod_09`/`zod_10`) plus `2` (`zod_05`) to genuine TypeScript symbol-collision and module-constant gaps. With frozen GT untouched, fixing only the scorer's entity matching raises `direct_callers_all` precision from `46/103` (`0.4466`) to `44/86` (`0.5116`); under adjudicated sensitivity it reaches `56/60` (`0.9333`; conservative `56/84 = 0.6667`) callers and `63/68` (`0.9265`; conservative `63/80 = 0.7875`) strict tests.
- **R11.5 TypeScript Symbol Resolution & Constant Remediation (`r11-5-typescript-resolution`):** Added module-scoped symbol resolution (`path::Symbol`, `variant/module.Symbol`, `--file <path>`), explicit multi-module ambiguity reporting (`ZodError` v3/v4, `coerce.string` classic/mini, `ZodObject` v3/v4), bare top-level function preference parity (`toJSONSchema`), and TypeScript module-constant extraction/usage references (`globalRegistry` from `from-json-schema.ts` & `to-json-schema.ts` on `zod_05`). Under unscoped frozen View A (`N=50`), `direct_caller_precision = 0.4545` (`0.6923` recall), `direct_test_strict_precision = 0.5373` (`0.7500` recall), `inspect_symbol_success_excl_disputed = 0.9388` (`46/49`, failing explicitly on `zod_08`/`zod_09`/`zod_10` when unscoped), while scoped CLI resolution cleanly isolates every target (`0` cross-variant leaks) and View B2 adjudicated sensitivity reaches `56/56` (`1.0`) callers and `55/55` (`1.0`) strict direct tests.
- **R11.6 Query Contract & Prospective View C (`r11-6-query-contract`):** Audited symbol lookup semantics across library/CLI/MCP and ran a separate prospective View C evaluation (`46` unchanged + `4` grounded qualifications `zod_08`, `zod_09`, `zod_10`, `clap_06`; `0` unresolved scope; `zod_07` unchanged). In View C, `4/4` qualified tasks resolve (`inspect_symbol_success_excl_disputed = 49/49 = 1.0`, `direct_caller_recall = 0.7077`, `direct_caller_precision = 0.4510`, `direct_test_strict_precision = 0.4800`), while `KnowledgeGraphIndex` yields `0` cross-variant leaks and legacy `impact.rs` BFS (`engram_inspect_symbol`) exhibited `2` residual cross-variant/module leaks. Original View A metrics remain unchanged (`NOT_MET`), and View C is prospective rather than frozen release acceptance.
- **R11.7 Scoped Impact Isolation & MCP Query Parity (`r11-7-scoped-impact-mcp`):** Closed all R11.6 scoping/parity gaps: span- and import/barrel-isolated `impact.rs` BFS (reducing View C `total_cross_variant_or_module_leaks` from `2` to **`0`**, raising View C `engram_inspect_symbol` `direct_impact` precision `0.2277 -> 0.2550` and `indirect_impact` recall `0.0 -> 0.2812`), blocked `file::MissingSymbol` file fallbacks (`LCASE-5`), added optional `file` scoping + bare-collision parity across MCP `engram_inspect_symbol` and `engram_get_impact`, and emitted structured stdout JSON ambiguity objects on `engram graph query --json`. Verified `7/7` real-repo Zod & Clap LCASE/MCP parity gates while View A (`0.9388` inspect / `0.4545` caller P / `0.6923` caller R / `0.5373` strict test P) remains unchanged under unscoped frozen Stage B queries and View C under frozen Stage B GT reports `49/49` inspect (`1.0`), `0.7077` caller recall, and `0.4800` strict-test precision (`6/6` `zod_09` & `2/2` `zod_08` classic/v3 tests independently adjudicated in R11.4 as omitted/misclassified frozen Stage B GT).
- **R11.8 P9 Protocol Finalization & Release Readiness Review (`r11-8-p9-protocol-review`, zero Rust edits):** Independently audited R11.7 code changes, verified all `7/7` real-repo LCASE/MCP parity assertions, and bit-exact reproduced every R11.7 View A, View B1, View B2, View C, and `TokenGate` metric (`0` discrepancies). Formalized non-mixing evaluation separation across frozen **View A** (`7/12`, `NOT_MET`), **View B1** (`45/82 = 0.5488` callers, `36/67 = 0.5373` strict tests under frozen GT), **View B2** diagnostic sensitivity including mandatory excluded counts and conservative FP bounds (`56/82 = 0.6829` callers [`excl=26`], `55/67 = 0.8209` strict tests [`excl=12`] on View A raw; `58/84 = 0.6905` callers and `63/75 = 0.8400` strict tests on View C raw), and prospective **View C** (`10/12` frozen scorer; `49/49 = 1.0` inspect excl. `zod_07`; `12/12` under View B2 bounds). Branch integration (`R11.5`–`R11.8` into `main`) awaits owner approval (NOT merged or released), and **P9** sealed holdouts (`psf/requests`, `honojs/hono`, `tokio-rs/bytes`, `go-chi/chi`, `fastify/fastify`) remain **`BLOCKED`** under the finalized offline P9 spec pending explicit owner authorization.

*For complete methodology, paired comparison scripts, and replication commands, see [`docs/benchmarks.md`](docs/benchmarks.md) and [`docs/PROJECT_TRACKER.md`](docs/PROJECT_TRACKER.md).*

---

## 7. Change Contracts & Boundary Control

Change Contracts enforce architectural discipline during agent coding sessions.

```mermaid
stateDiagram-v2
    [*] --> Proposed: engram_preflight
    Proposed --> Active: Agent accepts boundary
    Active --> Validated: engram_postflight (diff within bounds)
    Active --> Violated: engram_postflight (unauthorized files edited)
    Violated --> Active: Boundary amendment approved
    Violated --> Reverted: engram_recover recipe applied
    Validated --> [*]: Commit & merge
    Reverted --> [*]: Reset unapproved edits
```

- **Git Baseline Lock:** Locks the active Git commit SHA upon contract creation (`git rev-parse HEAD`).
- **Working Tree Inspection:** Evaluates the current Git diff against declared `planned_files` and `forbidden` patterns.
- **Stateful Automated Recovery:** When a boundary breach occurs, `engram_recover` emits a Git-compatible repair recipe with a strict **maximum of 2 retry attempts** to prevent hallucination loops. Engram never modifies user code directly.

*See [`docs/change-contracts.md`](docs/change-contracts.md) for detailed contract workflows.*

---

## 8. Engineering Memory (`memory.yaml`)

Engram captures and preserves long-term architectural rationale in human-readable YAML (`.engram/memory.yaml`), checked into version control alongside code:

```yaml
schema_version: "1.0.0"
decisions:
  - id: "ADR-001"
    title: "Use SQLite WAL for persistent symbol storage"
    date: "2026-03-15"
    author: "Amal P S"
    status: "Accepted"
    scope:
      - "src/storage.rs"
      - "src/analyzer.rs"
    rationale: "WAL mode allows concurrent read queries from multiple MCP tool calls while background indexing writes without database lock contention."
    superseded_by: null
```

When an agent compiles context via `engram_get_context` or `engram_engage`, Engram automatically includes active ADRs governing the touched files.

---

## 9. Security & Privacy Guarantees

Engram is engineered from the ground up for strict corporate and enterprise privacy:
- **100% Local Execution:** No cloud servers, no outbound network requests, and zero telemetry crates in `Cargo.toml`.
- **Targeted Secret Redaction:** Regex-based filtering automatically replaces sensitive key-value pairs (API keys, passwords, bearer tokens) with `[REDACTED]` prior to SQLite caching.
- **Tiered Ignore Policies:** Automatically respects universal safety exclusions, `engram.yaml`, `.engramignore`, and `.gitignore`, pruning excluded files during traversal before parsing.
- **Symlink & Junction Boundary:** Configured with `follow_links(false)` and canonical boundary containment checks to reject directory traversal loops and symlink escapes.

*See [`docs/SECURITY_AND_LIMITATIONS.md`](docs/SECURITY_AND_LIMITATIONS.md) for full security disclosures.*

---

## 10. Build & Release Identity

- **Crate Version:** `1.5.5` ([`Cargo.toml`](Cargo.toml), Rust edition `2024`, Rust 1.85+)
- **Integrated `main` Branch:** `7e991563e4bae56bf72934ee384ab42e271b004a` (R11.2 binary `target/release/engram.exe`, SHA-256 `0FDDE7784D02E5661ED74C02F7A0BEA501D2E855A88190CDC791F7259652D563`; R11.5–R11.8 remain unmerged pending owner review)
- **R11.8 P9 Protocol & Release Review Branch (`r11-8-p9-protocol-review`):** Documentation & protocol finalization branch (`0` Rust changes from `r11-7-scoped-impact-mcp@5a2d955`); inherits verified R11.7 binary `target/release/engram.exe` SHA-256 `C3CFD92082B94C20954EA936AAC40AF1A7C087061F513D380429BB4C08DDF7A7`
- **R11.7 Scoped Impact & MCP Parity Branch (`r11-7-scoped-impact-mcp@5a2d955`):** Windows x64 binary `target/release/engram.exe`, SHA-256 `C3CFD92082B94C20954EA936AAC40AF1A7C087061F513D380429BB4C08DDF7A7` (local unpushed branch)
- **R11.6 Query Contract Branch (`r11-6-query-contract@a110ca2`):** Windows x64 binary SHA-256 `576FDD5410223B36D1713E1653029B63BEFD3C43532AF572489DDB4532F06F09`
- **R11.5 TypeScript Remediation Branch (`r11-5-typescript-resolution@db60328`):** Windows x64 binary SHA-256 `6F1814828270FC80EC4417D13DEF7E5E0F9EC3DC88C98AD86A81B9AA5F2AC06C`
- **R11.3 Precision Closure Branch (`r11-3-precision-closure@5e04b24`):** Windows x64 binary SHA-256 `DE5C5840CA1BC6F36DC32887C6A1CB37C3B9F88D657FE040C3CE63C4DEA8CAE3`
- **Historical Public Tag (`v1.5.5-rc2` Preview):** [`v1.5.5-rc2`](https://github.com/code-amalps/Engram/releases/tag/v1.5.5-rc2) (`b5c63d606e8c1bf89e9b89278f36d7eb1b02ea61`, `engram-preview-v1.5.5-rc2-windows-x64.zip` SHA-256 `92B4FE6F7358920F3650782EB43BE70D4A64D7927D25A2C26E412741CAC3751D`)

### Build & Checksum Verification
```powershell
cargo build --release --locked
(Get-FileHash -Algorithm SHA256 .\target\release\engram.exe).Hash
```

*For installation and PATH setup, see [`docs/INSTALLATION.md`](docs/INSTALLATION.md).*

---

## 11. Architecture Overview

Engram's modular architecture separates concerns across discrete Rust subsystems:
- **`analyzer.rs`, `ast_deps.rs`, `go_parser.rs`, `java_parser.rs`:** Multi-language Tree-sitter AST parsing, AST import/re-export/alias/constant extraction, and workspace manifest ownership across 7 language families.
- **`knowledge_graph.rs` & `impact.rs`:** Schema 2.0.0 dependency graph supporting multi-hop blast radius traversal, tiered test-impact classification (`Direct`, `Indirect`, `SharedIntegration`), and impact-cone separation.
- **`storage.rs`:** SQLite WAL engine persisting file, symbol, and graph indexes under the per-project local cache directory (`%LOCALAPPDATA%\Engram\cache\<project_id>\` on Windows, with repo metadata in `.engram/`).
- **`incremental.rs`:** Two-tier invalidation combining `mtime` and metadata fast-checks (`ensure_fresh`) with SHA-256 content hashing.
- **`compiler.rs` & `budget.rs`:** Lexical BM25 ranking, 1-hop graph context expansion, test/support demotion, and tiered token budget packing.
- **`contract.rs`, `hook.rs` & `recovery.rs`:** Working tree Git diff inspection, pre-commit hooks, boundary enforcement, and bounded 2-attempt recovery recipes.
- **`mcp.rs`:** Stdio JSON-RPC 2.0 protocol handler exposing the 5 default core tools, 17 specialist tools (`ENGRAM_SPECIALIST_TOOLS=1`), and 2 trace tools (`ENGRAM_ENABLE_TRACE=1`).

*See [`docs/architecture.md`](docs/architecture.md) for full subsystem documentation.*

---

## 12. Testing & Verification Evidence

Engram maintains automated unit, integration, and cross-repository verification:
- **Post-Edit Cargo Suite (`912 passed; 0 failed`):** Verified on `r11-7-scoped-impact-mcp` across `87` executable Rust test targets plus `Doc-tests` (`src/lib.rs` `29/29`, `src/main.rs` `40/40`, plus `85` `tests/*_test.rs` suites including `r10_1`–`r10_5`, `r11_x_p1`–`r11_x_p6`, `r11_3_precision_closure_test`, `r11_5_typescript_resolution_test`, `r11_6_query_contract_test`, and `r11_7_scoped_impact_mcp_test`, skipping `1` long-running 300-process live stdio benchmark script `test_rigorous_30_run_live_stdio_benchmark`). `cargo fmt --check` (on modified/added R11.7 files) and `cargo clippy --no-deps --locked --all-targets` both exit `0`.
- **R11.7 Scoped Impact Isolation & MCP Parity Validation:** Verified `4/4` integration suites in `tests/r11_7_scoped_impact_mcp_test.rs`, `9/9` non-side-effecting R11.4 Python scorer tests, `7/7` real-repo Zod & Clap LCASE/MCP parity checks (`0` cross-variant leaks in View C vs `2` in R11.6), unchanged `N=50` frozen View A (`+10` TokenGate), and `N=50` prospective View C (`5/5` holdouts untouched; see Section 6 and [`docs/PROJECT_TRACKER.md`](docs/PROJECT_TRACKER.md)).
- **R11.8 Protocol Audit & Metric Reproduction:** Confirmed `0` Rust source/test modifications relative to `r11-7-scoped-impact-mcp`, re-verified `cargo fmt --check` and `cargo clippy --no-deps --locked --all-targets` (`exit 0`), independently reproduced all View A/B1/B2/C metrics (`0` diffs), restored mandatory View B2 conservative FP bounds & `excluded_count`, and finalized the offline P9 specification (`5/5` holdouts remain pristine).
- **Historical Release Records:** Phase 10.1–10.3 evidence and checksum registries remain preserved in [`docs/TESTING_AND_VALIDATION.md`](docs/TESTING_AND_VALIDATION.md).

---

## 13. Known Limitations

1. **Cross-Language Precision & Type-Inference Ceilings:** Static AST resolution does not perform full language-server type inference:
   - In TypeScript monorepos with overloaded functions, parallel API versions (`v3` vs `v4`, `classic` vs `mini`), and `export *` barrels (e.g. `colinhacks/zod`), `3,342 / 32,551` (`10.27%`) edges remain `AMBIGUOUS`. R11.5 eliminates silent cross-variant merges by enforcing explicit ambiguity on unqualified bare names (`zod_08` `ZodError`, `zod_09` `coerce.string`, `zod_10` `ZodObject`) and resolving accurately with `path::Symbol`, `variant/module.Symbol`, or `--file <path>`, while restoring `zod_05` module-constant references (`from-json-schema.ts`, `to-json-schema.ts` -> `globalRegistry`). Because the frozen Stage B validation harness issues unqualified bare `engram_inspect_symbol` and `graph impact` queries on those three multi-variant Zod tasks, View A unscoped `inspect_symbol_success_excl_disputed` is `46/49` (`0.9388`) and `direct_caller_recall` is `45/65` (`0.6923`).
   - Under frozen Stage B scoring (`View A`), global micro `direct_caller_precision = 0.4545` (`0.6923` recall) and `direct_test_strict_precision = 0.5373` (`0.7500` recall); R11.4 traced most residual Go/JS/Python/Rust View A precision drag to frozen scorer `gq_file` confluence (`15` FPs), Rust type/impl `REFERENCES` merged into callers (`24` FPs), and omitted Stage B GT entries (under R11.4 adjudicated View B2 sensitivity on View A raw, R11.7 achieves `56/56 = 1.0` non-penalty / `56/82 = 0.6829` conservative callers and `55/55 = 1.0` non-penalty / `55/67 = 0.8209` conservative strict direct tests; View C raw reaches `58/84 = 0.6905` conservative callers and `63/75 = 0.8400` conservative strict tests).
2. **CLI & MCP Ambiguity/Scoping Surface Conventions:** Top-level CLI `engram impact <target>`, `engram inspect <target>`, and secondary graph subcommands (`call-path`, `trace`, `dependencies`, `reverse-dependencies`, `explain`) accept embedded `path::Symbol` / `variant/module.Symbol` qualifiers rather than a standalone `--file` flag (`engram graph query` and `engram graph impact` accept `--file`). Over MCP, `engram_inspect_symbol` surfaces bare collisions as an explicit tool error (`isError: true`), whereas `engram_get_impact` (`guard::impact` schema) returns `isError: false` with `"ambiguous": true`, sorted `"ambiguous_candidates"`, and empty `"reverse_dependencies"`; `engram_get_impact` is registered under `ENGRAM_SPECIALIST_TOOLS=1` (`all_tools_definitions`) rather than the 5 default core tools.
3. **Non-Code Files:** Markdown, JSON, YAML, and script assets are discovered for context/config awareness rather than AST symbol graph parsing (`engram analyze` skips unsupported non-code files).
4. **Platform Packaging & Compiler Warnings:** Source builds work across desktop Rust `1.85+` toolchains (`cargo build --release --locked`), while release archives target Windows x64 first; `cargo clippy --no-deps` exits `0` with pre-existing lint warnings in legacy parser/build helpers.
5. **Sealed Holdout Confirmation Pending:** Confirmatory P9 evaluation on 5 sealed holdout repositories (`psf/requests`, `honojs/hono`, `tokio-rs/bytes`, `go-chi/chi`, `fastify/fastify`) is specified under R11.8 (`engram-eval/reports/r11_8_p9_execution_spec.md`) and remains **`BLOCKED`** pending owner integration decision (`R11.5`–`R11.8` merge into `main`) and explicit P9 authorization (`CP-1`–`CP-3`).

*See [`docs/SECURITY_AND_LIMITATIONS.md`](docs/SECURITY_AND_LIMITATIONS.md) for security model and configuration disclosures.*

---

## 14. Contributing Guide

We welcome contributions! To build and test Engram locally:

```bash
# Clone the repository
git clone https://github.com/code-amalps/Engram.git
cd Engram

# Compile in debug mode
cargo build

# Run formatting, clippy, and tests
cargo fmt --check
cargo clippy
cargo test
```

*See [`docs/contributing.md`](docs/contributing.md) for code style, Tree-sitter analyzer integration, and pull request guidelines.*

---

## 15. License & Attribution

Engram is free software licensed under the **[GNU Affero General Public License v3.0 or later (AGPL-3.0-or-later)](LICENSE)**.

All 114 third-party dependencies utilize permissive open-source licenses (MIT, Apache-2.0, BSD, Unicode-3.0, Zlib). Full license texts and copyright notices are documented in **[`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md)**.

### Corresponding Source Availability (AGPL Section 6(d))
In accordance with AGPL-3.0 Section 6(d), machine-readable Corresponding Source is publicly available at:
- **Release Tag:** [`https://github.com/code-amalps/Engram/tree/v1.5.5-rc2`](https://github.com/code-amalps/Engram/tree/v1.5.5-rc2)
- **Authoritative Commit:** [`https://github.com/code-amalps/Engram/tree/b5c63d606e8c1bf89e9b89278f36d7eb1b02ea61`](https://github.com/code-amalps/Engram/tree/b5c63d606e8c1bf89e9b89278f36d7eb1b02ea61)
- **Source Code Archive:** [`https://github.com/code-amalps/Engram/archive/refs/tags/v1.5.5-rc2.zip`](https://github.com/code-amalps/Engram/archive/refs/tags/v1.5.5-rc2.zip)
