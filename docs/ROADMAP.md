# Engram Roadmap

**Current Published Release:** [`v1.6.1`](https://github.com/code-amalps/Engram/releases/tag/v1.6.1) (`63f84e70fad29c5f0d68a96871416188211f4883`, `2026-12-23`)  
**Active Development Branch:** `feat/post-v161-closure`  
**Last Updated:** `2026-12-23`

This roadmap strictly separates **shipped, verified capabilities**, **post-`v1.6.1` work in verification**, and **planned / unverified future milestones**.

---

## Shipped & Verified (`v1.6.0` – `v1.6.1`)

- **Local-first Rust AST engine (`engram`):** Zero network calls, zero telemetry, SQLite WAL persistence (`derived_symbols.db` + `knowledge_graph.db`), Tree-sitter parsing across 7 languages (Rust, Go, TypeScript, JavaScript, Python, C#, Java).
- **Micro-Knowledge Graph (Schema `2.0.0`):** Cross-file callers, imports, exports, implementations, constant references (Python helper-call constants, TS `UPPER_SNAKE_CASE`/export consts), Go receiver/callback refs, JS CommonJS exports, Rust stdlib isolation.
- **Module-Scoped Symbol Resolution & Explicit Ambiguity:** `path::Symbol`, `variant/module.Symbol`, CLI `--file <path>`, MCP `file` parameter on `engram_inspect_symbol` and `engram_get_impact`, structured stdout JSON ambiguity in `engram graph query --json`.
- **Change Contracts, Constitution & Change Guard:** Elastic boundaries, `.engram/constitution.yaml` rules (`PATTERN`, `DEPENDENCY`, `ARCHITECTURE`), `engram preflight`/`postflight`/`guard`, optional Git pre-commit hook, stateful `recover` (max 2 attempts), tamper-evident audit event chain.
- **Explicit Initialization Contract (`v1.6.1`):** Language-neutral `engram init`, `--read-only`, `--no-engramignore`, and structured mutation JSON manifest.
- **MCP Stdio Server:** Lean default 5-tool surface (`engram_engage`, `engram_get_context`, `engram_inspect_symbol`, `engram_preflight`, `engram_postflight`), `--all-tools` (`17` tools), `ENGRAM_ENABLE_TRACE=1` (`+2` = `19` tools), `4` resources, `2` prompts, 7-level `ENGRAM_MCP_MAX_BYTES` envelope enforcement.
- **Cross-Platform Signed Releases (`v1.6.1`):** Prebuilt binaries with `SHA256SUMS`, `release-manifest.json`, and Sigstore provenance attestations for Windows x64, Linux x86_64 musl, macOS x86_64, and macOS ARM64; Node 24 SHA-pinned CI/release workflows (`0` Clippy warnings under `rustc`/`clippy 1.100.1`).

---

## Completed on `feat/post-v161-closure` (Awaiting PR / Release Decision)

- **Validation Hot-Path Optimization (`src/storage.rs`, `src/git.rs`, `src/guard.rs`):** Pure-Rust `read_git_head()` (`.git` dir, `gitdir:` worktrees, `commondir`, loose refs, `packed-refs`, detached HEAD) and `revision_from_changed()` eliminating redundant `git.exe` spawns on dirty `validate()` paths. *(Measured paired A/B recorded in `docs/PROJECT_TRACKER.md` and `engram-eval/reports/post_v161_closure_report.md`.)*
- **Usability & MCP Schema Parity:** Aligned `all_tools_definitions()` `engram_get_context` parameters with `core_tools_definitions()`, filtered bare stdlib tokens (`startswith`) from `preflight` `predicted_impact_paths`, added helpful empty-manifest output to `engram ecosystem`, and corrected parameter-name drift in [`MCP_INTEGRATION.md`](MCP_INTEGRATION.md).
- **Deterministic Agent-Level Efficiency Harness:** Repeatable zero-cost local script (`engram-eval/tools/agent_efficiency_harness.py`) tracking all 10 metrics with `tiktoken` (`o200k_base` / `cl100k_base`) plus optional `--provider-telemetry` JSONL ingestion schema.
- **25-Case Indirect-Test Reconstruction & Documentation Modernization:** Root README rewritten against verified `v1.6.1` facts; top-level [`KNOWN_LIMITATIONS_REGISTER.md`](KNOWN_LIMITATIONS_REGISTER.md) and this roadmap published.

---

## Planned / Proposed (Not Yet Shipped)

| Priority | Target | Goal | Key Prerequisite / Gate |
|---|---|---|---|
| **P1** | **In-process Git status backend or persistent validation daemon** | Reduce dirty `validate` latency well below the Windows `git.exe` subprocess floor (`71–119 ms`). Proposed revised targets: `<= 15 ms` **in-process** (MCP / library API), `<= 90 ms` CLI clean / `<= 120 ms` CLI dirty (small repos, Windows x64). | Must match `git status --porcelain=v1 -z -uall` across CRLF, `.gitignore` negations, staged vs unstaged, submodules, and renames without stale results. |
| **P1** | **Live Provider-Billed Agent Benchmark (Optional)** | Verify actual commercial API input/output/cached tokens, turn counts, and tool-call savings across real coding tasks. | Explicit owner budget authorization; ingest results via `agent_efficiency_harness.py --provider-telemetry`. |
| **P2** | **Compact Single-Call MCP Payload Mode** | Reduce fixed JSON-RPC overhead on small single-file tasks (`LIM-A4`). | Keep `omission_manifest` completeness and `100%` acceptance parity. |
| **P2** | **Coverage- or Trace-Assisted Indirect-Test Attribution** | Improve indirect-test recall beyond static depth=2 limits (`LIM-A1`) without sacrificing `1.0000` direct-test strict precision. | Opt-in coverage input (e.g. LCOV / Cobertura / `cargo tarpaulin`) rather than loosening static hub suppression. |
| **P2** | **Large TS Monorepo Cold-Analyze Speedup** | Bring `hono`-scale cold analyze (`~91 s`) under `30 s` without degrading barrel/re-export resolution (`LIM-A6`). | Profile `knowledge_graph` closure on non-holdout `zod`. |
| **P3** | **Additional Release Targets (Linux ARM64, Windows ARM64)** | Expand prebuilt binary coverage beyond the current 4 certified targets (`LIM-A9`). | CI runner availability and smoke-test parity. |
| **P3** | **GitHub Branch Protection & Dedicated `macos-15-intel` Runner** | Enforce required CI/Guard status checks on `main` and remove intermittent `macos-latest` Intel queue cancellations. | Owner repository settings / workflow ratification PR. |
