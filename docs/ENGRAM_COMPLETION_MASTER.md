# Engram Final Completion Programme — Master Tracker

**Programme Status:** **`ENGRAM_V1_6_STABLE_RELEASED`**  
**Last Updated:** `2026-12-22`  
**Main Release Commit / Tag:** `main` -> `v1.6.0` (`8418b1c566db0527daba2d7adc6e9da3bd748a81`, tag object `dc8901a11ec3aba117468de90169da59ed43b0d2`; prior `main` baseline `7e991563e4bae56bf72934ee384ab42e271b004a`)  
**GitHub Release:** https://github.com/code-amalps/Engram/releases/tag/v1.6.0 *(4 platforms built, smoke-tested, checksummed, and Sigstore-attested in run `51104846265` attempt `3`; `dirty: false`)*  
**Frozen P9 Candidate Binary (Evaluation Only, NOT Shipped):** `c3cfd92082b94c20954ea936aac40af1a7c087061f513d380429bb4c08ddf7a7` *(`engram 1.5.5`, embedded commit `a110ca26...`, `dirty: true`, `2026-12-17T13:01:18Z`)*  
**Spend:** `$0.00` | **Machine-Readable Mirror:** [`docs/ENGRAM_COMPLETION_MASTER.json`](ENGRAM_COMPLETION_MASTER.json)

## Owner-Confirmed Programme Configuration (Recorded `2026-12-22`)

- **`CP-1`:** `OPTION_A_ACCEPT_FROZEN_DIRTY_CANDIDATE` *(dirty-tree provenance explicitly disclosed; never shipped as `v1.6.0`)*
- **`B5`:** `impact_depth = 2` (explicit `--depth 2`)
- **`B6`:** `mcp_tool_surface = "core"`, `include_optional_get_impact_sidecar = false`
- **Signing Algorithm:** `ED25519` (Windows OpenSSH `ssh-keygen -Y sign` / `verify`, namespace `engram-p9-cp3`)
- **P9 Cohort:** `5` frozen repositories, `50` tasks (`VIEW_A` & `VIEW_C` share the same `50`-task cohort)
- **Conditional Release Rule:** Satisfied — `v1.6.0` built cleanly from `8418b1c566db0527daba2d7adc6e9da3bd748a81` (`dirty: false`) after P9, remediation, R14 integration, R15 acceptance, and R16 release gates passed.

---

## Authoritative Workstream Matrix

| Phase | Objective | Workstream Status | 1. Impl | 2. Tested | 3. Indep. Verified | 4. Accepted | 5. Released | Blocks Release | Remaining Work |
|---|---|---|:---:|:---:|:---:|:---:|:---:|:---:|---|
| **R11.3–R11.9** | Precision closure, TS resolution, scoped impact, MCP parity, Four-View & P9 protocol | `Passed` | Yes | Yes | Yes | Yes | Yes (`v1.6.0`) | No | None |
| **R12.0–R12.6** | CP-2 freeze (`19/19`), runner `v2.2.0` (`5afa76b2...`), auth `v1.1.0`, bypass closures | `Passed` | Yes | Yes | Yes | Yes | n/a *(eval infra)* | No | None |
| **R12.7** | Non-consuming Ed25519 signature verification (`r12_7_signature_verification.json`) | `Passed` | Yes | Yes | Yes | Yes | n/a *(governance)* | No | None (`SIGNATURE_VERIFIED_NOT_CONSUMED`) |
| **R13 (P9)** | One-shot frozen P9 holdout run (`5` repos, `50` tasks, `VIEW_A` + `VIEW_C`) | `Passed` | Yes | Yes (`50+50`) | Yes (`exact_match`) | Yes | n/a *(eval evidence)* | No | None (`1.00` R@5, `0.98` MRR, `100%` strict test P, `0` false ext, `0` trunc; `.engramignore` disclosed) |
| **R13-Rem** | Remediate genuine defect `req_07` (`src/ast_deps.rs`) & `mcp --help` (`src/main.rs`) | `Passed` | Yes | Yes (`19/19`) | Yes | Yes | Yes (`v1.6.0`) | No | None |
| **R14** | Cumulative integration into `main` (`63a73da` merge, `8418b1c` test fix, pushed) | `Passed` | Yes | Yes (`914/914`, `1` filtered) | Yes | Yes | Yes (`v1.6.0`) | No | None (user dirty files preserved) |
| **R15** | Product-wide acceptance audit & live `v1.6.0` smoke (`r15_product_acceptance_report.md`) | `Passed` *(w/ disclosures)* | Yes (`42` mods) | Yes (`914/914`, `1` filtered) | Yes | Yes (offline) | Yes (`v1.6.0`) | No | Provider token/turn/tool-call savings remain `UNVERIFIED_AT_ZERO_SPEND` |
| **R16** | Clean 4-platform `v1.6.0` build, SBOM, license audit, Sigstore attestations, GitHub Release | `Passed` | Yes | Yes (`4/4` targets) | Yes (`gh attestation verify` rc `0`) | Yes | **Yes (`v1.6.0`)** | No | None (follow-up: burn down pre-existing `ci.yml` Clippy `1.100.0` legacy backlog) |

---

## Published `v1.6.0` Release Artifacts

- `engram-v1.6.0-x86_64-pc-windows-msvc.zip`: `c76f0c7fcb48dfde532c1b9f3a6b9218135bd0c702d6c6f38b146ff438b5800c` (`engram.exe` `dirty: false`, `commit: 8418b1c5...`, `rustc 1.100.1`, `0d5c0a58...`)
- `engram-v1.6.0-x86_64-unknown-linux-musl.tar.gz`: `fc903b682fc25246e9ffde0d3cfd380ea100f27679c05e0ce0934f41b6f5e019`
- `engram-v1.6.0-x86_64-apple-darwin.tar.gz`: `8958d41c9f6a903f3a8669e031f53d1adb87574da27d069552ad615cea4bc7ed`
- `engram-v1.6.0-aarch64-apple-darwin.tar.gz`: `e45968dd668ba73298ee919202c25543e2cb57085fb710dc2755183ee1307cca`
- `SHA256SUMS`: `a748ae1d448e7ac04f2a6ac819fb5b37359a4e33842a07c4d331375c261df32e` | `release-manifest.json`: `ad9700850c3a5ec75180b0a9cda2341dccd4b4c882afe934026deb8b60f816b2`
- **Sigstore Attestations (`actions/attest-build-provenance@v1`, `required`):** `85306109`, `85306124`, `85306138`, `85306152`
- **SBOM / License Audit (`engram-eval/reports/`):** `r16_sbom_cyclonedx.json` (`487ecce1...`, `114` external deps), `r16_license_inventory.json` (`3c832448...`, `0` non-permissive external deps)

## Disclosed Limits & Final Reports

- Live LLM provider token/turn/tool-call reduction: **`UNVERIFIED_AT_ZERO_SPEND`** (`$0.00` spend limit).
- Full-CLI-spawn `validate` median: `18.43 ms` (`min 15.96 ms`, incl. Windows process startup vs `<= 15 ms` target).
- Filtered test `test_rigorous_30_run_live_stdio_benchmark`: skipped to preserve user-modified `docs/phases/phase_8_1_1_2_raw_results.json` (not reported as passed).
- `ci.yml` run `51104834814`: fails on pre-existing `clippy -D warnings` backlog (`401` warnings on Clippy `1.100.0`, same as prior `main` runs `49300959352`/`49299470167`).
- Conservative graph limits: `indirect_tests` recall `3/25` (`0.12`), `tokio-rs/bytes` direct-test recall `2/9`.
- Final reports: `../engram-eval/reports/r16_release_readiness_report.md`, `../engram-eval/reports/final_completion_report.md`.
