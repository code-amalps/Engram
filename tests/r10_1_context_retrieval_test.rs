//! Engram R10.1 Context Retrieval, Ranking, and Budget-Packing Regression Suite.
//!
//! Covers all 3 R10.1 workstreams:
//! - Part A (10 tests): Mandatory Tier0 promotion boundary safety
//! - Part B (8 tests): Test-file Tier1Direct admission control
//! - Part C (10 tests + Click starvation regression fixture): Task-sensitive budget packing

use std::fs;
use std::path::PathBuf;

use engram::analyzer::analyze;
use engram::budget::DetailLevel;
use engram::compiler::{clear_context_cache, context, context_scoped_optimized};

fn setup_workspace(name: &str) -> PathBuf {
    let ws = std::env::temp_dir().join(format!("engram_r10_1_{}_{}", name, uuid::Uuid::new_v4()));
    let _ = fs::remove_dir_all(&ws);
    fs::create_dir_all(&ws).unwrap();
    ws
}

fn write_files(root: &std::path::Path, entries: &[(&str, &str)]) {
    for (rel, body) in entries {
        let p = root.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(p, body).unwrap();
    }
}

fn large_python_module(fn_prefix: &str, count: usize, extra: &str) -> String {
    let mut s = String::new();
    for i in 0..count {
        s.push_str(&format!(
            "def {fn_prefix}_{i}(value: int) -> int:\n    total = value + {i}\n    return total * 2\n\n"
        ));
    }
    s.push_str(extra);
    s
}

// ============================================================================
// Part A: Mandatory Promotion Tests (1..10)
// ============================================================================

#[test]
fn test_a01_exact_filename_match_is_promoted() {
    let ws = setup_workspace("a01_exact_filename");
    write_files(
        &ws,
        &[
            (
                "src/billing/ledger.py",
                "def post_entry(amount: float) -> float:\n    return round(amount, 2)\n",
            ),
            (
                "src/billing/notes.py",
                &large_python_module(
                    "ledger_note",
                    20,
                    "def format_note():\n    return 'ledger note'\n",
                ),
            ),
        ],
    );
    analyze(&ws).unwrap();
    clear_context_cache();

    let res = context(&ws, "Update validation in ledger.py for rounding", 1200).unwrap();
    assert!(!res.files.is_empty());
    assert_eq!(res.files[0].path, "src/billing/ledger.py");
    assert!(res.files[0].content.contains("post_entry"));
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_a02_exact_path_match_promotes_even_in_docs() {
    let ws = setup_workspace("a02_exact_path");
    write_files(
        &ws,
        &[
            (
                "docs/conf.py",
                "project = 'Demo'\ndef setup_sphinx():\n    return True\n",
            ),
            (
                "src/confirm_flow.py",
                "def confirm_action(flag: bool) -> bool:\n    return flag\n",
            ),
        ],
    );
    analyze(&ws).unwrap();
    clear_context_cache();

    let res = context(&ws, "Edit docs/conf.py project metadata", 1200).unwrap();
    assert_eq!(res.files[0].path, "docs/conf.py");
    assert!(res.files[0].content.contains("setup_sphinx"));
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_a03_exact_symbol_match_promotes_implementation() {
    let ws = setup_workspace("a03_exact_symbol");
    write_files(
        &ws,
        &[
            (
                "src/auth/tokens.py",
                "def issue_token(user_id: int) -> str:\n    return f'tok_{user_id}'\n",
            ),
            (
                "src/auth/notes.py",
                "def describe_token_policy() -> str:\n    return 'issue token rules explain ttl'\n",
            ),
        ],
    );
    analyze(&ws).unwrap();
    clear_context_cache();

    let res = context(&ws, "Fix issue_token return format", 1200).unwrap();
    assert_eq!(res.files[0].path, "src/auth/tokens.py");
    assert!(res.files[0].content.contains("def issue_token"));
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_a04_conf_must_not_match_confirm() {
    let ws = setup_workspace("a04_conf_confirm");
    write_files(
        &ws,
        &[
            (
                "docs/conf.py",
                "project = 'ClickDocs'\ndef get_docs_conf():\n    return {'html': True}\n",
            ),
            (
                "src/pkg/termui.py",
                "def confirm_prompt(text: str, default: bool = False) -> bool:\n    return default\n",
            ),
        ],
    );
    analyze(&ws).unwrap();
    clear_context_cache();

    let res = context(
        &ws,
        "Fix confirm_prompt return value when default is False",
        1200,
    )
    .unwrap();
    assert!(!res.files.is_empty());
    assert_eq!(res.files[0].path, "src/pkg/termui.py");
    assert!(res.files[0].content.contains("confirm_prompt"));
    assert_ne!(res.files[0].path, "docs/conf.py");
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_a05_cli_must_not_match_click() {
    let ws = setup_workspace("a05_cli_click");
    write_files(
        &ws,
        &[
            (
                "examples/complex/cli.py",
                &large_python_module(
                    "example_cli_cmd",
                    18,
                    "def run_demo():\n    return 'demo'\n",
                ),
            ),
            (
                "src/pkg/runner.py",
                "class CliRunner:\n    def invoke_isolated(self, args):\n        return args\n",
            ),
        ],
    );
    analyze(&ws).unwrap();
    clear_context_cache();

    let res = context(
        &ws,
        "In click runner, CliRunner invoke_isolated does not forward args",
        600,
    )
    .unwrap();
    assert_eq!(res.files[0].path, "src/pkg/runner.py");
    assert!(res.files[0].content.contains("invoke_isolated"));
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_a06_short_filename_stems_do_not_bypass_ranking() {
    let ws = setup_workspace("a06_short_stems");
    write_files(
        &ws,
        &[
            ("src/core.py", "def legacy_stub():\n    return None\n"),
            (
                "src/scoring.py",
                "def calculate_score(items: list) -> int:\n    return len(items) * 10\n",
            ),
        ],
    );
    analyze(&ws).unwrap();
    clear_context_cache();

    let res = context(
        &ws,
        "Fix calculate_score weight for score threshold computation",
        1200,
    )
    .unwrap();
    assert_eq!(res.files[0].path, "src/scoring.py");
    assert!(res.files[0].content.contains("calculate_score"));
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_a07_case_normalized_path_and_filename() {
    let ws = setup_workspace("a07_case_norm");
    write_files(
        &ws,
        &[
            (
                "src/auth/Validator.ts",
                "export class TokenValidator {\n  validate(t: string): boolean { return t.length > 0; }\n}\n",
            ),
            ("src/auth/other.ts", "export function helper(): void {}\n"),
        ],
    );
    analyze(&ws).unwrap();
    clear_context_cache();

    let res = context(&ws, "Inspect SRC/AUTH/VALIDATOR.TS logic", 1200).unwrap();
    assert_eq!(res.files[0].path, "src/auth/Validator.ts");
    assert!(res.files[0].content.contains("TokenValidator"));
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_a08_paths_containing_similar_words_are_not_confused() {
    let ws = setup_workspace("a08_similar_words");
    write_files(
        &ws,
        &[
            (
                "examples/completion/completion.py",
                "def sample_completion():\n    return ['a', 'b']\n",
            ),
            (
                "src/pkg/shell_completion.py",
                "def get_completions_list(ctx, incomplete: str) -> list:\n    return [incomplete]\n",
            ),
        ],
    );
    analyze(&ws).unwrap();
    clear_context_cache();

    let res = context(
        &ws,
        "Shell completion fails when calling get_completions_list",
        1200,
    )
    .unwrap();
    assert_eq!(res.files[0].path, "src/pkg/shell_completion.py");
    assert!(res.files[0].content.contains("get_completions_list"));
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_a09_explicit_path_reference_beats_bm25_decoy() {
    let ws = setup_workspace("a09_explicit_path_ref");
    write_files(
        &ws,
        &[
            ("src/pkg/sub/worker.py", "def run_job():\n    return 1\n"),
            (
                "src/pkg/decoy.py",
                "def dispatch_job_dispatch_job():\n    # dispatch queue retry dispatch queue\n    return 2\n",
            ),
        ],
    );
    analyze(&ws).unwrap();
    clear_context_cache();

    let res = context(
        &ws,
        "Refactor queue dispatch in src\\pkg\\sub\\worker.py",
        1200,
    )
    .unwrap();
    assert_eq!(res.files[0].path, "src/pkg/sub/worker.py");
    assert!(res.files[0].content.contains("run_job"));
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_a10_ambiguous_short_tokens_fall_back_to_ordinary_ranking() {
    let ws = setup_workspace("a10_ambiguous_fallback");
    write_files(
        &ws,
        &[
            ("src/app.py", "def startup():\n    pass\n"),
            (
                "src/dispatcher.py",
                "def dispatch_request(req_id: str) -> str:\n    return f'handled:{req_id}'\n",
            ),
        ],
    );
    analyze(&ws).unwrap();
    clear_context_cache();

    // Contains ambiguous token 'app' and 'core', plus explicit symbol dispatch_request
    let res = context(
        &ws,
        "Fix core app request handling in dispatch_request",
        1200,
    )
    .unwrap();
    assert_eq!(res.files[0].path, "src/dispatcher.py");
    assert!(res.files[0].content.contains("dispatch_request"));
    let _ = fs::remove_dir_all(&ws);
}

// ============================================================================
// Part B: Test-File Classification Tests (1..8)
// ============================================================================

fn build_impl_and_test_workspace(name: &str) -> PathBuf {
    let ws = setup_workspace(name);
    write_files(
        &ws,
        &[
            (
                "src/pkg/options.py",
                "def normalize_envvar_prefix(prefix: str) -> str:\n    return prefix.upper()\n",
            ),
            (
                "tests/test_options.py",
                &large_python_module(
                    "helper_setup",
                    25,
                    "from src.pkg.options import normalize_envvar_prefix\n\
                     def test_toupper_envvar_prefix():\n    assert normalize_envvar_prefix('app') == 'APP'\n\n\
                     def test_auto_envvar_prefix():\n    assert normalize_envvar_prefix('cli') == 'CLI'\n\n\
                     def test_nested_envvar_prefix():\n    assert normalize_envvar_prefix('sub') == 'SUB'\n",
                ),
            ),
            (
                "tests/fixtures/option_fixtures.py",
                "def make_option_fixture():\n    return {'envvar_prefix': 'APP'}\n",
            ),
        ],
    );
    analyze(&ws).unwrap();
    ws
}

#[test]
fn test_b01_implementation_focused_query_puts_impl_first() {
    let ws = build_impl_and_test_workspace("b01_impl");
    clear_context_cache();

    let res = context(&ws, "Fix envvar_prefix normalization behavior", 600).unwrap();
    assert!(!res.files.is_empty());
    assert_eq!(res.files[0].path, "src/pkg/options.py");
    assert!(res.files[0].content.contains("normalize_envvar_prefix"));
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_b02_test_focused_query_retrieves_test_files() {
    let ws = build_impl_and_test_workspace("b02_test_focused");
    clear_context_cache();

    let res = context(&ws, "Add unit tests for envvar_prefix in tests", 1200).unwrap();
    let paths: Vec<&str> = res.files.iter().map(|f| f.path.as_str()).collect();
    assert!(paths.contains(&"tests/test_options.py"));
    let test_entry = res
        .files
        .iter()
        .find(|f| f.path == "tests/test_options.py")
        .unwrap();
    assert!(test_entry.content.contains("test_toupper_envvar_prefix"));
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_b03_mixed_implementation_and_test_query_retains_both() {
    let ws = build_impl_and_test_workspace("b03_mixed");
    clear_context_cache();

    let res = context(
        &ws,
        "Update normalize_envvar_prefix implementation and fix unit tests",
        1200,
    )
    .unwrap();
    let paths: Vec<&str> = res.files.iter().map(|f| f.path.as_str()).collect();
    assert!(paths.contains(&"src/pkg/options.py"));
    assert!(paths.contains(&"tests/test_options.py"));
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_b04_regression_failure_query_retrieves_relevant_test() {
    let ws = build_impl_and_test_workspace("b04_regression");
    clear_context_cache();

    let res = context(
        &ws,
        "Investigate failing test regression in test_toupper_envvar_prefix",
        1200,
    )
    .unwrap();
    let paths: Vec<&str> = res.files.iter().map(|f| f.path.as_str()).collect();
    assert!(paths.contains(&"tests/test_options.py"));
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_b05_test_fixture_query_discovers_fixture() {
    let ws = build_impl_and_test_workspace("b05_fixture");
    clear_context_cache();

    let res = context(
        &ws,
        "Update make_option_fixture in test fixture setup",
        1200,
    )
    .unwrap();
    let paths: Vec<&str> = res.files.iter().map(|f| f.path.as_str()).collect();
    assert!(paths.contains(&"tests/fixtures/option_fixtures.py"));
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_b06_ambiguous_query_keeps_impl_ahead_of_tests() {
    let ws = build_impl_and_test_workspace("b06_ambiguous");
    clear_context_cache();

    let res = context(&ws, "envvar_prefix handling", 1200).unwrap();
    assert!(!res.files.is_empty());
    assert_eq!(res.files[0].path, "src/pkg/options.py");
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_b07_high_lexical_score_test_cannot_starve_impl() {
    let ws = setup_workspace("b07_high_lexical_test");
    write_files(
        &ws,
        &[
            (
                "src/pkg/formatter.py",
                "def wrap_help_text(text: str, width: int = 78) -> str:\n    return text[:width]\n",
            ),
            (
                "tests/test_formatter.py",
                &large_python_module(
                    "test_wrap_help_text_case",
                    35,
                    "from src.pkg.formatter import wrap_help_text\n\
                     def test_wrap_help_text_default():\n    assert wrap_help_text('hello') == 'hello'\n",
                ),
            ),
        ],
    );
    analyze(&ws).unwrap();
    clear_context_cache();

    // Test file has far more symbol & lexical hits for wrap_help_text, yet query is an implementation bug
    let res = context(&ws, "Fix wrap_help_text line width bug", 500).unwrap();
    assert!(!res.files.is_empty());
    assert_eq!(res.files[0].path, "src/pkg/formatter.py");
    assert!(res.files[0].content.contains("wrap_help_text"));
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_b08_relevant_test_remains_discoverable_when_budget_allows() {
    let ws = build_impl_and_test_workspace("b08_discoverable");
    clear_context_cache();

    let res = context(&ws, "Fix normalize_envvar_prefix", 2000).unwrap();
    let paths: Vec<&str> = res.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths[0], "src/pkg/options.py");
    assert!(
        paths.contains(&"tests/test_options.py"),
        "Relevant supporting test should still be discovered when budget permits, got {:?}",
        paths
    );
    let _ = fs::remove_dir_all(&ws);
}

// ============================================================================
// Part C: Context Packing & Budget Protection Tests (1..10 + Click Regression)
// ============================================================================

#[test]
fn test_c01_large_rank1_file_does_not_starve_relevant_small_files() {
    let ws = setup_workspace("c01_large_plus_small");
    let big_mod = large_python_module(
        "command_helper",
        40,
        "def dispatch_command(name: str) -> str:\n    return f'cmd:{name}'\n",
    );
    write_files(
        &ws,
        &[
            ("src/core.py", &big_mod),
            (
                "src/utils.py",
                "def format_command_name(raw: str) -> str:\n    return raw.strip().lower()\n",
            ),
            (
                "src/types.py",
                "class CommandType:\n    def convert(self, v: str) -> str:\n        return v\n",
            ),
        ],
    );
    analyze(&ws).unwrap();
    clear_context_cache();

    let res = context(
        &ws,
        "Fix dispatch_command format_command_name and CommandType handling",
        1200,
    )
    .unwrap();
    assert!(res.estimated_tokens <= 1200);
    let paths: Vec<&str> = res.files.iter().map(|f| f.path.as_str()).collect();
    assert!(
        paths.len() >= 2,
        "Multiple relevant files must fit instead of rank-1 starving all others; got {:?}",
        paths
    );
    assert!(paths.contains(&"src/core.py"));
    assert!(paths.contains(&"src/utils.py"));
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_c02_several_equally_relevant_files_share_budget() {
    let ws = setup_workspace("c02_equal_peers");
    let body_a = large_python_module("alpha_step", 15, "def process_alpha():\n    return 1\n");
    let body_b = large_python_module("beta_step", 15, "def process_beta():\n    return 2\n");
    let body_c = large_python_module("gamma_step", 15, "def process_gamma():\n    return 3\n");
    write_files(
        &ws,
        &[
            ("src/alpha.py", &body_a),
            ("src/beta.py", &body_b),
            ("src/gamma.py", &body_c),
        ],
    );
    analyze(&ws).unwrap();
    clear_context_cache();

    let res = context(
        &ws,
        "Coordinate process_alpha process_beta process_gamma pipeline",
        1000,
    )
    .unwrap();
    assert!(res.estimated_tokens <= 1000);
    assert!(
        res.files.len() == 3,
        "All 3 equally relevant files should be packed under proportional capping, got {:?}",
        res.files.iter().map(|f| &f.path).collect::<Vec<_>>()
    );
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_c03_extremely_large_mandatory_file_is_compacted_not_dropped() {
    let ws = setup_workspace("c03_large_mandatory");
    let mut big = String::from("def giant_mandatory_entry(x: int) -> int:\n");
    for i in 0..120 {
        big.push_str(&format!("    x += {i}\n"));
    }
    big.push_str("    return x\n");
    write_files(&ws, &[("src/giant.py", &big)]);
    analyze(&ws).unwrap();
    clear_context_cache();

    let res = context_scoped_optimized(
        &ws,
        "Fix giant_mandatory_entry",
        180,
        None,
        None,
        DetailLevel::Full,
        None,
    )
    .unwrap();
    assert!(
        res.estimated_tokens <= 180,
        "Estimated tokens {} exceeded budget 180",
        res.estimated_tokens
    );
    assert!(
        res.files.iter().any(|f| f.path == "src/giant.py"),
        "Mandatory file must be preserved via bounded range/compaction, not silently dropped"
    );
    assert!(
        res.gaps.iter().any(|g| g.contains("BUDGET_PRESSURE")),
        "Mandatory compaction must report budget pressure in gaps: {:?}",
        res.gaps
    );
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_c04_multiple_mandatory_files_share_reserved_budget() {
    let ws = setup_workspace("c04_multi_mandatory");
    write_files(
        &ws,
        &[
            (
                "src/first_component.py",
                &large_python_module("first_fn", 18, "def run_first():\n    return 1\n"),
            ),
            (
                "src/second_component.py",
                &large_python_module("second_fn", 18, "def run_second():\n    return 2\n"),
            ),
        ],
    );
    analyze(&ws).unwrap();
    clear_context_cache();

    let res = context(
        &ws,
        "Update first_component.py and second_component.py interfaces",
        800,
    )
    .unwrap();
    assert!(res.estimated_tokens <= 800);
    let paths: Vec<&str> = res.files.iter().map(|f| f.path.as_str()).collect();
    assert!(
        paths.contains(&"src/first_component.py") && paths.contains(&"src/second_component.py"),
        "Both mandatory files must be included, got {:?}",
        paths
    );
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_c05_single_candidate_uses_full_available_budget() {
    let ws = setup_workspace("c05_single_candidate");
    let single = large_python_module("solo_step", 22, "def execute_solo():\n    return 42\n");
    write_files(&ws, &[("src/solo.py", &single)]);
    analyze(&ws).unwrap();
    clear_context_cache();

    let res = context_scoped_optimized(
        &ws,
        "Inspect execute_solo",
        1200,
        None,
        None,
        DetailLevel::Full,
        None,
    )
    .unwrap();
    assert_eq!(res.files.len(), 1);
    assert_eq!(res.files[0].path, "src/solo.py");
    assert!(res.files[0].content.contains("execute_solo"));
    assert!(res.estimated_tokens <= 1200);
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_c06_budget_too_small_for_all_candidates_excludes_lower_ranked_cleanly() {
    let ws = setup_workspace("c06_small_budget");
    for idx in 1..=6 {
        let p = format!("src/worker_{idx}.py");
        let mut target_fn =
            format!("def execute(val: int) -> int:\n    \"\"\"worker batch step {idx}\"\"\"\n");
        for line_i in 0..22 {
            target_fn.push_str(&format!("    val += {line_i} # worker batch processing\n"));
        }
        target_fn.push_str(&format!("    return val + {idx}\n"));
        let b = large_python_module(&format!("batch_step_{idx}"), 6, &target_fn);
        write_files(&ws, &[(&p, &b)]);
    }
    analyze(&ws).unwrap();
    clear_context_cache();

    let res = context_scoped_optimized(
        &ws,
        "worker batch processing execute step",
        220,
        None,
        None,
        DetailLevel::Full,
        None,
    )
    .unwrap();
    assert!(res.estimated_tokens <= 220);
    assert!(!res.files.is_empty());
    assert!(!res.excluded_files.is_empty());
    let manifest = res.omission_manifest.unwrap();
    assert_eq!(manifest.budget_status, "TRUNCATED_AT_BUDGET");
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_c07_mixed_implementation_tests_and_config() {
    let ws = setup_workspace("c07_mixed_categories");
    write_files(
        &ws,
        &[
            (
                "src/app/server.py",
                "def start_server(port: int) -> int:\n    return port\n",
            ),
            (
                "tests/test_server.py",
                "from src.app.server import start_server\ndef test_start_server():\n    assert start_server(8080) == 8080\n",
            ),
            (
                "config/server_settings.py",
                "def get_default_port() -> int:\n    return 8080\n",
            ),
        ],
    );
    analyze(&ws).unwrap();
    clear_context_cache();

    let res = context(
        &ws,
        "Check start_server implementation, server_settings config, and unit tests",
        1500,
    )
    .unwrap();
    let paths: Vec<&str> = res.files.iter().map(|f| f.path.as_str()).collect();
    assert!(paths.contains(&"src/app/server.py"));
    assert!(paths.contains(&"config/server_settings.py"));
    assert!(paths.contains(&"tests/test_server.py"));
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_c08_source_range_truncation_keeps_meaningful_content() {
    let ws = setup_workspace("c08_source_range_truncation");
    let mut big_class =
        String::from("class Parameter:\n    def __init__(self, name):\n        self.name = name\n");
    for i in 0..45 {
        big_class.push_str(&format!(
            "    def helper_{i}(self, x):\n        return x + {i}\n"
        ));
    }
    big_class.push_str("    def process_value(self, ctx, val):\n        return val\n");
    write_files(
        &ws,
        &[
            ("src/params.py", &big_class),
            (
                "src/consumer.py",
                "def consume_param(p):\n    return p.process_value(None, 'ok')\n",
            ),
        ],
    );
    analyze(&ws).unwrap();
    clear_context_cache();

    let res = context(&ws, "Fix Parameter and consume_param interaction", 550).unwrap();
    assert!(res.estimated_tokens <= 550);
    let p_entry = res
        .files
        .iter()
        .find(|f| f.path == "src/params.py")
        .unwrap();
    assert!(p_entry.content.contains("Parameter"));
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_c09_excluded_files_ordered_by_tier_and_score() {
    let ws = setup_workspace("c09_excluded_order");
    let large_a = large_python_module("alpha_big", 22, "def primary_target():\n    return 1\n");
    let large_b = large_python_module("beta_big", 22, "def high_rank_secondary():\n    return 2\n");
    let large_c = large_python_module("gamma_big", 22, "def low_rank_optional():\n    return 3\n");
    write_files(
        &ws,
        &[
            ("src/alpha.py", &large_a),
            ("src/beta.py", &large_b),
            ("src/gamma.py", &large_c),
        ],
    );
    analyze(&ws).unwrap();
    clear_context_cache();

    // At 300 tokens with alpha & beta targeted and gamma only optional
    let res = context(&ws, "Fix primary_target and high_rank_secondary", 300).unwrap();
    assert!(res.estimated_tokens <= 300);
    if res.excluded_files.len() >= 2 {
        // Excluded list should never place an excluded Tier1 item behind a lower-tier item
        let manifest = res.omission_manifest.unwrap();
        let comp_tiers: Vec<usize> = manifest
            .omission_manifest
            .iter()
            .filter(|o| o.omission_status == "COMPLETELY_OMITTED")
            .map(|o| o.priority_tier)
            .collect();
        for w in comp_tiers.windows(2) {
            assert!(
                w[0] <= w[1],
                "Excluded tiers must be ordered ascending: {:?}",
                comp_tiers
            );
        }
    }
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_c10_deterministic_output_across_repeated_runs() {
    let ws = setup_workspace("c10_deterministic");
    write_files(
        &ws,
        &[
            (
                "src/a.py",
                &large_python_module("fn_a", 12, "def run_a():\n    return 1\n"),
            ),
            (
                "src/b.py",
                &large_python_module("fn_b", 12, "def run_b():\n    return 2\n"),
            ),
            ("tests/test_ab.py", "def test_run_a():\n    assert True\n"),
        ],
    );
    analyze(&ws).unwrap();

    clear_context_cache();
    let r1 = context(&ws, "Refactor run_a and run_b execution", 700).unwrap();
    clear_context_cache();
    let r2 = context(&ws, "Refactor run_a and run_b execution", 700).unwrap();

    assert_eq!(r1.estimated_tokens, r2.estimated_tokens);
    assert_eq!(r1.files.len(), r2.files.len());
    for (f1, f2) in r1.files.iter().zip(r2.files.iter()) {
        assert_eq!(f1.path, f2.path);
        assert_eq!(f1.score, f2.score);
        assert_eq!(f1.content, f2.content);
    }
    assert_eq!(r1.excluded_files, r2.excluded_files);
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_click_starvation_regression_r9_6_reproduction() {
    // Reproduces the exact R9.6 Click failure pattern:
    // - Query mentions "click", "confirm", and `envvar_prefix`
    // - docs/conf.py previously entered Tier0Mandatory due to "conf" in "confirm"
    // - examples/complex/complex/cli.py previously entered Tier0Mandatory due to "cli" in "click"
    // - tests/test_options.py previously entered Tier1Direct ahead of src/click/core.py & utils.py
    //   and consumed ~1,100 tokens, starving implementation files at rank 1.
    let ws = setup_workspace("click_starvation_regression");
    let mut resolve_body =
        String::from("class Parameter:\n    def resolve_envvar_value(self, ctx):\n");
    for i in 0..15 {
        resolve_body.push_str(&format!("        step_{i} = ctx\n"));
    }
    resolve_body.push_str("        return None\n\nclass Option(Parameter):\n    def handle_parse_result(self, ctx, opts, args):\n        return opts\n");
    let core_src = large_python_module("core_helper", 28, &resolve_body);
    let mut complex_cli_body = String::from("def complex_cli():\n");
    for i in 0..25 {
        complex_cli_body.push_str(&format!("    v_{i} = 'click'\n"));
    }
    complex_cli_body.push_str("    return 'example'\n");
    let cli_ex_src = large_python_module("cli_example", 16, &complex_cli_body);

    write_files(
        &ws,
        &[
            (
                "docs/conf.py",
                "project = 'Click'\nhtml_theme = 'pocoo'\ndef setup(app):\n    return app\n",
            ),
            ("examples/complex/complex/cli.py", &cli_ex_src),
            (
                "tests/test_options.py",
                &large_python_module(
                    "test_extra_option",
                    32,
                    "from src.click.core import Option\n\
                     def test_toupper_envvar_prefix():\n    assert True\n\n\
                     def test_show_envvar_auto_prefix():\n    assert True\n\n\
                     def test_custom_envvar_prefix():\n    assert True\n",
                ),
            ),
            ("src/click/core.py", &core_src),
            (
                "src/click/termui.py",
                "def confirm(text: str, default: bool = False) -> bool:\n    return default\n",
            ),
        ],
    );
    analyze(&ws).unwrap();
    clear_context_cache();

    let res = context_scoped_optimized(
        &ws,
        "In click, fix Option resolve_envvar_value and confirm prompt envvar_prefix behavior",
        280,
        None,
        None,
        DetailLevel::Full,
        None,
    )
    .unwrap();
    assert!(res.estimated_tokens <= 280);
    let paths: Vec<&str> = res.files.iter().map(|f| f.path.as_str()).collect();
    assert!(
        paths.contains(&"src/click/core.py"),
        "src/click/core.py must NOT be starved out of tight Full context: {:?}",
        paths
    );
    assert!(
        paths.contains(&"src/click/termui.py"),
        "src/click/termui.py must be retrieved within budget: {:?}",
        paths
    );
    assert!(
        !paths.contains(&"docs/conf.py"),
        "docs/conf.py must not be promoted by 'confirm' substring into tight budget: {:?}",
        paths
    );
    assert!(
        !paths.contains(&"examples/complex/complex/cli.py"),
        "examples/complex/complex/cli.py must not be promoted by 'click' substring into tight budget: {:?}",
        paths
    );

    clear_context_cache();
    let res_1200 = context(
        &ws,
        "In click, fix Option resolve_envvar_value and confirm prompt envvar_prefix behavior",
        1200,
    )
    .unwrap();
    let paths_1200: Vec<&str> = res_1200.files.iter().map(|f| f.path.as_str()).collect();
    assert!(
        paths_1200.len() >= 2
            && (paths_1200[0] == "src/click/core.py" || paths_1200[0] == "src/click/termui.py")
            && (paths_1200[1] == "src/click/core.py" || paths_1200[1] == "src/click/termui.py"),
        "Implementation files must outrank tests/examples/docs at 1200 budget: {:?}",
        paths_1200
    );
    let _ = fs::remove_dir_all(&ws);
}
