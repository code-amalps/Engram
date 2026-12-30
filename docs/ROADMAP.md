# Engram Roadmap

**Current Published Baseline:** [`v1.6.1`](https://github.com/code-amalps/Engram/releases/tag/v1.6.1) (`63f84e70fad29c5f0d68a96871416188211f4883`, `2026-12-23`)  
**Verified `v1.6.2` Candidate Milestones on `main`:** PR #11 release prep (`7f4fc7ae5eb51d3e12b95f24012fb00e34b0faaa`, merged `2026-12-29T13:05:21Z`, post-merge CI `52526812181` attempt `2` `6/6` `success`) + PR #12 tracker sync (`11e982edadd676bde00ee63364465655ffb27b4c`, merged `2026-12-29T16:50:26Z`, tree `f6f85474fb0e31d514f3d928683e3a04196b113e`; post-merge CI `52567987557` attempt `2`: `5/6` jobs `success`, `macOS Intel` cancelled twice before execution on hosted-runner capacity [`162653012253`, `163187136397`]; `v1.6.2` remains untagged, unpublished, and release readiness blocked pending Intel CI resolution and separate owner approval; live Git `origin/main` is authoritative)  
**Last Updated:** `2026-12-29`

This roadmap strictly separates **published, verified capabilities**, **`v1.6.2` release-candidate work merged on `main` (pending tag & publication gates)**, and **planned / unverified future milestones**.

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

## Merged on `main` for `v1.6.2` Candidate (through PR #12 `11e982ed` — Post-Merge CI Infra-Blocked on macOS Intel; Untagged & Unpublished)

- **Post-`v1.6.1` Limitation Closure & Docs Modernization (PR #6, merged `342a11f3`):** Pure-Rust `read_git_head()` + `revision_from_changed()` (dirty `validate` p50 `316.23 → 156.33 ms`, `-50.56%`), `all_tools_definitions()` `engram_get_context` schema parity, bare stdlib token filter (`startswith`), empty-manifest `ecosystem` UX, `MCP_INTEGRATION.md` parameter alignment, 25-case indirect-test reconstruction, and deterministic zero-cost efficiency harness.
- **Windows Installer UX & Security Hardening (PR #7, merged `0b59f3a6`):** Fail-closed `SHA256SUMS`, optional `-VerifyAttestation`, zip traversal checks, staged smoke test, mutex locking, process-lock checks, and clear execution-policy docs (`docs/WINDOWS_INSTALLATION.md`).
- **`v1.6.2` Version Bump & Changelog Prep (PR #8, merged `c5c630be`):** Updated `Cargo.toml` / `Cargo.lock` to `1.6.2` and `CHANGELOG.md` (untagged; release publication requires separate owner authorization).
- **Efficiency Insights Phases 1–5.1 (PR #9, merged `daa82a05`):**
  - Opt-in local SQLite WAL store (`.engram/insights.db`), **disabled by default** (`ENGRAM_INSIGHTS=0` override; read-only commands never create the DB).
  - Lifecycle & reporting CLI: `engram insights enable/disable/status/purge` (`--confirm`), `insights adapters` / `insights adapter status|enable|disable|ingest|purge`, and `engram stats [session|compare|explain|agent|efficiency|export]` (`--since`).
  - Evidence & trust levels: `PROVIDER_VERIFIED`, `RUNTIME_MEASURED`, `LOCALLY_TOKENIZED`, `COUNTERFACTUAL_BENCHMARK`, `EXTERNALLY_ASSERTED_STRUCTURALLY_VALIDATED_OFFLINE`.
  - Cost trust-tier separation (`estimated`, `provider_reported`, `externally_asserted`; mixed legacy `session_summary_costs_by_currency` marked `is_estimate = true` and `MIXED_SESSION_SUMMARY_COSTS_NOT_INVOICE_VERIFIED`).
  - Privacy boundaries: `deny_unknown_fields`, drops prompt/completion/source/tool inputs & outputs in memory, 64 KiB max event line, diagnostic redaction, CSV formula escaping, zero network calls.
  - Adapter statuses: `canonical` (`SUPPORTED`), `claude-code` (`PARTIALLY_SUPPORTED` — live `stream-json` unverified at `$0` spend), `cursor` / `github-copilot` / `openai-codex` (`NOT_VERIFIABLE`, not implemented), `windsurf` / `factory-droid` (`UNSUPPORTED`, not implemented).
  - Explicit limits: provider invoice-level cost verification unavailable offline (`is_complete_telemetry = false`); live provider-billed benchmarks remain `UNVERIFIED_AT_ZERO_SPEND`.
- **P1 Integration Closure (PR #10, merged `d1921521`):** Verified `REGISTERED_MCP_TOOLS` strictly covers all `20` `tools/call` tools (19 exposed + `engram_prepare` alias) while prompts `engram_preflight_handshake` and `engram_postflight_audit` stay on `prompts/get`; added registry parity test (`test_p2_1_mcp_registry_matches_definitions_and_excludes_prompts`) and `purge_expired` atomic-rollback regression tests (`test_p5_1_purge_expired_atomic_rollback_on_corruption`); `6/6` post-merge GitHub Actions CI jobs `success` (`52481095726`).
- **`v1.6.2` Release Preparation (PR #11, merged `7f4fc7ae`, post-merge CI `52526812181` attempt `2` `6/6` `success`):** Synchronized cumulative PRs #6–#10 into `CHANGELOG.md`, updated `README.md`, `docs/INSTALLATION.md`, governance trackers, and `LIM-A4`, and updated `.github/workflows/release.yml` (owner-ratified `GUARD-CONST-001` change via `#issuecomment-8185415594`, preserving PR Change Guard run `52498120045`: `--locked` release builds, pinned `CycloneDX/cyclonedx-rust-cargo` `0.5.10` CycloneDX 1.5 JSON SBOM with path-independent `bom-ref`s, conditional attestation guidance, and current release notes). Tagging `v1.6.2` and publishing GitHub Release assets remain pending separate owner approval.

---

## Planned / Proposed (Not Yet Shipped)

| Priority | Target | Goal | Key Prerequisite / Gate |
|---|---|---|---|
| **P1** | **Disabled-path `InsightsConfig::load` caching & large-DB scaling** | Avoid repeated `.engram/config.yaml` reads when disabled; remove N+1 cost validation and bound reads on large local DBs. | Cache invalidation on `(path, mtime, len)` + synthetic 10k-event benchmark. |
| **P1** | **Live Claude Code `stream-json` trace verification** | Verify real `claude --output-format stream-json --include-hook-events` payloads to move `claude-code` beyond `PARTIALLY_SUPPORTED`. | Owner-authorized live capture or user-supplied sanitized trace. |
| **P1** | **In-process Git status backend or persistent validation daemon** | Reduce dirty `validate` latency well below the Windows `git.exe` subprocess floor (`71–119 ms`). Proposed revised targets: `<= 15 ms` **in-process** (MCP / library API), `<= 90 ms` CLI clean / `<= 120 ms` CLI dirty (small repos, Windows x64). | Must match `git status --porcelain=v1 -z -uall` across CRLF, `.gitignore` negations, staged vs unstaged, submodules, and renames without stale results. |
| **P1** | **Live Provider-Billed Agent Benchmark (Optional)** | Verify actual commercial API input/output/cached tokens, turn counts, and tool-call savings across real coding tasks. | Explicit owner budget authorization; ingest results via `agent_efficiency_harness.py --provider-telemetry`. |
| **P2** | **Second verified coding-agent adapter** | Support `openai-codex` / `cursor` / `github-copilot` once stable local telemetry contracts exist. | Official local JSONL/hook contract available offline. |
| **P2** | **Compact Single-Call MCP Payload Mode** | Reduce fixed JSON-RPC overhead on small single-file tasks (`LIM-A4`). | Keep `omission_manifest` completeness and `100%` acceptance parity. |
| **P2** | **Coverage- or Trace-Assisted Indirect-Test Attribution** | Improve indirect-test recall beyond static depth=2 limits (`LIM-A1`) without sacrificing `1.0000` direct-test strict precision. | Opt-in coverage input (e.g. LCOV / Cobertura / `cargo tarpaulin`) rather than loosening static hub suppression. |
| **P2** | **Large TS Monorepo Cold-Analyze Speedup** | Bring `hono`-scale cold analyze (`~91 s`) under `30 s` without degrading barrel/re-export resolution (`LIM-A6`). | Profile `knowledge_graph` closure on non-holdout `zod`. |
| **P3** | **Additional Release Targets (Linux ARM64, Windows ARM64)** | Expand prebuilt binary coverage beyond the current 4 certified targets (`LIM-A9`). | CI runner availability and smoke-test parity. |
| **P3** | **GitHub Branch Protection & Dedicated `macos-15-intel` Runner** | Enforce required CI/Guard status checks on `main` and remove intermittent `macos-latest` Intel queue cancellations. | Owner repository settings / workflow ratification PR. |

- **Tracker Consistency Sync & Post-Merge CI Evidence (PR #12, merged `11e982ed`):** The tracker/roadmap/limitations correction is merged. Post-merge CI run `52567987557` attempt 2 has five successful jobs; macOS Intel was cancelled twice before execution because a hosted runner could not be acquired. This is an infrastructure blockage, not a test failure, but post-merge cross-platform verification remains incomplete. `v1.6.2` remains untagged and unpublished.
