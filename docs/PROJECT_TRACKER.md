# Engram Canonical Project Tracker

**Project:** Engram (`engram` CLI + MCP stdio server)  
**Mission:** Local-first, Rust-native, AST-grounded codebase understanding, dependency/impact analysis, and deterministic change contracts for AI coding agents ("Engram analyzes and decides; the AI agent executes").  
**Development Branch:** `feature/phase2-stage5-remediation`  
**Production Baseline:** `b748d24c3eb7bf677aeba7537035140498060182` (`R10.5` local commit; `5` ahead of `origin/feature/phase2-stage5-remediation`; `main` at `f5d51ae` / `5` ahead of `b2c8d3c`)  
**Frozen Comparison Binary:** `4267DD4A3B9BCAF69C1B365468F27297E411B011B2A4B5355F185F81ECE6FA32` (`target/release/engram.exe`, R10.5 baseline)  
**Current Phase:** `P6 — Full Regression, Performance & Validation` (P0–P5 verified)  
**Last Verified Date:** `2026-12-13`  
**Machine-Readable Mirror:** [`docs/PROJECT_TRACKER.json`](PROJECT_TRACKER.json)

---

## Status Legend
`NOT_STARTED` | `IN_PROGRESS` | `IMPLEMENTED` | `TESTED` | `VERIFIED` | `BLOCKED` | `DEFERRED`

---

## Programme Phases Overview

| Phase | Name | Status | Target Focus |
|---|---|---|---|
| **P0 / P0.1** | Repository Reconstruction & Canonical Tracker | `VERIFIED` | Baseline audit + `PROJECT_TRACKER.md/.json` |
| **P1** | MCP & Symbol Lookup Reliability | `VERIFIED` | Unified `entity_versions` + `kg_nodes` lookup, dotted names, Go method suffix, Python constants |
| **P2** | Test-Impact Correctness | `VERIFIED` | Wire `classify_test_impact` into `impact()`, test `Function`/`Method` ownership, Rust macro calls |
| **P3** | Go, JavaScript & TypeScript Extraction | `VERIFIED` | Go body calls/selectors/pkg, JS CommonJS exports, TS member qualifiers, barrels, `export const` |
| **P4** | Graph Resolution & Repository Ownership | `VERIFIED` | `Cargo.toml`/`package.json`/C# ownership (`0` false externals), TS/Rust multi-candidate disambiguation |
| **P5** | Retrieval & Context Quality | `VERIFIED` | `engram_get_context` graph ranking parity, `impact_cone` incoming/outgoing separation, TS latency |
| **P6** | Full Regression, Performance & Validation | `IN_PROGRESS` | `cargo test`, `clippy`, `fmt`, release build, full 50+10 Stage C corpus re-eval vs frozen R10.5 |
| **P7** | Documentation & README | `NOT_STARTED` | Update `README.md` and docs solely to verified capabilities, latency, and limits |
| **P8** | Release Readiness & Git Integration | `NOT_STARTED` | Atomic commits, push branch, safe merge to `main`, verify tree & remote |
| **P9** | Sealed Holdout Confirmatory Evaluation | `BLOCKED` | **Holdout Prohibited:** requires separate owner authorization after P6–P8 |

---

## Detailed Work Items

### Phase P0 & P0.1 — Reconstruction & Tracker
- **`P0-01`** (`VERIFIED` | P0): Reconstruct production (`Engram`) and evaluation (`engram-eval`) repository state (`feature/phase2-stage5-remediation@b748d24`, `main@f5d51ae`, `11` `.engram/` dirs, `R11.0`/`R11.1` hashes).  
  - *Evidence:* `engram-eval/reports/r11_2_phase0_state_report.md`  
  - *Next Action:* None (complete).
- **`P0-02`** (`VERIFIED` | P0): Establish canonical tracker `docs/PROJECT_TRACKER.md` and `docs/PROJECT_TRACKER.json`.  
  - *Affected:* `docs/PROJECT_TRACKER.md`, `docs/PROJECT_TRACKER.json`  
  - *Next Action:* Advance to `P1-01`.

### Phase P1 — MCP & Symbol Lookup Reliability
- **`P1-01`** (`VERIFIED` | P1): Fix dotted symbol validation (`mcp.rs`), Go receiver suffix lookup (`Command.Method` vs `Method`), and ambiguity/traversal guards.  
  - *Root Cause:* `RC-2`, `RC-8` (`cobra_04`–`cobra_06`, `zod_09`, `exp_09`)  
  - *Affected:* `src/mcp.rs`, `src/impact.rs`, `tests/r11_x_p1_symbol_lookup_test.rs`  
  - *Tests Required / Results:* `r11_x_p1_symbol_lookup_test` (`3/3`), `impact_test` (`24/24`), `mcp_test` (`1/1`), `r10_5_mcp_response_efficiency_test` (`17/17`) — all passed.  
  - *Next Action:* Complete; proceed to `P2-01`.
- **`P1-02`** (`VERIFIED` | P1): Extend Python constant RHS indexing (`ast_deps.rs`) for PascalCase constructor calls (`Limits(...)`) & class-valued dicts (`SUPPORTED_DECODERS`) + fallback `kg_nodes` resolution in `impact.rs` & `mcp.rs`.  
  - *Root Cause:* `RC-6` (`hpx_06`, `hpx_07`)  
  - *Affected:* `src/ast_deps.rs`, `src/impact.rs`, `src/mcp.rs`, `tests/r11_x_p1_symbol_lookup_test.rs`  
  - *Tests Required / Results:* `r11_x_p1_symbol_lookup_test` (`3/3`) & `r10_3_test_impact_and_python_constants_test` (`7/7`) — all passed (`ALIAS_TARGET`/`client` exclusions intact).  
  - *Next Action:* Complete; proceed to `P2-01`.

### Phase P2 — Test-Impact Correctness
- **`P2-01`** (`VERIFIED` | P2): Wired `classify_test_impact()` into `KnowledgeGraphIndex::impact()` & `ImpactReport` (`exercised_tests` = `Direct`, additive `direct_tests`, `indirect_tests`, `shared_integration_tests`, `weak_naming_tests`), recognized test-owned `Function`/`Method` nodes while isolating `SharedFixtureOrHelper`, and added Rust `macro_invocation` token-tree call extraction (`assert_eq!`).  
  - *Root Cause:* `RC-5` (`4.69%` P, `31.25%` R, `0/10` indirect R)  
  - *Affected:* `src/knowledge_graph.rs`, `src/ast_deps.rs`, `src/main.rs`, `tests/r10_3_test_impact_and_python_constants_test.rs`, `tests/r11_x_p2_test_impact_test.rs`  
  - *Tests Required / Results:* `r11_x_p2_test_impact_test` (`2/2`), `r10_3_test_impact_and_python_constants_test` (`7/7`), `golden_test` (`5/5`), `impact_test` (`24/24`) — all `38/38` passed.

### Phase P3 — Language Extraction (Go, JavaScript, TypeScript)
- **`P3-01`** (`VERIFIED` | P3): Extracted Go `call_expression`, `selector_expression`, receiver/package calls, aliases, composite literal `REFERENCES`, same-package `DECLARES_MODULE` grouping, and bare/qualified method lookup in `knowledge_graph.rs`. (`RC-1`, `src/go_parser.rs`, `src/knowledge_graph.rs`)
- **`P3-02`** (`VERIFIED` | P3): Extracted JS CommonJS (`exports.fn = ...`, `module.exports.fn = ...`, `module.exports = function/{...}`, `app.fn = function`, `Prototype.method`) + top-level arrow/function expressions & fallback patterns. (`RC-3`, `src/analyzer.rs`)
- **`P3-03`** (`VERIFIED` | P3): Preserved TS chained member qualifiers + `TS_MEMBER_CALL_EXPRESSION` evidence, added `namespace_import` / `export *` / `export * as` barrel edges, and indexed `export const` declarations (`globalRegistry`). (`RC-3`, `RC-4`, `src/ast_deps.rs`, `src/analyzer.rs`)  
  - *Tests Required / Results (P3):* `r11_x_p3_language_extraction_test` (`3/3`), `ast_extraction_test` (`13/13`), `go_dependency_test` (`9/9`), `impact_test` (`24/24`), `r10_3_test_impact_and_python_constants_test` (`7/7`) — all `56/56` passed.

### Phase P4 — Graph Resolution & Repository Ownership
- **`P4-01`** (`VERIFIED` | P4): Disambiguated multi-candidate TS/Rust calls/refs via syntactic role narrowing (`AST_CALL_EXPRESSION` vs `TS_MEMBER_CALL_EXPRESSION` vs `CLASS`/`TYPE`), explicit `IMPORTS_SYMBOL` / `ns_reexport_map` / transitive `barrel_reachable_files`, and separated unimported ES built-in methods while preserving true ambiguity. (`RC-4`, `src/knowledge_graph.rs`)
- **`P4-02`** (`VERIFIED` | P4): Added `WorkspaceManifestInfo` parsing root & member `Cargo.toml`, `package.json` `"name"`/workspaces, and `.csproj` `<RootNamespace>` plus `DECLARES_MODULE` internal namespace ownership across `ast_deps.rs`, `analyzer.rs`, `impact.rs`, and `knowledge_graph.rs`. (`RC-7`)  
  - *Tests Required / Results (P4):* `r11_x_p4_graph_ownership_test` (`3/3`), `r11_x_p3_language_extraction_test` (`3/3`), `impact_test` (`24/24`), `r10_3_test_impact_and_python_constants_test` (`7/7`) — all `37/37` passed.

### Phase P5 — Retrieval & Context Quality + Performance
- **`P5-01`** (`VERIFIED` | P5): Eliminated `O(F*S^2)` `reconcile_symbol_ids` + manifest walks in `analyzer.rs`, replaced repeated `index.impact(&node.id, 1)` BFS inside `rank_context_with_graph` with O(degree) 1-hop adjacency, added bounded KG label boost + lightweight `reverse_findings` to `compiler.rs`, and separated unresolved outgoing `CALLS` + test suite calls out of `impact_cone.caller_entities` (`impact.rs`). (`RC-9`)  
  - *Affected:* `src/knowledge_graph.rs`, `src/impact.rs`, `src/compiler.rs`, `src/analyzer.rs`, `tests/r11_x_p5_retrieval_perf_test.rs`  
  - *Tests Required / Results:* `r11_x_p5_retrieval_perf_test` (`3/3` in `10.86s`), `context_budget_test` (`20/20`), `golden_test` (`5/5`), `impact_test` (`24/24`), `r10_2` (`6/6`), `r10_5` (`17/17`) — all `75/75` passed.

### Phase P6 — Full Regression & Validation
- **`P6-01`** (`IN_PROGRESS` | P6): Run `cargo test`, `cargo fmt --check`, `cargo clippy --no-deps`, `cargo build --release`, synthetic parity, and fresh R11.2 validation across `50` primary + `10` TokenGate tasks against `r11_1_acceptance_criteria.json` (preserving R10.5/R11.0 evidence).

### Phase P7 & P8 — Documentation & Git Integration
- **`P7-01`** (`NOT_STARTED` | P7): Update `README.md` and docs to reflect strictly verified capabilities, languages, limits, and R11.2 validation results.
- **`P8-01`** (`NOT_STARTED` | P8): Commit logical phases cleanly, push `feature/phase2-stage5-remediation`, merge safely with `main`, verify remote & working tree.

### Phase P9 — Sealed Holdouts (Blocked)
- **`P9-01`** (`BLOCKED` | P9): Execute one-shot confirmatory validation on `requests`, `hono`, `bytes`, `chi`, `fastify` ONLY after separate owner authorization post-P8.

---

## Rejected Approaches & Immutable History Log
- *Rejected:* Suppressing or deleting `AMBIGUOUS` edges globally to inflate caller precision (`0/13` recall remains broken; use role + import disambiguation instead).
- *Rejected:* Dumping all `hop <= 2` test files into `exercised_tests` (caused `4.69%` precision on Zod/Clap; keep `Direct` distinct from `Indirect`/`SharedIntegration`).
- *Preserved:* Disputed task `zod_07` (`memoize` vs `memoizer()` at `memoizer.ts:468`) remains untouched in frozen `r11_0_b_validation_tasks.json` (`N=50` with sensitivity `N=49`).
