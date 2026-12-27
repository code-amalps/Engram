# Changelog

All notable changes to the Engram project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

> **Important Disclosure on Performance Claims:**  
> Live LLM coding-agent token-reduction and execution-speed improvements have **not** yet been validated through a completed, accepted four-arm live benchmark. Performance metrics reported in synthetic microbenchmarks (`engram bench`) reflect deterministic fixture suites and must not be extrapolated to arbitrary live coding tasks.

---

## [Unreleased]

---

## [1.6.2] - 2026-12-27

### Changed
- **Validation Hot-Path Optimization (`src/storage.rs`, `src/git.rs`, `src/guard.rs`):** Added pure-Rust `read_git_head()` (`.git` dir, `gitdir:` linked worktrees, `commondir`, loose refs, `packed-refs`, detached SHA-1/SHA-256 HEADs, `Component::Normal` ref-path validation, with `git rev-parse HEAD` fallback) and `revision_from_changed()` reusing already-fetched `actual` changed files inside `guard::impact_with_task_data()`. Alternating paired A/B benchmark (Windows x64, 25-file repo, `n=25`): dirty `validate` p50 `316.23 → 156.33 ms` (`-50.56%`, p95 `-47.93%`, paired diff `-152.92 ms`), dirty `validate` with `PATTERN` rule `306.15 → 172.03 ms` (`-43.81%`, p95 `-45.51%`, paired diff `-141.95 ms`), clean `114.08 → 111.13 ms` (`-2.59%`).
- **Windows Installer UX & Security Hardening (`install.ps1`, `tests/installer_safety_test.ps1`, `docs/WINDOWS_INSTALLATION.md`, `docs/INSTALLATION.md`, `README.md`, `extensions/vscode/README.md`):** Unified Quick / Pinned / Custom-Directory commands using `& ([scriptblock]::Create((irm ...)))`, replaced terminal-closing `exit 1` with `throw`, removed hardcoded `v1.5.2` fallback, added `-Uninstall`, `-NoPathUpdate`, `-PrependPath`, `-VerifyAttestation` (optional Sigstore verification via `gh`), `$env:ENGRAM_VERSION`, TLS 1.2 guard, `$ProgressPreference = 'SilentlyContinue'`, HTTPS GitHub host allowlist, pre-extraction zip-slip/rooted-entry/zip-bomb/duplicate-exe checks, per-directory mutex, drive-root rejection, token redaction, `REG_EXPAND_SZ`-preserving User `PATH` updates, and `PATH` conflict detection. Verified on Windows PowerShell `5.1.26100.10248` (`31/31` offline real-execution suite + live `v1.6.1` `-VerifyAttestation` Sigstore check, `v1.6.0 → v1.6.1` upgrade, lock protection, uninstall/reinstall).
- **Documentation Modernization (`README.md`, `docs/KNOWN_LIMITATIONS_REGISTER.md`, `docs/ROADMAP.md`, `docs/MCP_INTEGRATION.md`):** Modernized root `README.md` with accurate `derived_symbols.db` + `knowledge_graph.db` cache layout, executed quick-start output, separated benchmark categories, and honest `UNVERIFIED_AT_ZERO_SPEND` disclosure. Corrected MCP parameter-name drift (`file_path`, `by`, `files`) and tool-surface counts (`5` core / `17` `--all-tools` / `19` with trace) in `docs/MCP_INTEGRATION.md`.

### Fixed
- **MCP `--all-tools` Schema Parity (`src/mcp.rs`):** Added missing `compact`, `detail_level`, `symbols`, `adaptive`, and `max_bytes` schema properties to `all_tools_definitions()` for `engram_get_context` matching `core_tools_definitions()`.
- **Preflight Impact Hygiene (`src/flywheel.rs`):** Filtered bare and dotted external/stdlib tokens (e.g. `startswith`, `os.path.join`) from `predicted_impact_paths` and added `!ent.is_external` filtering in `cone.all_entities()`.
- **Ecosystem Empty-State UX (`src/printer.rs`):** Prints supported manifest types when `engram ecosystem` detects no package manifest.

### Added
- **Regression Suite (`tests/post_v161_closure_test.rs`):** Covers `read_git_head()`, `revision_from_changed()` invalidation/recovery/concurrent edits, `engram_get_context` schema parity, `preflight` external token filtering, and `hub_test_fanin >= 3` tier isolation.
- **Deterministic Agent-Level Efficiency Harness (`engram-eval/tools/agent_efficiency_harness.py`):** Zero-cost local benchmark (`tiktoken` `o200k_base` / `cl100k_base`) with `--provider-telemetry` JSONL ingestion schema. On 6 scripted tasks: tool calls `-74.0%` (`50 → 13`), turns `12 → 7`, `100%` completion & parity, `0.0%` missed impact, `1/1` tight-budget recovery; ~380-line module `-37.8%` est. tokens (`6,908 → 4,297`), small ~80-line modules `+8.63%` to `+69.98%` framing overhead (aggregate `+16.47%` overhead).

### Disclosed Remaining Limitations
- **Indirect-test recall:** P9 View C `findings` hop ≥ 2 remains `3/25 = 0.12` (`50%` P); conservative hub-test suppression is retained to preserve `1.0000` strict direct-test precision.
- **Validation latency floor:** Windows x64 full CLI-spawn floor is `~95.46 ms` (`~16.74 ms` startup + `~78.72 ms` `git status`); the `<= 15 ms` full CLI-spawn target remains unmet and deferred (requires an in-process git backend).
- **Small-file framing overhead:** On the 6-task scripted harness, small ~80-line modules incur `+8.63%` to `+69.98%` token overhead (aggregate `+16.47%`).
- **Provider-billed token savings:** Commercial LLM provider-billed usage remains **`UNVERIFIED_AT_ZERO_SPEND`**.
- **Windows installer limitations:** PowerShell 7 (`pwsh`) was not locally installed for live execution (verified on Windows PowerShell `5.1.26100.10248`), and `install.ps1`/`engram.exe` are not yet Authenticode-signed (optional `-VerifyAttestation` checks Sigstore provenance via `gh`).
- **Release workflow prose (deferred governance PR):** Stale descriptions in `.github/workflows/release.yml` lines `213` (`post-v1.4.0`) and `302` (`>6× warm analysis speedup`) were intentionally left unmodified in this release branch because `.github/workflows/*` changes trigger `GUARD-CONST-001` and require separate owner-ratified governance approval.
- **Dependencies & License:** Zero external dependency changes relative to `v1.6.1` (`AGPL-3.0-or-later`).

---

## [1.6.1] - 2026-12-23

### Fixed
- **Cross-Platform Compile, Portability & Clippy CI Backlog (PR #4):** Added `#[cfg(windows)]` guard on `tests/security_boundary_audit_test.rs` Scenario 10 (`get_short_path`), cleared all `478` local / `474` CI Clippy warnings (`0` warnings under `rustc`/`clippy 1.100.1`, zero crate/module-level suppressions), made `find_build_script_binary()` layout-agnostic for Cargo `1.100.1` `build-dir` v2 (`target/<triple>/release/build/engram/<hash>/out/...`) across 4 build-identity test suites, switched `tests/phase10_1_dependency_graph_test.rs:1122` to `env!("CARGO_BIN_EXE_engram")`, and fixed `src/discovery.rs::normalize_path()` to strip a leading `\\?\` prefix before canonicalizing when the literal path does not exist (resolving macOS `/var` → `/private/var` symlink failure in Scenario 8).
- **Indirect-Test Domain-Match Consistency (`src/knowledge_graph.rs`):** Aligned `collect_impact_bfs_from_seeds` with `classify_test_impact_with_scope` so `domain_match` takes precedence over `test_shared_regression_usage` / `test_shared_file_target` when building `findings`, without relaxing hub-test suppression (`direct_tests` strict precision remains `1.0000`).
- **Validation Hot-Path Overhead (`src/guard.rs`):** Eliminated eager `git_changed()` spawning (`.unwrap_or` → `.unwrap_or_else`), redundant SQLite opens, and wasted `ensure_fresh()` walks in `validate()`. Paired A/B median (host under load): `validate_real_task` `786.94 → 217.17 ms` (`-72.4%`, p95 `-79.1%`), `validate_unknown_task` `300.72 → 225.89 ms` (`-24.9%`, p95 `-43.5%`).

### Added
- **Explicit Initialization Mutation Contract (`src/main.rs`):** Added `engram init --read-only` (zero workspace mutations) and `engram init --no-engramignore` (restricts creation to `.engram/`), plus explicit `mode`, `mutated`, `authorized_files`, `planned_files`, `created_files`, and `preserved_files` JSON output. Pre-existing user files are never overwritten.

### Changed
- **GitHub Actions Node 24 Pinning (PR #5, Owner-Ratified `2026-12-23`):** Upgraded and SHA-pinned all `17/17` `uses:` references across `.github/workflows/{ci,engram-guard,release}.yml` (`actions/checkout@v7.0.1`, `actions/cache@v6.1.0`, `actions/upload-artifact@v7.0.2`, `actions/download-artifact@v8.0.2`, `actions/attest-build-provenance@v4.2.2`, `softprops/action-gh-release@v3.1.0`, `dtolnay/rust-toolchain@e3de266d...`). Upstream `action.yml` runtimes verified (`node24` or `composite` wrapping `node24`). Zero policy, permission, trigger, checksum, or attestation weakening.

### Verification & Disclosed Partial Limits
- **PR #4 CI (`3a7e1bdd`, runs `51318920058` / `51318920081`):** `7/7` green (`Enforce Change Guard Policies` `0` findings, `Lint & Format Check`, `Linux Musl`, `Linux glibc`, `Windows MSVC`, `macOS Intel`, `macOS Apple Silicon`).
- **Live-Stdio Paired Benchmark (`tests/engage_bench_test.rs`, isolated via `ENGRAM_BENCH_RAW_RESULTS_OUT`):** `5/5` passed (`150` paired runs / `300` execs); wire savings `EQ-01` `36.89%`, `EQ-02` `34.80%`, `EQ-03` `3.79%`, `EQ-04` `32.84%`, `BYPASS-01` `11.64%`; debug latency (`paired` / `aggregate`): `EQ-01..04` `-62.30%` to `-151.16%` / `-55.89%` to `-124.81%`, `BYPASS-01` `+44.57%` / `+45.75%`. Provider-billed token/turn/tool-call savings remain **`UNVERIFIED_AT_ZERO_SPEND`**.
- **Partial / Known Limits:** `indirect_tests` P9 View C recall remains `3/25 = 0.12` (hub suppression retained to preserve `1.0000` direct-test strict precision); unthrottled Windows x64 full CLI-spawn `validate` floor is `~52.16 ms` (`10.15 ms` startup + `42.01 ms` `git status`), so the `<= 15 ms` target remains unmet and deferred as future work (in-process git backend).
- **Dependencies & License:** Zero external dependency changes relative to `v1.6.0` (`AGPL-3.0-or-later`, `114` external deps).

---

## [1.6.0] - 2026-12-22

### Engram v1.6.0 Stable Release

#### Added
- **Module-Scoped Symbol Resolution & Explicit Ambiguity (R11.5–R11.7):** `path::Symbol`, `variant/module.Symbol`, and `--file <path>` support across CLI (`engram graph query`/`impact`) and MCP (`engram_inspect_symbol`, `engram_get_impact`), structured stdout JSON ambiguity on `engram graph query --json`, and blocking `path::MissingSymbol` file-node fallbacks.
- **Cross-Language Extraction & Ownership Improvements (R11.3–R11.5):** Rust `std::`/`core::`/`alloc::` stdlib isolation, `utils.rs` helper role classification, `benches/` exclusion, Go exported callback argument refs, and TypeScript `UPPER_SNAKE_CASE`/exported constant reference indexing (`globalRegistry`).
- **Python Helper-Call Module Constants (R13-Rem):** Indexes `UPPER_SNAKE_CASE` module-level constants initialized via simple zero-arg/const-arg helper calls (e.g. `DEFAULT_TIMEOUT = get_default_timeout()`, `DEFAULT_CONFIG_PATH = paths.where()`) while continuing to exclude class aliases (`ALIAS_TARGET = HelperClass`), lowercase variables (`logger = build_logger()`), and dynamic-argument calls.

#### Changed
- **Scoped Impact Isolation (`src/impact.rs`):** Span- and import/barrel-isolated BFS eliminates cross-variant/module `REFERENCES` leaks (`2 -> 0` on multi-variant Zod View C).
- **MCP Help Text (`src/main.rs`):** Corrected `engram mcp --help` from `"16 specialist tools ... 4-tool surface"` to `"all 17 tools ... 5-tool surface"` matching `src/mcp.rs`.
- **Upgrade Note:** Pre-existing `.engram/` caches created under earlier versions should run `engram analyze --force` (or `engram graph reindex`) after upgrading. No SQLite schema breaking changes were introduced.

#### Verification Summary (Offline, `$0.00`)
- **R13 Sealed Holdout Evaluation (P9, `5` repos / `50` tasks, `VIEW_A` + `VIEW_C`, frozen R11.7 candidate `c3cfd920...`):** Any-Hit R@5 **`1.00`**, R@1 **`0.96`**, MRR **`0.98`** (`95%` CI `[0.96, 1.00]`), `0` false externals, `0` payload truncations, View B1 direct-test strict precision **`1.0000`** (`47/47` VA, `52/52` VC; recall `0.7581` VA / `0.8387` VC), View B1 direct-caller P/R **`0.8636`/`0.8143`** VA and **`0.8493`/`0.8857`** VC (`CALLS`-only P `0.9057` VA / `0.9074` VC). Known conservative limits: `indirect_tests` recall `3/25` (`0.12`), `tokio-rs/bytes` Rust direct-test recall `2/9`.
- **Automated Tests:** `914 passed; 0 failed; 0 ignored; 1 filtered out` (`test_rigorous_30_run_live_stdio_benchmark` skipped to preserve user-modified raw results).
- **Live Provider Telemetry Disclosure:** Provider-billed LLM token reduction, agent turn count, and tool-call reduction remain **unverified** without a completed live provider benchmark (`$0.00` budget).

---

## [1.5.5] - 2026-11-27

### Engram Stable Release

#### Added
- **Schema 2.0.0 Multi-File AST Dependency Graph:** Incremental structural symbol graph traversal, cross-file caller/callee resolution, and struct/trait relationship tracking.
- **Micro-Knowledge Graph & Context Compiler:** Adaptive BM25 and structural context assembly with verified 1,200-token budget ceiling.
- **Model Context Protocol (MCP) Integration:** 17 governed tools and live MCP resources (`engram://memories`, `engram://constitution`) supporting Cursor, Claude Desktop, and Windsurf.
- **Change Contract Governance & Guard:** Multi-hop blast radius impact analysis and pre-commit Git hook enforcement.
- **Build Identity Schema v2:** Complete provenance stamping including Git commit, compiler version, linker target, and tree hash.

#### Changed
- **Empirical Benchmarks Aligned:** Audited against canonical 18-run benchmark dataset; documented modeled ~85.0% complete agent prompt reduction (~84.0% task mean) under 4,600-token fixed host overhead.
- **Multi-Platform Support:** Windows x64 native binary distribution with standalone packaging.

---

## [1.5.4] - Proposed Technical Preview (Unreleased)

### Engram Product & Runtime

#### Added
- **Build Provenance Integration:** Compile-time `build.rs` exposes Git commit SHA, working-tree dirty status, Rust compiler version, and build profile via `engram --version`.
- **Toolchain Pinning:** Dedicated `rust-toolchain.toml` pins the host compiler channel and build target.
- **Model Context Protocol (MCP) Server:** Native stdio-based MCP server (`engram mcp`) providing real-time AST context, symbol queries, and boundary checks for Cursor, Claude Desktop, and Windsurf.
- **Change Contracts & Change Guard:** Pre-edit change boundary specifications (`engram contract create`) and diff validation (`engram contract check`) enforcing Project Constitution rules (`.engram/constitution.yaml`).
- **Two-Tier Incremental Engine:** Content-addressed AST hashing with warm analysis speedup across 7 supported languages (Rust, Go, TypeScript, JavaScript, Python, C#, Java).
- **Stateful Automated Recovery:** Directed repair directives (`engram recover`) with a strict 2-attempt limit to prevent infinite repair loops without directly mutating code.
- **Engineering Memory Graph:** Architectural decision ledger (`engram memory`) with mandatory human promotion gates preventing memory poisoning.
- **1-Click Multi-Platform Installation:** PowerShell installer (`install.ps1`) and Inno Setup Windows installer (`dist/installer/engram-setup.exe`) featuring fail-closed SHA-256 checksum verification, running process protection, and automatic rollback.

#### Changed
- **SQLite Concurrency Resilience (`src/storage.rs`):** Configured a 15-second busy timeout on SQLite connection pools to prevent database locks during concurrent CLI and MCP operations.
- **Deterministic Impact Graph Budgeting (`src/impact.rs`):** Introduced `ImpactBudgetOptions` to clamp traversal depth, maximum entities per category, and relationships per entity, recording structured omission manifests for pruned items.
- **Progressive Response Shedding (`src/mcp.rs`):** Implemented seven-level progressive payload condensation (`enforce_mcp_envelope_boundary`) to guarantee MCP tool responses never exceed configured byte limits.

#### Fixed
- **UTF-8 Character Boundary Safety (`src/mcp.rs`):** Replaced byte slicing with `safe_truncate_str` to prevent panics and character corruption when truncating strings containing multi-byte UTF-8 sequences.

#### Security
- **100% Local-First Architecture:** Zero outbound network calls, telemetry beacons, or code exfiltration.
- **Subprocess Sanitization:** Parameter arrays used for all external process invocations, eliminating shell command injection surfaces.
- **In-Use Process Protection:** Installers detect active Engram processes and abort before overwriting locked binaries.

#### Known Limitations
- **Boundary Enforcement $\ne$ Semantic Correctness:** Change Guard verifies *where* changes occur and *whether* boundaries are breached; it cannot guarantee that generated code compiles or passes functional tests.
- **Asynchronous Remote Provider Cancellation:** Local process termination (`taskkill /F /T /PID`) closes the client socket, but does not guarantee immediate GPU preemption or billing cessation on remote provider inference clusters.
- **Delayed Telemetry Observability:** LLM provider token usage is typically emitted at turn completion; budget breaches during an in-flight generation burst are detected post-facto.

---

### Internal Benchmark Harness (Evaluation Infrastructure Only)

*The components below are internal research tools and are not required for product operation.*

#### Added
- **Fail-Closed Tetrad Order Validation (`orchestrator.py`):** Rejects invalid, duplicate, or malformed `--arm-order` flags prior to dispatching any candidate.
- **Dynamic Global Budget Clamping (`orchestrator.py`):** Pre-dispatch gate enforces $G_{\text{remaining}} \ge 45,000$ and clamps effective arm ceilings to protect the global safety reserve.
- **Cross-Arm Dispatch Isolation (`orchestrator.py`):** Safety ceiling breaches immediately raise `SafetyViolationError`, converting all downstream arms to `SKIPPED_SAFETY_FAILURE` with 0 tokens consumed.
- **Post-Telemetry Ceiling Override (`runner.py`, `evaluator.py`):** Forces execution status to `TOKEN_CEILING_BREACHED` if reported token usage exceeds the effective ceiling.
- **PATH Sanitization (`runner.py`):** Ensures `rg` (ripgrep) is discoverable while preventing shadowing of system binaries.

---

## [1.5.0] - 2026-10-15

### Added
- Initial standalone Engram Rust CLI executable.
- Tree-sitter parsing engine for TypeScript, Python, and Rust.
- Local SQLite database storage in `.engram/index.db`.
- Change Guard pre-commit hook integration.
- Empirical benchmark engine (`engram bench`).
