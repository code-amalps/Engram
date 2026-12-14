use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

use engram::analyzer::{analyze, generate_bounded_excerpt};
use engram::mcp::{
    all_tools_definitions, compute_envelope_bytes, core_tools_definitions, derive_target_language,
    mcp_call, signature_comment_prefix,
};

fn setup_ws(name: &str) -> PathBuf {
    let ws = std::env::temp_dir().join(format!("engram_r10_5_{}_{}", name, uuid::Uuid::new_v4()));
    let _ = fs::remove_dir_all(&ws);
    fs::create_dir_all(&ws).unwrap();
    ws
}

fn write_file_rel(ws: &Path, rel: &str, content: &str) {
    let p = ws.join(rel);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, content).unwrap();
}

fn parse_inner(res: &Value) -> Value {
    let txt = res["content"][0]["text"]
        .as_str()
        .expect("MCP content[0].text must be string");
    serde_json::from_str(txt).expect("MCP text must be valid JSON")
}

fn seed_omission_python_repo(ws: &Path) {
    write_file_rel(
        ws,
        "auth/tokens.py",
        r#"def sign_raw(user_id: int) -> str:
    return f"tok_{user_id}"

def issue_token(user_id: int) -> str:
    if user_id <= 0:
        raise ValueError("invalid")
    return sign_raw(user_id)
"#,
    );
    write_file_rel(
        ws,
        "api/views.py",
        r#"from auth.tokens import issue_token

def login_view(uid: int) -> str:
    return issue_token(uid)
"#,
    );
    write_file_rel(
        ws,
        "tests/test_tokens.py",
        r#"from auth.tokens import issue_token

def test_issue_token():
    assert issue_token(4) == "tok_4"
"#,
    );
    for i in 0..35 {
        write_file_rel(
            ws,
            &format!("workers/job_{:02}.py", i),
            &format!(
                "# token workflow worker {}\ndef run_job_{:02}(user_id: int) -> int:\n    return user_id + {}\n",
                i, i, i
            ),
        );
    }
}

fn seed_multilang_repo(ws: &Path) {
    write_file_rel(
        ws,
        "src/py_service.py",
        r#"def py_process_order(order_id: int, amount: float) -> float:
    if order_id <= 0:
        raise ValueError("bad order")
    return amount * 1.1
"#,
    );
    write_file_rel(
        ws,
        "src/ts_service.ts",
        r#"export function tsProcessOrder(orderId: number, amount: number): number {
  if (orderId <= 0) throw new Error("bad order");
  return amount * 1.1;
}
"#,
    );
    write_file_rel(
        ws,
        "src/rs_service.rs",
        r#"pub fn rs_process_order(order_id: i64, amount: f64) -> f64 {
    if order_id <= 0 {
        return 0.0;
    }
    amount * 1.1
}
"#,
    );
    write_file_rel(
        ws,
        "src/go_service.go",
        r#"package svc

func GoProcessOrder(orderId int, amount float64) float64 {
	if orderId <= 0 {
		return 0
	}
	return amount * 1.1
}
"#,
    );
    write_file_rel(
        ws,
        "src/JavaService.java",
        r#"public class JavaService {
    public double javaProcessOrder(int orderId, double amount) {
        return orderId > 0 ? amount * 1.1 : 0.0;
    }
}
"#,
    );
    write_file_rel(
        ws,
        "src/CsService.cs",
        r#"public class CsService {
    public double CsProcessOrder(int orderId, double amount) {
        return orderId > 0 ? amount * 1.1 : 0.0;
    }
}
"#,
    );
    write_file_rel(
        ws,
        "src/js_service.js",
        r#"export function jsProcessOrder(orderId, amount) {
  return orderId > 0 ? amount * 1.1 : 0;
}
"#,
    );
    write_file_rel(ws, "docs/notes.custom", "order pipeline specification\n");
}

#[test]
fn test_r10_5_01_get_context_compact_no_duplicate_omission_array() {
    let ws = setup_ws("ctx_compact_dedup");
    seed_omission_python_repo(&ws);
    analyze(&ws).unwrap();

    let res = mcp_call(
        &ws,
        "engram_get_context",
        &json!({ "task": "issue_token worker validation", "token_budget": 300 }),
    )
    .unwrap();
    let parsed = parse_inner(&res);
    let man = parsed["omission_manifest"]
        .as_object()
        .expect("omission_manifest must be an object");

    assert!(
        man.get("sample_omissions")
            .and_then(|v| v.as_array())
            .is_some(),
        "canonical sample_omissions array must be present"
    );
    assert!(
        !man.contains_key("omission_manifest"),
        "duplicate inner omission_manifest key must be removed"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_r10_5_02_get_context_details_true_no_duplicate_omission_array() {
    let ws = setup_ws("ctx_details_dedup");
    seed_omission_python_repo(&ws);
    analyze(&ws).unwrap();

    let res = mcp_call(
        &ws,
        "engram_get_context",
        &json!({ "task": "issue_token worker validation", "token_budget": 300, "details": true }),
    )
    .unwrap();
    let parsed = parse_inner(&res);
    let man = parsed["omission_manifest"]
        .as_object()
        .expect("omission_manifest must be present when details=true");

    assert!(man.get("sample_omissions").is_some());
    assert!(
        !man.contains_key("omission_manifest"),
        "duplicate inner omission_manifest key must also be removed when details=true"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_r10_5_03_get_context_preserves_omission_totals_and_grouped_reasons() {
    let ws = setup_ws("ctx_totals_reasons");
    seed_omission_python_repo(&ws);
    analyze(&ws).unwrap();

    let res = mcp_call(
        &ws,
        "engram_get_context",
        &json!({ "task": "issue_token run_job", "token_budget": 200 }),
    )
    .unwrap();
    let parsed = parse_inner(&res);
    let man = parsed["omission_manifest"].as_object().unwrap();

    let omitted = man["omitted_items_count"].as_u64().unwrap();
    let samples = man["sample_omissions"].as_array().unwrap();
    assert!(omitted >= 10, "expected >= 10 omitted items, got {omitted}");
    assert!(!samples.is_empty() && samples.len() <= 4);
    assert_eq!(
        man["manifest_truncated"].as_bool().unwrap(),
        omitted > samples.len() as u64
    );
    assert_eq!(
        man["unrepresented_omissions_count"].as_u64().unwrap(),
        omitted - samples.len() as u64
    );

    let reasons = man["omission_reasons"].as_object().unwrap();
    let reason_sum: u64 = reasons.values().filter_map(|v| v.as_u64()).sum();
    assert!(reason_sum > 0 && reason_sum <= omitted);
    assert!(
        reasons
            .keys()
            .all(|k| !k.contains("(needed ") && !k.contains("(per-file cap ")),
        "grouped omission_reasons must not repeat per-file token jitter: {:?}",
        reasons.keys().collect::<Vec<_>>()
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_r10_5_04_get_context_preserves_budget_metadata_and_guidance() {
    let ws = setup_ws("ctx_budget_meta");
    seed_omission_python_repo(&ws);
    analyze(&ws).unwrap();

    let res = mcp_call(
        &ws,
        "engram_get_context",
        &json!({ "task": "issue_token", "token_budget": 250 }),
    )
    .unwrap();
    let parsed = parse_inner(&res);
    let man = &parsed["omission_manifest"];

    for key in [
        "budget_status",
        "budget_tokens_limit",
        "budget_tokens_estimated",
        "packed_tokens",
        "remaining_tokens",
        "omitted_tokens",
        "included_items_count",
        "omitted_items_count",
        "targeted_retrieval_guidance",
    ] {
        assert!(!man[key].is_null(), "missing required metadata key {key}");
    }
    assert!(
        man["targeted_retrieval_guidance"]
            .as_str()
            .unwrap()
            .contains("engram_inspect_symbol")
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_r10_5_05_get_context_preserves_target_files_ranking_and_tokens() {
    let ws = setup_ws("ctx_ranking_parity");
    seed_omission_python_repo(&ws);
    analyze(&ws).unwrap();

    let res = mcp_call(
        &ws,
        "engram_get_context",
        &json!({ "task": "Fix issue_token in auth/tokens.py", "token_budget": 800 }),
    )
    .unwrap();
    let parsed = parse_inner(&res);
    assert_eq!(parsed["status"], "READY");
    assert_eq!(parsed["token_budget"], 800);
    assert!(parsed["estimated_tokens"].as_u64().unwrap() > 0);
    let targets: Vec<&str> = parsed["target_files"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["path"].as_str())
        .collect();
    assert!(targets.contains(&"auth/tokens.py"), "got {targets:?}");

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_r10_5_06_inspect_symbol_default_compact_avoids_prose_duplication() {
    let ws = setup_ws("inspect_compact");
    seed_omission_python_repo(&ws);
    analyze(&ws).unwrap();

    let compact_res = mcp_call(
        &ws,
        "engram_inspect_symbol",
        &json!({ "target": "issue_token" }),
    )
    .unwrap();
    let verbose_res = mcp_call(
        &ws,
        "engram_inspect_symbol",
        &json!({ "target": "issue_token", "include_explanation": true }),
    )
    .unwrap();

    let compact_json = parse_inner(&compact_res);
    let verbose_json = parse_inner(&verbose_res);

    let compact_exp = compact_json["explanation"].as_str().unwrap();
    let verbose_exp = verbose_json["explanation"].as_str().unwrap();

    assert!(compact_exp.contains("Impact summary:") || compact_exp.contains("No downstream"));
    assert!(
        !compact_exp.contains("🔍 PROVENANCE"),
        "compact explanation must not repeat provenance tree"
    );
    assert!(
        !compact_exp.contains("💥 IMPACT BLAST RADIUS"),
        "compact explanation must not repeat cone headings"
    );
    assert!(verbose_exp.contains("IMPACT BLAST RADIUS"));
    assert!(
        compact_exp.len() * 3 <= verbose_exp.len(),
        "compact ({}) should be <1/3 verbose ({})",
        compact_exp.len(),
        verbose_exp.len()
    );
    assert_eq!(compact_json["impact_cone"], verbose_json["impact_cone"]);

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_r10_5_07_inspect_symbol_compact_false_opt_in_parity() {
    let ws = setup_ws("inspect_opt_in");
    seed_omission_python_repo(&ws);
    analyze(&ws).unwrap();

    let res_flag = mcp_call(
        &ws,
        "engram_inspect_symbol",
        &json!({ "target": "issue_token", "include_explanation": true }),
    )
    .unwrap();
    let res_compact_false = mcp_call(
        &ws,
        "engram_inspect_symbol",
        &json!({ "target": "issue_token", "compact": false }),
    )
    .unwrap();

    assert_eq!(
        parse_inner(&res_flag)["explanation"],
        parse_inner(&res_compact_false)["explanation"]
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_r10_5_08_inspect_symbol_python_language_and_comment_prefix() {
    let ws = setup_ws("inspect_py_lang");
    seed_omission_python_repo(&ws);
    analyze(&ws).unwrap();

    let res = mcp_call(
        &ws,
        "engram_inspect_symbol",
        &json!({ "target": "issue_token" }),
    )
    .unwrap();
    let parsed = parse_inner(&res);

    assert_eq!(parsed["language"].as_str().unwrap(), "python");
    let exc = parsed["code_excerpt"]
        .as_str()
        .expect("python code_excerpt");
    assert!(exc.starts_with("# Signature: "), "got: {exc}");
    assert!(
        !exc.contains("// Signature:"),
        "Python excerpt must never use TS // Signature"
    );

    // Verify large Python excerpt contraction avoids TS // comment and trailing }
    let large_py: Vec<&str> = std::iter::repeat("    x += 1").take(50).collect();
    let (contracted, status) = generate_bounded_excerpt(&large_py, 1, 50, &[], "python");
    assert_eq!(status, "CONTRACTED");
    assert!(contracted.contains("# ... [remaining body elided]"));
    assert!(
        !contracted.ends_with('}'),
        "Python contracted excerpt must not append closing brace"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_r10_5_09_inspect_symbol_typescript_language_and_prefix() {
    let ws = setup_ws("inspect_ts_lang");
    seed_multilang_repo(&ws);
    analyze(&ws).unwrap();

    let res = mcp_call(
        &ws,
        "engram_inspect_symbol",
        &json!({ "target": "tsProcessOrder" }),
    )
    .unwrap();
    let parsed = parse_inner(&res);
    assert_eq!(parsed["language"].as_str().unwrap(), "typescript");
    let exc = parsed["code_excerpt"].as_str().expect("ts code_excerpt");
    assert!(exc.starts_with("// Signature: "), "got: {exc}");

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_r10_5_10_inspect_symbol_rust_language_and_prefix() {
    let ws = setup_ws("inspect_rs_lang");
    seed_multilang_repo(&ws);
    analyze(&ws).unwrap();

    let res = mcp_call(
        &ws,
        "engram_inspect_symbol",
        &json!({ "target": "rs_process_order" }),
    )
    .unwrap();
    let parsed = parse_inner(&res);
    assert_eq!(parsed["language"].as_str().unwrap(), "rust");
    let exc = parsed["code_excerpt"].as_str().expect("rs code_excerpt");
    assert!(exc.starts_with("// Signature: "), "got: {exc}");

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_r10_5_11_inspect_symbol_go_java_csharp_js_languages() {
    let ws = setup_ws("inspect_other_langs");
    seed_multilang_repo(&ws);
    analyze(&ws).unwrap();

    for (target, expected_lang) in [
        ("GoProcessOrder", "go"),
        ("JavaService", "java"),
        ("CsService", "csharp"),
        ("jsProcessOrder", "javascript"),
    ] {
        let res = mcp_call(&ws, "engram_inspect_symbol", &json!({ "target": target })).unwrap();
        let parsed = parse_inner(&res);
        assert_eq!(
            parsed["language"].as_str(),
            Some(expected_lang),
            "target {target} language mismatch: {parsed}"
        );
    }

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_r10_5_12_inspect_symbol_mixed_language_repo_no_bleed() {
    let ws = setup_ws("inspect_mixed_lang");
    seed_multilang_repo(&ws);
    analyze(&ws).unwrap();

    let py = parse_inner(
        &mcp_call(
            &ws,
            "engram_inspect_symbol",
            &json!({ "target": "py_process_order" }),
        )
        .unwrap(),
    );
    let ts = parse_inner(
        &mcp_call(
            &ws,
            "engram_inspect_symbol",
            &json!({ "target": "tsProcessOrder" }),
        )
        .unwrap(),
    );

    assert_eq!(py["language"], "python");
    assert!(
        py["code_excerpt"]
            .as_str()
            .unwrap()
            .starts_with("# Signature: ")
    );
    assert_eq!(ts["language"], "typescript");
    assert!(
        ts["code_excerpt"]
            .as_str()
            .unwrap()
            .starts_with("// Signature: ")
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_r10_5_13_inspect_symbol_unknown_extension_explicit_unknown_never_ts() {
    let ws = setup_ws("inspect_unknown_lang");
    seed_multilang_repo(&ws);
    analyze(&ws).unwrap();

    // Unrecognized / extensionless files derive explicit "unknown" (never "typescript")
    assert_eq!(
        derive_target_language(Some("docs/notes.custom")),
        Some("unknown")
    );
    assert_eq!(derive_target_language(Some("Dockerfile")), Some("unknown"));
    assert_eq!(derive_target_language(None), None);
    assert_eq!(signature_comment_prefix("unknown"), "Signature: ");
    assert_eq!(signature_comment_prefix("python"), "# Signature: ");
    assert_eq!(signature_comment_prefix("typescript"), "// Signature: ");

    // Live MCP inspect on unindexed unrecognized extension errors cleanly without crashing or faking TS
    let custom_err = mcp_call(
        &ws,
        "engram_inspect_symbol",
        &json!({ "target": "docs/notes.custom" }),
    );
    assert!(custom_err.is_err());

    let sample_lines: Vec<&str> = std::iter::repeat("line item").take(50).collect();
    let (contracted, _) = generate_bounded_excerpt(&sample_lines, 1, 50, &[], "unknown");
    assert!(!contracted.contains("// ..."));
    assert!(!contracted.ends_with('}'));

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_r10_5_14_inspect_symbol_qualified_path_symbol_resolves_excerpt() {
    let ws = setup_ws("inspect_qualified_sym");
    seed_multilang_repo(&ws);
    analyze(&ws).unwrap();

    let res = mcp_call(
        &ws,
        "engram_inspect_symbol",
        &json!({ "target": "src/py_service.py::py_process_order" }),
    )
    .unwrap();
    let parsed = parse_inner(&res);

    assert_eq!(parsed["target_file"].as_str(), Some("src/py_service.py"));
    assert_eq!(parsed["language"].as_str(), Some("python"));
    assert!(
        parsed["line_range"].is_array(),
        "qualified target must resolve line_range"
    );
    assert_eq!(parsed["completeness"].as_str(), Some("COMPLETE"));
    assert!(
        parsed["code_excerpt"]
            .as_str()
            .unwrap()
            .starts_with("# Signature: def py_process_order")
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_r10_5_15_global_16kb_limit_and_custom_max_bytes_preserved() {
    let ws = setup_ws("inspect_16kb_limit");
    write_file_rel(
        &ws,
        "src/hub.py",
        "def hub_fn(x: int) -> int:\n    return x + 1\n",
    );
    for i in 0..45 {
        write_file_rel(
            &ws,
            &format!("src/caller_{:02}.py", i),
            &format!(
                "from src.hub import hub_fn\ndef call_{:02}(v: int) -> int:\n    return hub_fn(v) + {}\n",
                i, i
            ),
        );
    }
    analyze(&ws).unwrap();

    for limit in [4096_usize, 16384_usize] {
        let res = mcp_call(
            &ws,
            "engram_inspect_symbol",
            &json!({ "target": "hub_fn", "depth": 2, "max_entities": 20, "max_bytes": limit }),
        )
        .unwrap();
        let env_bytes = compute_envelope_bytes(&json!(1), &res);
        assert!(
            env_bytes <= limit,
            "wire envelope {env_bytes} exceeded limit {limit}"
        );
        let parsed = parse_inner(&res);
        assert_eq!(parsed["target"], "hub_fn");
        if limit == 16384 {
            assert!(
                parsed.get("impact_cone").is_some() && parsed["payload_truncated"].is_null(),
                "16KB limit must preserve structured impact_cone rather than emergency stub"
            );
        }
    }

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_r10_5_16_mcp_schemas_expose_include_explanation_and_compact() {
    for defs in [core_tools_definitions(), all_tools_definitions()] {
        let tools = defs.as_array().unwrap();
        let inspect = tools
            .iter()
            .find(|t| t["name"] == "engram_inspect_symbol")
            .expect("engram_inspect_symbol must exist");
        let props = inspect["inputSchema"]["properties"].as_object().unwrap();
        assert!(props.contains_key("include_explanation"));
        assert!(props.contains_key("compact"));
    }
}

#[test]
fn test_r10_5_17_semantic_parity_and_compact_wire_savings() {
    let ws = setup_ws("semantic_parity_savings");
    seed_omission_python_repo(&ws);
    analyze(&ws).unwrap();

    let compact_res = mcp_call(
        &ws,
        "engram_inspect_symbol",
        &json!({ "target": "issue_token" }),
    )
    .unwrap();
    let verbose_res = mcp_call(
        &ws,
        "engram_inspect_symbol",
        &json!({ "target": "issue_token", "include_explanation": true }),
    )
    .unwrap();

    let compact_txt = compact_res["content"][0]["text"].as_str().unwrap();
    let verbose_txt = verbose_res["content"][0]["text"].as_str().unwrap();
    assert!(
        compact_txt.len() < verbose_txt.len(),
        "compact ({}) must be smaller than verbose ({})",
        compact_txt.len(),
        verbose_txt.len()
    );

    let c_val: Value = serde_json::from_str(compact_txt).unwrap();
    let v_val: Value = serde_json::from_str(verbose_txt).unwrap();
    assert_eq!(c_val["target"], v_val["target"]);
    assert_eq!(c_val["target_file"], v_val["target_file"]);
    assert_eq!(c_val["language"], v_val["language"]);
    assert_eq!(c_val["line_range"], v_val["line_range"]);
    assert_eq!(c_val["code_excerpt"], v_val["code_excerpt"]);
    assert_eq!(c_val["completeness"], v_val["completeness"]);
    assert_eq!(c_val["impact_cone"], v_val["impact_cone"]);

    let _ = fs::remove_dir_all(&ws);
}
