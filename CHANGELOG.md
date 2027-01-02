# Changelog

All notable changes to the Engram project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

> **Important Disclosure on Performance Claims:**  
> Live LLM coding-agent token-reduction and execution-speed improvements have **not** yet been validated through a completed, accepted four-arm live benchmark. Performance metrics reported in synthetic microbenchmarks (`engram bench`) reflect deterministic fixture suites and must not be extrapolated to arbitrary live coding tasks.

---

## [Unreleased]

---

## [1.6.2] - 2027-01-01

> **Candidate Status:** Prepared from verified `main` ([`af2e927c`](https://github.com/code-amalps/Engram/commit/af2e927c46ba422bc6abf511847cda44a9796474), cumulative PRs [#6](https://github.com/code-amalps/Engram/pull/6)–[#15](https://github.com/code-amalps/Engram/pull/15)). Tagging `v1.6.2` and publishing GitHub release assets require separate owner authorization.

### Added
- **Efficiency Insights — Opt-In Local Telemetry, Persistence, Reporting & Agent Adapters ([PR #9](https://github.com/code-amalps/Engram/pull/9), Phases 1–5.1, merged `2026-12-28` at [`daa82a05`](https://github.com/code-amalps/Engram/commit/daa82a050bf83e302dd3c7643ef04f136a8b3b77)):**
  - **Measurement Contracts, Accounting & Evidence Separation (`src/insights/{evidence,schema,accounting,comparison}.rs`):** Distinguishes `PROVIDER_VERIFIED`, `RUNTIME_MEASURED`, `LOCALLY_TOKENIZED`, `COUNTERFACTUAL_BENCHMARK`, and `EXTERNALLY_ASSERTED_STRUCTURALLY_VALIDATED_OFFLINE`; keeps uncached `input_tokens` disjoint from cached/cache-write tokens (`cached_output_tokens <= output_tokens`); never combines `LOCALLY_TOKENIZED` and `PROVIDER_VERIFIED` counts; enforces integer micro-currency accounting (`cost_micros`) and counterfactual pair comparability checks.
  - **Isolated Local Persistence & Default-OFF Privacy (`src/insights/{config,privacy,store,recorder}.rs`):** Stores telemetry in an isolated SQLite WAL database (`.engram/insights.db`), **disabled by default** (`ENGRAM_INSIGHTS=0` override). Read-only inspection commands never create `.engram/insights.db`. Enforces metadata allowlisting, path/secret diagnostic redaction, and retention/purge lifecycle (`engram insights <enable|disable|status|purge --confirm>`).
  - **Read-Only CLI Reporting & Export (`src/insights/report.rs`, `src/main.rs`):** Adds `engram stats [session|compare|explain|agent|efficiency|export] [--since <RFC3339>]`, bounded UTC-normalized pagination across mixed RFC-3339 timestamp formats, non-causal observational workflow deltas (`--baseline-session` / `--pair-file`), and JSON/CSV export (`csv_escape_text` formula-injection neutralization and refusal on `.engram/`, `.git/`, and symlinks).
  - **Local Agent Telemetry Adapters & Trust-Tier Cost Isolation (`src/insights/{agent,agent_report}.rs`):** Adds `engram insights adapters` and `engram insights adapter <status|enable|disable|ingest|purge --confirm>` (`adapter purge` deletes only agent events and ingest audit rows while preserving server-recorded core spans). Implements:
    - `canonical` (`SUPPORTED`): strict local `v1.0.0` JSONL/stdin ingestion (`deny_unknown_fields` rejecting `prompt`, `completion`, `source_code`, `env`, `headers`, `api_key`, `65,536`-byte event cap, deterministic idempotency keys, and conflict rejection).
    - `claude-code` (`PARTIALLY_SUPPORTED`): local JSONL ingestion of captured `--output-format stream-json` / `--include-hook-events` output that drops message text, thinking blocks, tool arguments, and tool outputs in memory before persistence; maps client `total_cost_usd` strictly as `RUNTIME_MEASURED` with `cost_is_estimate = true`.
    - Separates `estimated`, `provider_reported`, and `externally_asserted` cost maps for both per-response and `SESSION_END` totals (legacy `session_summary_costs_by_currency` flags mixed-tier currencies with `is_estimate = true` and `MIXED_SESSION_SUMMARY_COSTS_NOT_INVOICE_VERIFIED`), and applies symmetric conflict deduplication across out-of-order/duplicate `SESSION_END` events. Zero network calls.
  - **Test Suites:** Added 8 deterministic Efficiency Insights suites (`tests/insights_phase1_test.rs`, `insights_phase2_test.rs`, `insights_phase2_1_test.rs`, `insights_phase3_test.rs`, `insights_phase3_1_audit_test.rs`, `insights_phase4_agent_test.rs`, `insights_phase4_1_closure_test.rs`, `insights_phase5_1_closure_test.rs`): `64/64` tests added in [PR #9](https://github.com/code-amalps/Engram/pull/9) plus `2/2` closure tests added in [PR #10](https://github.com/code-amalps/Engram/pull/10) (`66/66` cumulative).
- **MCP Registry Parity & Purge Rollback Coverage ([PR #10](https://github.com/code-amalps/Engram/pull/10), merged `2026-12-29` at [`d1921521`](https://github.com/code-amalps/Engram/commit/d1921521366e9398595b0cd2e9e6dbeed1529b3c)):** Added `test_p2_1_mcp_registry_matches_definitions_and_excludes_prompts` verifying `REGISTERED_MCP_TOOLS` covers all `20` `tools/call` tools (`19` exposed + `engram_prepare` alias) while excluding MCP prompts (`engram_preflight_handshake`, `engram_postflight_audit` via `prompts/get`), and added `test_p5_1_purge_expired_atomic_rollback_on_corruption` proving transactional SQLite rollback on corrupt `recorded_at` and pre-delete abort on corrupt `started_at`.
- **Regression Suite & Zero-Spend Harness ([PR #6](https://github.com/code-amalps/Engram/pull/6), merged `2026-12-24` at [`342a11f3`](https://github.com/code-amalps/Engram/commit/342a11f3ea24d68a7d8f4e0eefc78abfc7d20b3c)):** Added `tests/post_v161_closure_test.rs` covering pure-Rust Git HEAD/revision helpers, `engram_get_context` schema parity, `preflight` external-token filtering, and `hub_test_fanin >= 3` isolation, plus deterministic zero-cost `engram-eval/tools/agent_efficiency_harness.py` (`tiktoken` `o200k_base` / `cl100k_base`; `6` scripted tasks: tool calls `-74.0%` `50 → 13`, turns `12 → 7`, `100%` completion & parity, `0.0%` missed impact, `1/1` tight-budget recovery, ~380-line module `-37.8%` est. tokens `6,908 → 4,297`, small ~80-line modules `+8.63%` to `+69.98%` framing overhead, aggregate `+16.47%`).
- **Release CycloneDX 1.5 JSON SBOM Automation (v1.6.2 Release Preparation, [PR #11](https://github.com/code-amalps/Engram/pull/11), merged `2026-12-29` at [`7f4fc7ae`](https://github.com/code-amalps/Engram/commit/7f4fc7ae5eb51d3e12b95f24012fb00e34b0faaa)):** Added pinned `CycloneDX/cyclonedx-rust-cargo` (`cargo-cyclonedx` `0.5.10`, SHA-256 verified) generation (`cargo fetch --locked` + `cargo metadata --locked` + `SOURCE_DATE_EPOCH` + normalized path-independent root `bom-ref`), `Cargo.lock` component reconciliation, and release asset attachment (`engram-<tag>-sbom.cdx.json`) in `.github/workflows/release.yml` under explicit owner authorization (`GUARD-CONST-001` / `GUARD-CONTRACT-002`).
- **LIM-EI4 & Git Correctness Regression Suites ([PR #14](https://github.com/code-amalps/Engram/pull/14), [PR #15](https://github.com/code-amalps/Engram/pull/15)):** Added `tests/lim_ei4_test.rs` (`10` tests covering cache behavior, invalidation, races, and SQL equivalence), `tests/lim_ei4_env_killswitch_test.rs` (`1` isolated binary verifying live `ENGRAM_INSIGHTS` kill-switch override), `tests/lim_ei4_benchmark.rs` (`1` `#[ignore]` synthetic 10,000-record benchmark), and `tests/git_changed_correctness_test.rs` (`10` tests covering porcelain `-z` renames, diff failures, non-ASCII paths, bare repos, linked worktrees, broken `.git` files/symlinks, and `guard::validate` task IDs). Latest full local `cargo test --locked` at [PR #15](https://github.com/code-amalps/Engram/pull/15) HEAD `57bbdadf` (identical tree `94122dc8` to merge `af2e927c`): `104` suites, `1,020` passed, `0` failed, `1` ignored (`bench_lim_ei4_all`).

### Changed
- **Package Version Bump ([PR #8](https://github.com/code-amalps/Engram/pull/8), merged `2026-12-27` at [`c5c630be`](https://github.com/code-amalps/Engram/commit/c5c630be4e1bcf1fd63aa9672a64788a1344650d)):** Updated `Cargo.toml` and `Cargo.lock` root package `engram` from `1.6.1` to `1.6.2` (zero external dependency changes — `114` external crates unchanged).
- **Validation Hot-Path Optimization ([PR #6](https://github.com/code-amalps/Engram/pull/6)):** Added pure-Rust `read_git_head()` (`.git` dir, `gitdir:` linked worktrees, `commondir`, loose refs, `packed-refs`, detached SHA-1/SHA-256 HEADs, `Component::Normal` ref-path validation, with `git rev-parse HEAD` fallback) and `revision_from_changed()` reusing already-fetched `actual` changed files inside `guard::impact_with_task_data()` (`src/{storage,git,guard}.rs`). Alternating paired A/B benchmark (Windows x64, 25-file repo, `n=25`): dirty `validate` p50 `316.23 → 156.33 ms` (`-50.56%`, p95 `-47.93%`, paired diff `-152.92 ms`), dirty+`PATTERN` `306.15 → 172.03 ms` (`-43.81%`, p95 `-45.51%`, paired diff `-141.95 ms`), clean `114.08 → 111.13 ms` (`-2.59%`).
- **Windows Installer UX & Security Hardening ([PR #7](https://github.com/code-amalps/Engram/pull/7), merged `2026-12-27` at [`0b59f3a6`](https://github.com/code-amalps/Engram/commit/0b59f3a650f7144d4bf4c7d729652fcfff970ff8)):** Unified Quick / Pinned / Custom-Directory commands using `& ([scriptblock]::Create((irm ...)))`, replaced terminal-closing `exit 1` with `throw`, removed hardcoded `v1.5.2` fallback, added `-Uninstall`, `-NoPathUpdate`, `-PrependPath`, `-VerifyAttestation` (optional Sigstore verification via `gh`), `$env:ENGRAM_VERSION`, TLS 1.2 guard, HTTPS GitHub host allowlist, pre-extraction zip-slip/rooted-entry/zip-bomb/duplicate-exe checks, per-directory mutex, drive-root rejection, token redaction, `REG_EXPAND_SZ`-preserving User `PATH` updates, and `PATH` conflict detection (`install.ps1`, `tests/installer_safety_test.ps1` `31/31` Windows PowerShell `5.1` suite, `docs/WINDOWS_INSTALLATION.md`, `docs/INSTALLATION.md`, `extensions/vscode/README.md`).
- **Efficiency Insights Config Caching & Large-DB Read Scaling ([PR #14](https://github.com/code-amalps/Engram/pull/14) / `LIM-EI4`, merged `2026-12-31` at [`a408650f`](https://github.com/code-amalps/Engram/commit/a408650f2bf0db23fcf5ba21ec6840dbde484516)):**
  - **Bounded `InsightsConfig` Cache (`src/insights/config.rs`):** Added thread-safe `LazyLock<Mutex<ConfigCache>>` (`MAX_CACHE_ENTRIES = 64`, monotonic LRU eviction, normalized paths, cache-hinted single-`stat` probing, `1 MiB` bounded read guard failing safely OFF on oversized configs), unconditional `env_kill_switch_active()` pre-check (`ENGRAM_INSIGHTS=0|false|off|no`), `InsightsConfig::invalidate_cache(root)` wired into config writers (`report.rs`, `agent_report.rs`), generation-counter (`probe_start_gen`) race protection, and a 2-second racy-window SHA-256 byte check before promoting settled entries to `stat`-only hits. Preserves `.yaml`-over-`.yml` precedence and safe-OFF malformed-YAML recovery.
  - **Centralized SQL Reader Instrumentation & Batched/Chunked Queries (`src/insights/{store,report,agent_report}.rs`):** Routed reader/export/helper queries through `sql_prepare`, `sql_query_row`, and `sql_unchecked_tx`; replaced per-row cost validation queries with `LEFT JOIN insights_token_measurements`; merged 4 operation summary scans into one pass; streamed summary aggregations without full intermediate `Vec` buffers; chunked `query_sessions_bounded` and `export_stats_filtered` at `500` sessions; skipped `SpanSummary` reads/allocations for CSV exports; and removed redundant `details.clone()` before JSON serialization. All provenance, invoice, SHA-256, and corruption checks remain intact.
  - **Measured SQL Operations (`10,000`-record synthetic DB: `1,000` sessions, `6,000` spans, `2,000` tokens, `2,000` costs):** Stats summary `6,012 → 9`, stats summary `--since` `3,132 → 9`, session listing `105 → 6`, session detail `16 → 10`, JSON export `13,008 → 16`, CSV export `13,005 → 13`.
  - **Balanced 4-Round Synthetic Windows Benchmark (NTFS):** Stats summary `2.67×` (`954.57 → 357.16 ms`), stats summary `--since` `1.99×` (`608.16 → 306.17 ms`), JSON export (`7,874,230` B) `10.16×` (`5,551.11 → 546.58 ms`), CSV export (`904,604` B) `12.04×` (`5,395.77 → 448.02 ms`), aged config cache hit (>2 s `stat`-only) `2.75×` (`491.70 → 178.70 µs`), warm absent config `1.74×` (`252.50 → 145.15 µs`), warm recent config (<2 s SHA-256 check) `1.10×` (`524.30 → 477.90 µs`, overlapping `p10`–`p90`), median `PeakWorkingSet64` `34.31 → 28.44 MiB`.
- **Documentation & Governance Synchronization ([PR #6](https://github.com/code-amalps/Engram/pull/6), [PR #10](https://github.com/code-amalps/Engram/pull/10), [PR #11](https://github.com/code-amalps/Engram/pull/11), [PR #12](https://github.com/code-amalps/Engram/pull/12), [PR #13](https://github.com/code-amalps/Engram/pull/13), `V162-DOC-SYNC`):** Updated `README.md`, `docs/INSTALLATION.md`, `docs/MCP_INTEGRATION.md`, `docs/ROADMAP.md`, `docs/PROJECT_TRACKER.{md,json}`, and `docs/KNOWN_LIMITATIONS_REGISTER.md` to align SQLite cache layout, cross-document install links, MCP schemas (`5` core / `17` `--all-tools` / `19` with trace; `2` `prompts/get` prompts), benchmark separation, PRs #6–#15 milestones, `LIM-EI4` closure, and post-PR-#12 `6/6` CI recovery (`52742312266`, `52923790243`, `53122352870`).
- **Release Workflow Accuracy (`.github/workflows/release.yml`, Owner-Authorized `GUARD-CONST-001` / `GUARD-CONTRACT-002`):** Added `--locked` to release Cargo builds, least-privilege job-scoped permissions, CycloneDX 1.5 JSON SBOM generation/validation/attachment, dynamic `CHANGELOG.md`-backed release notes, and removed stale `post-v1.4.0`, `iwr -useb`, and unsupported `>6×` prose.

### Fixed
- **MCP `--all-tools` Schema Parity ([PR #6](https://github.com/code-amalps/Engram/pull/6)):** Added missing `compact`, `detail_level`, `symbols`, `adaptive`, and `max_bytes` schema properties to `all_tools_definitions()` for `engram_get_context` in `src/mcp.rs`.
- **Preflight Impact Hygiene ([PR #6](https://github.com/code-amalps/Engram/pull/6)):** Filtered bare and dotted external/stdlib tokens (e.g. `startswith`, `os.path.join`) from `predicted_impact_paths` and added `!ent.is_external` filtering in `cone.all_entities()` (`src/flywheel.rs`).
- **Ecosystem Empty-State UX ([PR #6](https://github.com/code-amalps/Engram/pull/6)):** Prints supported manifest types when `engram ecosystem` detects no package manifest (`src/printer.rs`).
- **MCP Allowlist & Rollback Comment Accuracy ([PR #10](https://github.com/code-amalps/Engram/pull/10)):** Documented `tools/call` vs `prompts/get` separation on `REGISTERED_MCP_TOOLS` (`src/mcp.rs`) and aligned rollback comments in `tests/insights_phase5_1_closure_test.rs`.
- **Git Porcelain `-z` Rename/Copy Parsing & Fail-Closed Status/Diff Handling ([PR #15](https://github.com/code-amalps/Engram/pull/15), merged `2027-01-01` at [`af2e927c`](https://github.com/code-amalps/Engram/commit/af2e927c46ba422bc6abf511847cda44a9796474)):** Replaced `git_changed()` with `parse_porcelain_z_paths()`, `parse_nul_paths()`, `try_git_changed()`, `try_git_diff_name_only_z()`, and hardened `is_absent_git_repo_error()` (`LC_ALL=C`, `GIT_DIR`/`GIT_WORK_TREE`/`GIT_COMMON_DIR` checks, `fs::symlink_metadata` check for broken symlinks/non-`NotFound` errors; `src/storage.rs`). Properly consumes the follow-on NUL-delimited `old_path` record for rename/copy entries instead of truncating 2–3 bytes, rejects invalid UTF-8/malformed/truncated streams and lone `\0`, and fails closed (never returning empty change lists on subprocess/diff errors) across `flywheel::{postflight_check, validate_local_postflight}`, `recovery::recover_contract`, MCP `engram_check_constitution`, `guard::{analyze_task, impact, validate}`, and `incremental::incremental_analyze_internal`. Also replaced process-wide `unsafe { env::set_var/remove_var }` in `storage::git_changed_tests` with 4 isolated child processes (`tests/post_v161_closure_test.rs` updated).

### Disclosed Remaining Limitations
- **Indirect-test recall (`LIM-A1`):** P9 View C `findings` hop ≥ 2 remains `3/25 = 0.12` (`50%` P); conservative hub-test suppression is retained to preserve `1.0000` strict direct-test precision.
- **Validation latency floor (`LIM-A2`):** Windows x64 full CLI-spawn floor (`~95.46 ms` unthrottled baseline in PR #6 paired run) prevents meeting `<= 15 ms` on CLI subprocess spawns without an in-process Git backend.
- **Small-file framing overhead (`LIM-A4`):** On the 6-task zero-spend scripted harness, small ~80-line modules incur `+8.63%` to `+69.98%` token overhead (aggregate `+16.47%`).
- **Provider-billed savings (`LIM-A3`, `LIM-EI2`):** Commercial LLM provider-billed token/turn/cost savings remain **`UNVERIFIED_AT_ZERO_SPEND`**; offline provider invoice verification is unavailable (`provider_billed_cost` missing, `is_complete_telemetry = false`).
- **Agent telemetry scope (`LIM-EI1`, `LIM-EI3`):** `claude-code` remains `PARTIALLY_SUPPORTED` until verified against a real captured `stream-json` trace (`cached_output_tokens` unsupported, `api_retry` unverified offline); `cursor`, `github-copilot`, and `openai-codex` remain `NOT_VERIFIABLE` (unimplemented); `windsurf` and `factory-droid` remain `UNSUPPORTED` (unimplemented).
- **Windows installer signing & PowerShell 7 (`LIM-A9`, `install.ps1`):** PowerShell 7 (`pwsh`) was not locally installed for live testing (verified on Windows PowerShell `5.1`); `install.ps1` and `engram.exe` are not Authenticode-signed (optional `-VerifyAttestation` verifies Sigstore provenance via `gh`).
- **Efficiency Insights synthetic benchmark & caching limits ([PR #14](https://github.com/code-amalps/Engram/pull/14) / `LIM-EI4`):** Benchmarks ran solely on one Windows host with a synthetic uniform-schema dataset (Linux/macOS performance unmeasured). Operations that did not improve: cold config present `0.99×` (`3,817.75 → 3,871.70 µs`, neutral), cold config absent `0.86×` (`400.70 → 465.50 µs`, `~65 µs` lookup/insert overhead), session listing `1.00×` (`62.80 → 63.07 ms`, neutral; `PRAGMA quick_check(1)` + 1,000-row sort dominates), and session detail `1.02×` (`68.51 → 66.99 ms`, neutral). External same-size rewrites preserving/backdating prior mtime >2 s after the previous write may evade `stat`-only checks on filesystems without usable `ctime` (e.g., Windows). SQL operation counts cover centralized instrumented calls (`sql_prepare`, `sql_query_row`, `sql_unchecked_tx`), not implicit `ROLLBACK` on drop or write-path DDL/DML.
- **Git metadata helpers & subprocess timeouts ([PR #15](https://github.com/code-amalps/Engram/pull/15)):** `src/storage.rs::revision()` (`752–775`) and `src/incremental.rs:450–454` raw `storage::git(...)` calls remain untouched (metadata/provenance only, not guard/fail-open paths). No subprocess timeout was added to `try_git_changed_with_bin` / `try_git_diff_name_only_z` (pre-existing `Command::output()` behavior). Copy (`C`) two-record parsing is covered by parser unit tests only because tested Windows Git (`2.55.0.windows.5`) emitted `A` for staged copies. On Windows without symlink creation privilege, the broken `.git` symlink assertion skips (runs unconditionally on Unix CI).
- **Dependencies & License:** Zero external dependency additions or changes relative to `v1.6.1` (`114` external crates, `AGPL-3.0-or-later`).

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
