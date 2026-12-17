# Engram Canonical Project Tracker

**Project:** Engram (`engram` CLI + MCP stdio server)  
**Mission:** Local-first, Rust-native, AST-grounded codebase understanding, dependency/impact analysis, and deterministic change contracts for AI coding agents ("Engram analyzes and decides; the AI agent executes").  
**Development Branch:** `r11-6-query-contract` (branched from `r11-5-typescript-resolution@db603283b5d029eaa47bd3efe4761d8870b46876`; `main@7e991563e4bae56bf72934ee384ab42e271b004a`)  
**Production Baseline (`main`):** `7e991563e4bae56bf72934ee384ab42e271b004a`  
**Latest Verified R11.5 Release Binary:** `6F1814828270FC80EC4417D13DEF7E5E0F9EC3DC88C98AD86A81B9AA5F2AC06C` (`target/release/engram.exe`, unpushed `r11-5-typescript-resolution@db603283`)  
**Prior R11.3 Verified Release Binary:** `DE5C5840CA1BC6F36DC32887C6A1CB37C3B9F88D657FE040C3CE63C4DEA8CAE3` (`r11-3-precision-closure@5e04b24`)  
**Frozen Comparison Binary:** `4267DD4A3B9BCAF69C1B365468F27297E411B011B2A4B5355F185F81ECE6FA32` (`target/release/engram.exe`, R10.5 baseline)  
**Current Phase:** `R11.6 — Query Contract, Scoped Resolution & Prospective Evaluation (COMPLETE; View C verified; MCP `file`/`engram_get_impact` & `impact.rs` legacy BFS gaps documented before P9)`  
**Last Verified Date:** `2026-12-17`  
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
| **P6** | Full Regression, Performance & Validation | `VERIFIED` | `cargo test` (`896/896`, `1` live stdio benchmark skipped), `clippy` (`0`), `fmt` (`0`), release build, 50+10 R11.2 validation vs frozen R10.5 |
| **P7** | Documentation & README | `VERIFIED` | `README.md` & tracker aligned strictly to verified capabilities, 896 tests, R11.2 metrics & limits |
| **P8** | Release Readiness & Git Integration | `VERIFIED` | Feature branch pushed (`d8e024e`), merged `--no-ff` into `main` (`cae01be`), post-merge tests/build & `engram-eval` integrity verified, pushed to `origin/main` |
| **R11.3** | Precision Closure & Release Readiness | `VERIFIED` | `Stdlib` `OsStr` isolation (`clap_10`), `utils.rs` helper role (`clap_09`), `benches/` exclusion (`clap_01`), Go callback refs (`cobra_09`); `899/899` tests (`1` skipped); `clap` `6/6`, `cobra` `8/8`, `httpx` `9/9`, `TokenGate` `5/5`; awaiting owner merge/P9 decision |
| **R11.4** | Independent Evaluation Integrity & Precision Adjudication | `VERIFIED` | Independent exact R11.3 metric reproduction (`0` diffs); line-level audit of all `44` strict-test FPs and `57` caller FPs (`39` scorer defects: `15` `gq_file`/`tfile` confluence + `24` Rust `CALLS`/`REFERENCES` conflation, `42` GT/spec omissions/overlaps, `11` ambiguous/spec, `9` real Engram TS cross-version collisions on `zod_08`/`zod_09`/`zod_10` + `2` TS constant FNs on `zod_05`); `9/9` R11.4 scorer tests + `899/899` Cargo (`1` skipped) |
| **R11.5** | TypeScript Symbol Resolution & Constant Reference Remediation | `VERIFIED` | Module-scoped `resolve_node_ids_scoped`, `path::Symbol` / `variant/module.Symbol` / `--file` CLI scoping, explicit multi-module ambiguity (eliminating `v3`/`v4` & `classic`/`mini` collisions on `ZodError`/`coerce.string`/`ZodObject`), and TS `TS_CONSTANT_REFERENCE` indexing/usage (`globalRegistry` FNs closed in `from-json-schema.ts`/`to-json-schema.ts`); `904/904` Cargo tests (`1` skipped), `6F181482...` binary; View B2 `1.0` callers & strict tests |
| **R11.6** | Query Contract, Scoped Resolution & Prospective Evaluation | `VERIFIED` | Capability audit across KG/CLI/MCP/Guard; `4/4` `r11_6_query_contract_test` (`908/908` Cargo, `1` skipped); `9/9` Python scorer tests; View C prospective eval (`46` unchanged, `4` qualified `zod_08`/`09`/`10` + `clap_06`, `0` unresolved -> `inspect=49/49 = 1.0`, `dc_recall=0.7077`); exposed MCP `file`/`engram_get_impact` & `impact.rs` legacy `REFERENCES` BFS gaps; View A unchanged (`NOT_MET`) |
| **P9** | Sealed Holdout Confirmatory Evaluation | `BLOCKED` | **Holdout Prohibited:** requires resolving `impact.rs` legacy `REFERENCES` leak / MCP `file` schema parity & owner authorization |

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
- **`P6-01`** (`VERIFIED` | P6): Executed full Rust validation (`cargo fmt --check`, `cargo clippy --no-deps --locked` exit `0`, `cargo test --locked -- --skip test_rigorous_30_run_live_stdio_benchmark` with `84` suites / `896 passed`, `0 failed`, `1` skipped to preserve user-modified raw results, `tests/r11_x_p6_validation_regression_test.rs` `4/4`), built release binary (`SHA-256: 0E1027453B905B2326F47BC848F965E97B8C9CEC2729CF982A1270755F80DC03`), and ran `r11_2_validate.py` across `N=50` primary third-party tasks (`N=49` sensitivity excl. disputed `zod_07`) + `N=10` separate secondary `TokenGate` tasks with `0` holdouts accessed.  
  - *Primary N=50 Deltas vs Frozen R10.5:* Any-Hit R@5 `0.96 -> 0.98`, Full-Set R@5 `0.78 -> 0.84`, MRR `0.7147 -> 0.945`, P@5 `0.2977 -> 0.3353`, Direct Caller Recall `0.4769 -> 0.7231`, Direct Caller Precision `0.3010 -> 0.4273`, Direct Test Strict Recall `0.3125 -> 0.7292`, Direct Test Strict Precision `0.0469 -> 0.4268` (`9.1x`), Indirect Test R/P `0.0/0.0 -> 0.40/0.6667`, False Externals `6 -> 0`, `engram_inspect_symbol` OK `35 -> 49/50` (`100%` of `N=49` excl. `zod_07`), Info Preserved `0.70 -> 0.98` (`1.00` excl. `zod_07`), Truncations `0`.  
  - *Per-Repo & Structural Benchmark Ceilings:* `encode__httpx` (`9/9` gates), `spf13__cobra` (`8/8` gates), `owner__TokenGate` secondary (`5/5` gates), `expressjs__express` (`8/9`; `dt_strict_prec=0.5333` due to 6 FPs on `exp_10` where frozen GT `[]` omits real `test/req.*.js` tests), `clap-rs__clap` (`5/6`; `dt_strict_prec=0.4167`, Rust `RUST_TYPE_REF` caller precision `~0.43`), `colinhacks__zod` (`8/11`; `40.58s` analyze `<=120s`, `6.82s` warm engage `<=10s`, `1.29s` get_context `<=5s`, `0.107` ambiguous ratio `<=0.12`; `dc` R/P `0.3846`/`0.3846` & `dt_prec=0.175` reflect frozen GT inverted `classic/errors.ts` vs `core/errors.ts` & method/function `toJSONSchema` distinctions).  
  - *Affected:* `src/{analyzer,ast_deps,compiler,flywheel,impact,incremental,knowledge_graph,storage}.rs`, `tests/r11_x_p6_validation_regression_test.rs`, `tests/fixtures/golden/engage_context.golden.json`, `../engram-eval/reports/r11_2_*`.  
  - *Next Action:* Advance to `P7-01` (`README.md` update).

### Phase P7 & P8 — Documentation & Git Integration
- **`P7-01`** (`VERIFIED` | P7): Updated `README.md` strictly to verified capabilities, CLI/MCP tool gating (`5` default core tools / `17` specialist / `19` with trace), `cargo test` (`896 passed; 0 failed; 1 live stdio script skipped`), R11.2 independent validation (`N=50` primary + `N=49` `zod_07` sensitivity + separate `N=10` `TokenGate`, local `o200k_base` / `cl100k_base` disclosures), and cross-language precision limits; verified all internal links.  
  - *Affected:* `README.md`, `docs/PROJECT_TRACKER.md`, `docs/PROJECT_TRACKER.json`  
  - *Next Action:* Advance to `P8-01` (Git branch integration & final delivery report).
- **`P8-01`** (`VERIFIED` | P8): Pushed `feature/phase2-stage5-remediation` (`d8e024e`) to `origin`, merged `--no-ff` into `main` (`cae01be`) with zero conflicts while preserving pre-existing dirty user files (`docs/TESTING_AND_VALIDATION.md`, `docs/phases/phase_8_1_1_2_raw_results.json`, `package_manifest.json`, `11` `tests/**/.engram/` dirs), verified post-merge `cargo fmt --check`, `141/141` post-merge tests (`lib` `29`, `bin` `40`, `golden_test` `5`, `impact_test` `24`, `phase10_1` `10`, `query_router_test` `15`, `r11_x_p1..p6` `18`), `cargo build --release --locked` (`SHA-256: 0FDDE7784D02E5661ED74C02F7A0BEA501D2E855A88190CDC791F7259652D563`), and `engram-eval` integrity (`0` remotes, `bin/engram.exe` `0B2A749...`, `PREREG.md` `c2a1259...`, all `5` holdouts untouched), and pushed `main` to `origin`.
  - *Evidence:* `../engram-eval/reports/engram_master_delivery_final_report.md`

### Phase R11.3 — Precision Closure, Regression Verification & Release Readiness
- **`R11.3-01`** (`VERIFIED` | P1): Isolated Rust `std::` / `core::` / `alloc::` stdlib paths (`ast_deps.rs`), classified Rust `utils.rs` / `util.rs` test helpers as `SharedFixtureOrHelper` (`ast_deps.rs`), excluded `benches/` / `benchmarks/` / `example/` from impact paths (`knowledge_graph.rs`), extracted Go exported callback identifier arguments (`go_parser.rs`), and added deterministic regression suite `tests/r11_3_precision_closure_test.rs` (`3/3`). Broad `Type::Variant` / macro token-tree type-ref expansion was trialed in Run 1 (`c5634dd`) and explicitly rolled back in `5e04b24` after inducing `+64` enum-assertion false positives on `clap_03`/`clap_09`.  
  - *Commits (local `r11-3-precision-closure`, unpushed/unmerged pending owner approval):* `d3c0771`, `c5634dd`, `5e04b24`.  
  - *Full Regression (`5e04b24`):* `cargo fmt --check=0`, `cargo clippy --no-deps --locked=0`, `cargo test --locked -- --skip test_rigorous_30_run_live_stdio_benchmark` passed **`899/899`** across `85` suites (`0` failed, `0` ignored, `1` explicitly filtered to preserve user `phase_8_1_1_2_raw_results.json`), release build `DE5C5840CA1BC6F36DC32887C6A1CB37C3B9F88D657FE040C3CE63C4DEA8CAE3`.  
  - *R11.3 Validation (`N=50` + separate `N=10` `TokenGate`, `o200k_base` local estimates):* `10/12` proposed release-readiness gates passed (`Any-Hit R@5 = 0.98`, `Full-Set R@5 = 0.84`, `MRR = 0.945`, `Direct Caller R = 0.7077`, `Direct Test Strict R = 0.7500`, `Indirect Test P/R = 0.6667/0.40`, `Inspect OK = 49/50` / `100%` excl. `zod_07`, `Info Preserved = 100%` excl. `zod_07`, `0` truncations, `0` false externals). `clap-rs/clap` passed `6/6` R11.1 gates (`dt_strict_prec: 0.4167 -> 0.5556`), `spf13/cobra` passed `8/8` (`dc_prec: 0.5714 -> 0.6154`, `dt_strict_R: 0.9091 -> 1.00`), `encode/httpx` passed `9/9`, `owner__TokenGate` passed `5/5`, `expressjs/express` passed `8/9`. Global `direct_caller_precision` (`0.4466`) and `direct_test_strict_precision` (`0.4500`) remain below `0.55` under frozen Stage B GT due to adjudicated GT omissions (`39` valid direct test usages in `zod_06`/`zod_09`/`exp_10`/`zod_05`/`clap`) and `r11_0_c_score.py` `gq_file` sibling confluence (`12`–`13` caller FPs).  
  - *Known Open Decisions & Owner Authorization Required:* (1) Approve merging `r11-3-precision-closure` into `main` / pushing; (2) Decide whether to accept adjudicated frozen-GT precision ceilings and authorize `P9` sealed holdout execution (`requests`, `hono`, `bytes`, `chi`, `fastify`), which remains `BLOCKED`.  
  - *Evidence:* `../engram-eval/reports/r11_3_final_report.md`, `r11_3_precision_analysis.md`, `r11_3_ground_truth_adjudication.md`, `r11_3_validation_comparison.md`, `r11_3_acceptance_gate_report.json`.

### Phase R11.4 — Independent Evaluation Integrity & Precision Adjudication
- **`R11.4-01`** (`VERIFIED` | P1): Independently reproduced every R11.3 metric (`0` task diffs across `50` primary tasks, `N=49` excl. `zod_07`, `44` strict-test FPs, `57` caller FPs) without modifying frozen `tools/r11_0_c_score.py` (`473a8014...`) or Stage B GT (`9d1275fe...`), and completed line-level source adjudication of all `101` FP cases.  
  - *Root Causes Quantified (`44` strict-test FPs + `57` caller FPs):* `39/57` (`68.4%`) caller FPs are scorer defects (`15` from `gq_file` / `tfile in tgt_id` file confluence, `24` from merging Rust type/impl `REFERENCES` into `direct_callers`); `13` callers and `29` strict tests (`42` total) are confirmed omitted/misclassified GT relationships (`exp_10`, `zod_05`, `zod_06`, `zod_08`, `zod_09`, `clap_05`, `clap_08`, `cobra_02`); `11` are shared-regression/task-spec ambiguous; and **`9` (`4` callers + `5` strict tests on `zod_08`/`zod_09`/`zod_10`) plus `2` `zod_05` FNs are genuine Engram TypeScript defects** (unscoped cross-version `v3`/`v4` and `classic`/`mini` collisions + TS module-constant reference edges).  
  - *View A vs View B Separation:* View A frozen (`46/103 = 0.4466` callers, `36/80 = 0.4500` strict tests); View B1 corrected scorer on untouched GT (`44/86 = 0.5116` callers, `+0.2735` Go, `+0.3889` JS, `+0.1500` Python); View B2 adjudicated sensitivity (`56/60 = 0.9333` callers or `56/84 = 0.6667` conservative keeping Rust type-refs in FP; `63/68 = 0.9265` strict tests or `63/80 = 0.7875` conservative keeping ambiguous in FP).  
  - *Tests & Integrity:* `test_r11_4_scorer.py` (`9/9` incl. `8` synthetic fixtures), `cargo fmt --check=0`, `cargo clippy --no-deps --locked=0`, `cargo test --locked -- --skip test_rigorous_30_run_live_stdio_benchmark` (`899/899` passed, `1` skipped), `5/5` holdouts untouched (`0` `.engram/`).  
  - *Next Action:* Address `R11.5-D1` (symbol/path disambiguation in `graph impact` across `v3`/`v4`/`classic`/`mini`) and `R11.5-D2` (TS constant usage edges) before requesting `P9` sealed holdout authorization.  
  - *Evidence:* `../engram-eval/reports/r11_4_final_report.md`, `r11_4_scorer_audit.md`, `r11_4_original_vs_adjudicated_comparison.md`, `r11_4_precision_classification.json`, `r11_4_strict_test_fp_adjudication.json`, `r11_4_caller_fp_adjudication.json`.

### Phase R11.5 — TypeScript Symbol Resolution & Constant Reference Remediation
- **`R11.5-D1`** (`VERIFIED` | P1): Implemented module-scoped symbol lookup (`KnowledgeGraphIndex::resolve_node_ids_scoped`, `impact_with_scope`, `neighborhood_with_scope`, `classify_test_impact_with_scope`), qualified `path::Symbol` / `variant/module.Symbol` lookup in `impact.rs` (`check_qualified_name_ambiguity`, `resolve_dotted_namespace_entities`), bare top-level `non-METHOD` parity (`zod_06` `toJSONSchema`), reachability expansion for `call_path`, `--file <path>` scoping on `engram graph query`/`impact`, and explicit ambiguity reporting when unqualified symbols span multiple modules/variants (`zod_08` `ZodError`, `zod_09` `coerce.string`, `zod_10` `ZodObject`).  
  - *Affected:* `src/knowledge_graph.rs`, `src/impact.rs`, `src/main.rs`, `tests/r11_5_typescript_resolution_test.rs`  
- **`R11.5-D2`** (`VERIFIED` | P1): Added TypeScript top-level `UPPER_SNAKE_CASE` non-callable `const` indexing alongside `export const` (`src/analyzer.rs`), AST constant-reference extraction (`append_ts_constant_ref_relationships` in `src/ast_deps.rs` with lexical shadow tracking, explicit/namespace import matching, type/import/constructor/call/key filtering, and same-file constant handling), and strict `NodeCategory::Constant` edge resolution (`knowledge_graph.rs`, `impact.rs`). Both `from-json-schema.ts` and `to-json-schema.ts` now resolve `REFERENCES -> globalRegistry` (`zod_05`).  
  - *Regression & Release Verification:* `cargo fmt --check=0`, `cargo clippy --no-deps --locked=0`, `cargo test --locked -- --skip test_rigorous_30_run_live_stdio_benchmark` passed **`904/904`** across `86` suites (`0` failed, `0` ignored, `1` skipped), release binary `6F1814828270FC80EC4417D13DEF7E5E0F9EC3DC88C98AD86A81B9AA5F2AC06C`.  
  - *Validation Outcomes (`N=50` primary + `N=10` TokenGate, `0` holdouts):* Under View A frozen unscoped scoring (`r11_0_c_score.py`), `any_hit_recall@5 = 0.98`, `full_set_recall@5 = 0.84`, `mrr = 0.945`, `direct_test_strict_recall = 0.75`, `indirect_test_precision = 0.6667`, `payload_truncations = 0`, `false_external = 0`; enforcing explicit ambiguity on unscoped `ZodError`/`coerce.string`/`ZodObject` reduces View A unscoped `inspect_symbol_success_excl_disputed` (`0.9388`) and `direct_caller_recall` (`45/65 = 0.6923`, `-1` `zod_10` unscoped caller), while improving `direct_caller_precision` (`0.4545`) and `direct_test_strict_precision` (`0.5373`). Scoped `--file` CLI verification passes cleanly across `zod_05`, `zod_08`, `zod_09`, and `zod_10` with zero cross-variant leaks. Under View B2 adjudicated sensitivity (`r11_4_corrected_score.py`), `direct_callers = 56/56 (1.0)` and `direct_tests_strict = 55/55 (1.0)`. Global frozen View A gates remain `NOT_MET` on unscoped tasks; no push, merge, or P9 execution performed.  
  - *Evidence:* `../engram-eval/reports/r11_5_final_report.md`, `r11_5_validation_comparison.md`, `r11_5_acceptance_gate_report.json`, `r11_5_scoped_zod_verification.json`, `r11_5_regression_results.json`, `r11_5_implementation_log.md`.

### Phase R11.6 — Query Contract, Scoped Resolution & Prospective Evaluation
- **`R11.6-01`** (`VERIFIED` | P1): Audited the full query contract across `knowledge_graph.rs`, `impact.rs`, `guard.rs`, `mcp.rs`, `main.rs`, and docs; added 4-test query-contract suite `tests/r11_6_query_contract_test.rs`; verified 5-step MCP ambiguity/retry workflow; and executed separate prospective **View C** (`reports/r11_6_view_c_mapping.json`, `reports/r11_6_view_c_results.json`) without modifying frozen Stage B ground truth, `r11_0_c_score.py`, or original View A (`R11.0`–`R11.5`) metrics.
  - *Supported Query Contract:* Unqualified `<Symbol>` (auto-resolves when unique across production modules, prefers production > test, non-`IMPL` > `IMPL`, bare non-`METHOD` > `METHOD`, else explicitly reports sorted `path::label` candidates); qualified `<path>::<Symbol>`, `<path>::<ns>.<member>`, `<variant>/<stem>.<member>`, `file:<path>`, and CLI `--file <path>` (`engram graph query`/`impact`). Wrong scope yields empty results without cross-module fallback in `KnowledgeGraphIndex` (while `impact.rs:654` falls back to file-level node when `<existing_file>::<missing_symbol>` misses symbol match).
  - *Verified CLI / MCP Capability Differences & Residual Bugs:*
    1. MCP `engram_inspect_symbol` supports embedded `path::Symbol` & `variant/module.Symbol` retries in `target` (demonstrated end-to-end over JSON-RPC stdio), **but** lacks a separate `file` input parameter matching CLI `--file` and does not document scope syntax in `tools/list` / `docs/MCP_INTEGRATION.md`.
    2. Legacy `impact.rs` BFS (`stmt_in` at line `1054` matching `file_name_without_ext`, plus `src_imports_target` at line `1138` guarding only `CALLS`/`*_CONSTANT_REFERENCE`) leaks bare `REFERENCES` / hop-2 edges into `import_dependent_entities`/`test_entities` (`v4/classic/parse.ts` in `ZodError` test, `v3/tests/promise.test.ts` on `zod_09`, `v4/classic/tests/number.test.ts` on `zod_10`), whereas `KnowledgeGraphIndex` (`graph impact --file` / `path::Symbol`) has **0** cross-variant leaks.
    3. MCP `engram_get_impact` (`guard::impact`) supports `path::symbol` suffix resolution only, has no `file` or `variant/module.Symbol` support, and ignores bare symbol collisions (`ZodError`).
    4. CLI `engram graph query --json` writes ambiguity hints to stderr with `[]` on stdout; `engram inspect`, `graph dependencies`, `reverse-dependencies`, and `explain` have no `--file` flag.
  - *View C Prospective Results (`N=50` primary; `0` holdouts):* `46` unchanged + `4` qualified (`zod_08`, `zod_09`, `zod_10`, `clap_06` grounded strictly from frozen `target_file`; `0` `UNRESOLVED_SCOPE`; `zod_07` preserved unchanged as non-ambiguity symbol dispute; `10/10` TokenGate unchanged). `4/4` qualified tasks resolved (`inspect_symbol_success_excl_disputed`: View A `0.9388` -> View C `1.0` / `49/49`; `direct_caller_recall`: `0.6923` -> `0.7077`; `direct_caller_precision`: `0.4510`; `direct_test_strict_precision`: `0.4800`; `2` `impact.rs` cross-variant leaks vs `0` in `KnowledgeGraphIndex`). View A (`0.9388` inspect / `0.4545` caller P / `0.6923` caller R / `0.5373` strict test P) remains unchanged and **`NOT_MET`**.
  - *Regression Gates:* `cargo fmt --check=0`, `cargo clippy --no-deps --locked=0`, `cargo test --locked -- --skip test_rigorous_30_run_live_stdio_benchmark` (**`908/908` passed across `87` suites; `1` live stdio benchmark skipped**), `test_r11_4_scorer.py` (`9/9`), `cargo build --release --locked` (rebuilt binary with R11.6 branch provenance: `576FDD5410223B36D1713E1653029B63BEFD3C43532AF572489DDB4532F06F09`; View C ran against verified R11.5 binary `6F1814828270FC80EC4417D13DEF7E5E0F9EC3DC88C98AD86A81B9AA5F2AC06C`).
  - *Evidence:* `../engram-eval/reports/r11_6_query_contract_matrix.json`, `r11_6_view_c_mapping.json`, `r11_6_view_c_results.json`, `r11_6_implementation_log.md`, `r11_6_integrity_verification.json`, `r11_6_final_report.md`.

### Phase P9 — Sealed Holdouts (Blocked)
- **`P9-01`** (`BLOCKED` | P9): Execute one-shot confirmatory validation on `requests`, `hono`, `bytes`, `chi`, `fastify` ONLY after separate owner authorization and decision on MCP `file` / `engram_get_impact` parity, `impact.rs` legacy `REFERENCES` BFS isolation, and evaluation scoping protocol.

---

## Rejected Approaches & Immutable History Log
- *Rejected:* Suppressing or deleting `AMBIGUOUS` edges globally to inflate caller precision (`0/13` recall remains broken; use role + import disambiguation instead).
- *Rejected:* Dumping all `hop <= 2` test files into `exercised_tests` (caused `4.69%` precision on Zod/Clap; keep `Direct` distinct from `Indirect`/`SharedIntegration`).
- *Preserved:* Disputed task `zod_07` (`memoize` vs `memoizer()` at `memoizer.ts:468`) remains untouched in frozen `r11_0_b_validation_tasks.json` (`N=50` with sensitivity `N=49`).
