# Engram Final Completion Programme — Master Tracker

**Programme Status:** **`R14_INTEGRATION_IN_PROGRESS`** *(R13 P9 executed once & reproduced bit-for-bit; R13-Rem fixed `req_07` Python helper-call constants & `mcp --help` tool count, `19/19` targeted tests passed; proceeding through R14 `main` merge -> R15 clean-worktree acceptance -> conditional `v1.6.0` release)*  
**Last Updated:** `2026-12-22`  
**Main Baseline:** `7e991563e4bae56bf72934ee384ab42e271b004a`  
**Active Branch / HEAD:** `r11-8-p9-protocol-review@7d59a6608d886d3a735927727199b046fd50a1f5` (`14` commits ahead of `main`, `16` files, `+5,294 / -694`, `0` Cargo dep changes)  
**Frozen P9 Candidate Binary:** `c3cfd92082b94c20954ea936aac40af1a7c087061f513d380429bb4c08ddf7a7` *(`engram 1.5.5`, embedded commit `a110ca26...`, **`dirty: true`**, `2026-12-17T13:01:18Z` — NOT eligible as v1.6 release binary)*  
**Spend:** `$0.00` | **Machine-Readable Mirror:** [`docs/ENGRAM_COMPLETION_MASTER.json`](ENGRAM_COMPLETION_MASTER.json)

## Owner-Confirmed Programme Configuration (Recorded `2026-12-22`)

- **`CP-1`:** `OPTION_A_ACCEPT_FROZEN_DIRTY_CANDIDATE` *(dirty-tree provenance explicitly disclosed; never claimed clean)*
- **`B5`:** `impact_depth = 2` (explicit `--depth 2`)
- **`B6`:** `mcp_tool_surface = "core"`, `include_optional_get_impact_sidecar = false`
- **Signing Algorithm:** `ED25519` (Windows OpenSSH `ssh-keygen -Y sign` / `verify`, namespace `engram-p9-cp3`)
- **P9 Cohort:** `5` frozen repositories, `50` tasks (`VIEW_A` & `VIEW_C` are two evaluation views of the same `50`-task cohort)
- **Conditional Release Rule:** Build `v1.6.0` **only** from clean integrated `main` commit (`dirty: false`) **after** P9, remediation, R14 integration, R15 acceptance, and R16 release gates pass.
- **Unresolved Hard Boundary:** **Resolved cryptographically (`R12.7 = SIGNATURE_VERIFIED_NOT_CONSUMED`)** — `ed25519-e40f729db30d589d` (`SHA256:hBetAp8tE6iQPTunipvfEJqS90G0vIBd0DmktQr6qeg`) verified cleanly over `payload_to_sign.bin` (`4ff6f3b8...`) under namespace `engram-p9-cp3`. R13 one-shot P9 execution has **not** been dispatched yet (strictly prohibited inside R12.7).

---

## Authoritative Workstream Matrix

*(Status legend: `Not started` | `In progress` | `Blocked` | `Passed` | `Failed` | `Deferred with owner-approved reason`)*

| Phase | Objective | Workstream Status | 1. Impl | 2. Tested | 3. Indep. Verified | 4. Accepted | 5. Released | Blocks Release | Remaining Work |
|---|---|---|:---:|:---:|:---:|:---:|:---:|:---:|---|
| **R11.3–R11.9** | Precision closure, TS resolution, scoped impact, MCP parity, Four-View & P9 protocol | `Passed` | Yes | Yes | Yes | Yes (pre-P9) | No | No *(merge held for R14)* | Merge into `main` in R14 after P9 |
| **R12.0–R12.6** | CP-2 freeze (`19/19`), runner `v2.2.0` (`5afa76b2...`), auth `v1.1.0`, bypass closures, `PREPARED_NOT_EXECUTED` plan | `Passed` | Yes | Yes | Yes | Yes (infra) | No | No | None (infra ready) |
| **R12.7** | Non-consuming Ed25519 signature verification (`r12_7_signature_verification.json`) | `Passed` | Yes | Yes | Yes | Yes | No | No | None (`SIGNATURE_VERIFIED_NOT_CONSUMED`; `replay_markers_found=[]`) |
| **R13 (P9)** | One-shot frozen P9 holdout run (`5` repos, `50` tasks, `VIEW_A` + `VIEW_C`) | `Passed` | Yes | Yes (`50+50`) | Yes (`exact_match`) | Yes | No | No | None (immutable outputs in `engram-eval/reports/r13_p9_outputs/`; `1.00` R@5, `0.98` MRR, `100%` strict test P, `0` false ext, `0` trunc; benign `.engramignore` disclosed) |
| **R13-Rem** | Remediate genuine defect `req_07` (`src/ast_deps.rs`) & `mcp --help` (`src/main.rs`) | `Passed` | Yes | Yes (`19/19`) | Yes | Yes | No | No | None (`tests/r13_remediation_test.rs` `2/2`, `r10_3` `7/7`, `r10_2` `6/6`, `r11_7` `4/4`) |
| **R14** | Cumulative integration into `main` (`r14_pre_integration_audit.md` done) | **`Blocked`** | Pre-audit done | `912/912` (`1` filtered) | Pending merge | No | No | **Yes** | Blocked on R13/R13-Rem; merge preserving user dirty files |
| **R15** | Product-wide acceptance audit (`r15_product_acceptance_audit.md` done; live suite fresh) | `In progress` | Yes (`42` mods) | `912/912` (`1` filtered) | Partial | No | No | **Yes** | Finish post-P9 clean-release overhead/recovery checks; disclose `$0` live-provider token metrics as `UNVERIFIED_AT_ZERO_SPEND` |
| **R16** | Clean `v1.6.0` build, SBOM, license/doc sync, checksums, Git tag & GitHub Release | `In progress` *(preflight done)* | Infra ready (`release.yml` + `gh` auth) | No | No | No | No | **Yes** | Blocked on R13–R15; fix doc mismatches (`SECURITY_AND_LIMITATIONS.md`, `CHANGELOG.md`, `README.md`, `TESTING_AND_VALIDATION.md`), generate CycloneDX SBOM from `Cargo.lock`, clean build/tag/publish |

---

## Exact Verified Evidence & Artifact Hashes

- **Fresh `task-97207` on `7d59a660`:** `cargo fmt --check` exit `0`; `cargo clippy --no-deps --locked --all-targets` exit `0` (`498` warning lines, `0` errors); `cargo test --locked -- --skip test_rigorous_30_run_live_stdio_benchmark` exit `0` (`88` targets / `87` suites, **`912 passed; 0 failed; 0 ignored; 1 filtered out`**).
- **Unsigned CP-3 Handoff Package (`engram-eval\handoff\`):**
  - `unsigned_cp3_auth.json`: `54639d4ddfdb85ca30a6c080ee03d50a36320a75f0236a514ba85dd76cfe13ff` (`run_id`: `p9-cp3-20261222-001`, window `2026-12-22T10:00:00Z` -> `2026-12-24T10:00:00Z`)
  - `payload_to_sign.bin` (`1,503` B): **`4ff6f3b8581d328954f14109cf2e21daeabd4a987cdbec1f8b09ce3d10b5d3c4`**
  - `OWNER_SIGNING_INSTRUCTIONS.md`: exact 3-step offline PowerShell workflow (`ssh-keygen -Y sign -n engram-p9-cp3`)
- **Hardened P9 Tooling (post-R12.6):** `p9_execute.py` `5afa76b2...`, `p9_authorization.py` `058b9a41...`, `p9_workspace.py` `503df047...`, `p9_config_v2.json` `d09818fc...`, CP-2 manifest `8717853a...`.
- **Pre-Audits Written:** `../engram-eval/reports/r14_pre_integration_audit.md`, `r15_product_acceptance_audit.md`, `r16_release_readiness_preflight.md`.

## Risks & Exact Stop Condition

- **Stop Condition:** **`SIGNATURE_VERIFIED_NOT_CONSUMED`** (R12.7 complete; zero P9 tasks dispatched, zero workspaces created; ready to launch R13 one-shot P9).
- **Known Risks:** (1) `engram mcp --help` says `4` core tools instead of `5`; (2) `docs/SECURITY_AND_LIMITATIONS.md`, `CHANGELOG.md`, `README.md`, and `TESTING_AND_VALIDATION.md` contain stale counts/wording queued for R16; (3) `498` Clippy warning lines (`1,692` summed across targets, `0` errors); (4) live LLM provider token/turn/tool-call savings remain `UNVERIFIED_AT_ZERO_SPEND` without paid API telemetry; (5) P9 candidate `c3cfd920...` is `dirty: true` (`commit: a110ca26...`) and must never be shipped as `v1.6.0`.
