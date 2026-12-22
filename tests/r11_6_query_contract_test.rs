use engram::impact::compute_impact_cone;
use engram::knowledge_graph::{KnowledgeGraphIndex, open_graph_db, sync_knowledge_graph};
use engram::storage::db;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

struct TempWorkspace {
    root: PathBuf,
}

impl TempWorkspace {
    fn new(prefix: &str) -> Self {
        let root = std::env::temp_dir().join(format!("{prefix}_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).expect("create temp workspace");
        Self { root }
    }

    fn path(&self) -> &Path {
        &self.root
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn setup_repo(prefix: &str, files: &[(&str, &str)]) -> TempWorkspace {
    let dir = TempWorkspace::new(prefix);
    for (rel, content) in files {
        let p = dir.path().join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).expect("create_dir_all");
        }
        fs::write(p, content).expect("write file");
    }
    engram::analyzer::analyze(dir.path()).expect("analyze");
    sync_knowledge_graph(dir.path(), true).expect("sync_knowledge_graph");
    dir
}

fn run_engram_json(repo: &Path, args: &[&str]) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_engram"))
        .arg("-C")
        .arg(repo)
        .arg("--json")
        .args(args)
        .output()
        .expect("run engram CLI");
    assert!(
        out.status.success(),
        "CLI `{args:?}` failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("parse CLI JSON")
}

#[test]
fn test_r11_6_typescript_ambiguity_variants_and_method_precedence() {
    let ws = setup_repo(
        "r11_6_ts_ambig",
        &[
            // Unrelated modules sharing `validate`
            (
                "src/auth/validator.ts",
                "export function validate(token: string) { return token.length > 0; }\n",
            ),
            (
                "src/auth/handler.ts",
                "import { validate } from './validator.js';\nexport function checkAuth(t: string) { return validate(t); }\n",
            ),
            (
                "src/billing/validator.ts",
                "export function validate(amount: number) { return amount > 0; }\n",
            ),
            (
                "src/billing/charge.ts",
                "import { validate } from './validator.js';\nexport function chargeCard(n: number) { return validate(n); }\n",
            ),
            // Zod v3 vs v4 errors/object
            (
                "packages/zod/src/v3/ZodError.ts",
                "export class ZodError { constructor(public issues: string[]) {} }\n",
            ),
            (
                "packages/zod/src/v3/types.ts",
                "import { ZodError } from './ZodError.js';\nexport class ZodObject {}\nexport function makeV3Err() { return new ZodError([]); }\n",
            ),
            (
                "packages/zod/src/v4/classic/errors.ts",
                "export class ZodError { constructor(public issues: unknown[]) {} }\n",
            ),
            (
                "packages/zod/src/v4/classic/schemas.ts",
                "import { ZodError } from './errors.js';\nexport class ZodObject {\n  toJSONSchema() { return {}; }\n}\nexport function makeV4Err() { return new ZodError([]); }\n",
            ),
            // v4 classic vs mini coerce.string
            (
                "packages/zod/src/v4/classic/coerce.ts",
                "export function string() { return 'classic'; }\n",
            ),
            (
                "packages/zod/src/v4/classic/tests/coerce.test.ts",
                "import * as coerce from '../coerce.js';\nexport function testClassicCoerce() { return coerce.string(); }\n",
            ),
            (
                "packages/zod/src/v4/mini/coerce.ts",
                "export function string() { return 'mini'; }\n",
            ),
            (
                "packages/zod/src/v4/mini/tests/coerce.test.ts",
                "import * as coerce from '../coerce.js';\nexport function testMiniCoerce() { return coerce.string(); }\n",
            ),
            // Bare top-level function vs method (`toJSONSchema`) & unique symbol (`uniqueDigest`)
            (
                "packages/zod/src/v4/core/json-schema-processors.ts",
                "export function toJSONSchema(schema: unknown) { return schema; }\n",
            ),
            (
                "packages/zod/src/v4/core/to-json-schema.ts",
                "import { toJSONSchema } from './json-schema-processors.js';\nexport function uniqueDigest() { return toJSONSchema({}); }\n",
            ),
        ],
    );

    let kg_conn = open_graph_db(ws.path()).expect("open_graph_db");
    let idx = KnowledgeGraphIndex::load_from_db(&kg_conn).expect("load_from_db");
    let sconn = db(ws.path()).expect("db");

    // 1. Unrelated modules colliding on `validate`
    let unq_val = idx.impact("validate", 2);
    assert!(unq_val.ambiguous);
    assert_eq!(
        unq_val.ambiguous_candidates,
        vec![
            "src/auth/validator.ts::validate",
            "src/billing/validator.ts::validate"
        ]
    );
    assert!(unq_val.affected_files.is_empty());

    // 2. v3 vs v4 collisions (`ZodError`, `ZodObject`)
    let unq_err = idx.impact("ZodError", 2);
    assert!(unq_err.ambiguous);
    assert_eq!(
        unq_err.ambiguous_candidates,
        vec![
            "packages/zod/src/v3/ZodError.ts::ZodError",
            "packages/zod/src/v4/classic/errors.ts::ZodError"
        ]
    );
    let unq_obj = idx.impact("ZodObject", 2);
    assert!(unq_obj.ambiguous);
    assert_eq!(
        unq_obj.ambiguous_candidates,
        vec![
            "packages/zod/src/v3/types.ts::ZodObject",
            "packages/zod/src/v4/classic/schemas.ts::ZodObject"
        ]
    );

    // 3. v4 classic vs mini collision (`coerce.string`)
    let unq_coerce = idx.impact("coerce.string", 2);
    assert!(unq_coerce.ambiguous);
    assert_eq!(
        unq_coerce.ambiguous_candidates,
        vec![
            "packages/zod/src/v4/classic/coerce.ts::string",
            "packages/zod/src/v4/mini/coerce.ts::string"
        ]
    );

    // 4. Unique symbol resolves without scope
    let unq_digest = idx.impact("uniqueDigest", 2);
    assert!(!unq_digest.ambiguous);
    assert!(unq_digest.ambiguous_candidates.is_empty());
    let cone_digest = compute_impact_cone(&sconn, ws.path(), "uniqueDigest", 2)
        .expect("unique symbol resolves without scope");
    assert_eq!(
        cone_digest.target_file.as_deref(),
        Some("packages/zod/src/v4/core/to-json-schema.ts")
    );

    // 5. Bare top-level function sharing name with class method resolves cleanly
    let bare_to_json = idx.impact("toJSONSchema", 2);
    assert!(!bare_to_json.ambiguous);
    assert!(
        bare_to_json
            .affected_files
            .contains(&"packages/zod/src/v4/core/to-json-schema.ts".to_string())
    );
    let cone_to_json = compute_impact_cone(&sconn, ws.path(), "toJSONSchema", 2)
        .expect("bare top-level function resolves over method");
    assert_eq!(
        cone_to_json.target_file.as_deref(),
        Some("packages/zod/src/v4/core/json-schema-processors.ts")
    );

    // 6. Qualified query also resolves intended top-level function
    let qual_to_json = idx.impact(
        "packages/zod/src/v4/core/json-schema-processors.ts::toJSONSchema",
        2,
    );
    assert!(!qual_to_json.ambiguous);
    assert!(
        qual_to_json
            .affected_files
            .contains(&"packages/zod/src/v4/core/to-json-schema.ts".to_string())
    );
}

#[test]
fn test_r11_6_scoped_resolution_parity_wrong_scope_and_determinism() {
    let ws = setup_repo(
        "r11_6_scoped_parity",
        &[
            (
                "packages/zod/src/v3/ZodError.ts",
                "export class ZodError {}\n",
            ),
            (
                "packages/zod/src/v3/types.ts",
                "import { ZodError } from './ZodError.js';\nexport function v3Err() { return new ZodError(); }\n",
            ),
            (
                "packages/zod/src/v3/unrelated.ts",
                "export function helperOnly() { return 1; }\n",
            ),
            (
                "packages/zod/src/v4/classic/errors.ts",
                "export class ZodError {}\n",
            ),
            (
                "packages/zod/src/v4/classic/parse.ts",
                "import { ZodError } from './errors.js';\nexport function v4Err() { return new ZodError(); }\n",
            ),
            (
                "packages/zod/src/v4/classic/coerce.ts",
                "export function string() { return 'c'; }\n",
            ),
            (
                "packages/zod/src/v4/classic/tests/coerce.test.ts",
                "import * as coerce from '../coerce.js';\nexport function tClassic() { return coerce.string(); }\n",
            ),
            (
                "packages/zod/src/v4/mini/coerce.ts",
                "export function string() { return 'm'; }\n",
            ),
            (
                "packages/zod/src/v4/mini/tests/coerce.test.ts",
                "import * as coerce from '../coerce.js';\nexport function tMini() { return coerce.string(); }\n",
            ),
            // Multi-module call_path reachability setup
            (
                "src/entry/main.ts",
                "import { leafFn } from '../mod_a/leaf.js';\nexport function entryMain() { return leafFn(); }\n",
            ),
            (
                "src/mod_a/leaf.ts",
                "export function leafFn() { return 1; }\n",
            ),
            (
                "src/mod_b/leaf.ts",
                "export function leafFn() { return 2; }\n",
            ),
        ],
    );

    let kg_conn = open_graph_db(ws.path()).expect("open_graph_db");
    let idx = KnowledgeGraphIndex::load_from_db(&kg_conn).expect("load_from_db");

    // Equivalence: CLI `--file` == library `path::Symbol` == `variant/module.Symbol`
    let cli_err = run_engram_json(
        ws.path(),
        &[
            "graph",
            "impact",
            "ZodError",
            "--file",
            "packages/zod/src/v3/ZodError.ts",
        ],
    );
    let lib_err = idx.impact("packages/zod/src/v3/ZodError.ts::ZodError", 2);
    assert!(!cli_err["ambiguous"].as_bool().unwrap_or(false));
    assert!(!lib_err.ambiguous);
    assert_eq!(
        cli_err["affected_files"].as_array().unwrap(),
        &lib_err
            .affected_files
            .iter()
            .map(|s| json!(s))
            .collect::<Vec<_>>()
    );
    assert!(
        !lib_err.affected_files.iter().any(|p| p.contains("/v4/")),
        "v3 scope leaked v4 files: {:?}",
        lib_err.affected_files
    );

    let cli_coerce = run_engram_json(
        ws.path(),
        &[
            "graph",
            "impact",
            "coerce.string",
            "--file",
            "packages/zod/src/v4/classic/coerce.ts",
        ],
    );
    let lib_coerce_path = idx.impact("packages/zod/src/v4/classic/coerce.ts::coerce.string", 2);
    let lib_coerce_var = idx.impact("v4/classic/coerce.string", 2);
    assert_eq!(
        cli_coerce["exercised_tests"].as_array().unwrap(),
        &vec![json!("packages/zod/src/v4/classic/tests/coerce.test.ts")]
    );
    assert_eq!(
        lib_coerce_path.exercised_tests,
        lib_coerce_var.exercised_tests
    );
    assert!(
        !lib_coerce_var
            .affected_files
            .iter()
            .any(|p| p.contains("/mini/"))
    );

    // Wrong scope must never silently fall back to another module
    let wrong_lib = idx.impact_with_scope("ZodError", Some("packages/zod/src/v3/unrelated.ts"), 2);
    assert!(wrong_lib.affected_files.is_empty());
    assert!(!wrong_lib.ambiguous);
    let wrong_cli = run_engram_json(
        ws.path(),
        &[
            "graph",
            "impact",
            "ZodError",
            "--file",
            "packages/zod/src/v3/unrelated.ts",
        ],
    );
    assert!(wrong_cli["affected_files"].as_array().unwrap().is_empty());

    let wrong_missing_file =
        idx.impact_with_scope("ZodError", Some("packages/zod/src/v3/missing.ts"), 2);
    assert!(wrong_missing_file.affected_files.is_empty());

    // Determinism across repeated ambiguous queries
    let first = idx.impact("ZodError", 2);
    let second = idx.impact("ZodError", 2);
    assert_eq!(first.ambiguous_candidates, second.ambiguous_candidates);

    // Multi-module `call_path` reachability remains functional
    let cp = idx
        .call_path("entryMain", "leafFn", 3)
        .expect("call_path must reach connected leafFn across modules");
    assert!(
        cp.last().is_some_and(|id| id.contains("src/mod_a/leaf.ts")),
        "expected path to reach mod_a/leaf.ts, got {:?}",
        cp
    );
}

#[test]
fn test_r11_6_mcp_agent_ambiguity_and_qualified_retry_workflow() {
    let ws = setup_repo(
        "r11_6_mcp_workflow",
        &[
            (
                "packages/zod/src/v3/ZodError.ts",
                "export class ZodError { constructor(public code: string) {} }\n",
            ),
            (
                "packages/zod/src/v3/types.ts",
                "import { ZodError } from './ZodError.js';\nexport function throwV3() { throw new ZodError('v3'); }\n",
            ),
            (
                "packages/zod/src/v3/unrelated.ts",
                "export function noopV3() { return 0; }\n",
            ),
            (
                "packages/zod/src/v4/classic/errors.ts",
                "export class ZodError { constructor(public code: string) {} }\n",
            ),
            (
                "packages/zod/src/v4/classic/parse.ts",
                "import { ZodError } from './errors.js';\nexport function throwV4() { throw new ZodError('v4'); }\n",
            ),
            (
                "packages/zod/src/v4/classic/coerce.ts",
                "export function string() { return 'classic'; }\n",
            ),
            (
                "packages/zod/src/v4/classic/tests/coerce.test.ts",
                "import * as coerce from '../coerce.js';\nexport function runClassic() { return coerce.string(); }\n",
            ),
            (
                "packages/zod/src/v4/mini/coerce.ts",
                "export function string() { return 'mini'; }\n",
            ),
            (
                "packages/zod/src/v4/mini/tests/coerce.test.ts",
                "import * as coerce from '../coerce.js';\nexport function runMini() { return coerce.string(); }\n",
            ),
            (
                "packages/zod/src/v4/core/registries.ts",
                "export class Registry {}\nexport const globalRegistry = new Registry();\n",
            ),
            (
                "packages/zod/src/v4/classic/from-json-schema.ts",
                "import { globalRegistry } from '../core/registries.js';\nexport function fromSchema(r?: unknown) { return r ?? globalRegistry; }\n",
            ),
        ],
    );

    let mut child = Command::new(env!("CARGO_BIN_EXE_engram"))
        .arg("-C")
        .arg(ws.path())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn engram mcp");

    let mut stdin = child.stdin.take().expect("stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("stdout"));

    let mut send = |req: Value| -> Value {
        writeln!(stdin, "{}", serde_json::to_string(&req).unwrap()).unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };

    // Initialize + inspect tools/list schema
    let _ = send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}));
    let tools_resp = send(json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}));
    let tools = tools_resp["result"]["tools"].as_array().unwrap();
    let inspect_tool = tools
        .iter()
        .find(|t| t["name"] == "engram_inspect_symbol")
        .expect("engram_inspect_symbol present");
    // R11.7 MCP parity check: `file` IS exposed on engram_inspect_symbol inputSchema properties
    assert_eq!(
        inspect_tool["inputSchema"]["properties"]["file"]["type"],
        json!("string"),
        "MCP schema must expose optional `file` parameter"
    );

    // Step 1: Agent requests unqualified ambiguous symbol `ZodError`
    let step1 = send(json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": { "name": "engram_inspect_symbol", "arguments": { "target": "ZodError" } }
    }));
    assert_eq!(step1["result"]["isError"], json!(true));
    let step1_msg = step1["result"]["content"][0]["text"].as_str().unwrap();
    assert!(step1_msg.contains("packages/zod/src/v3/ZodError.ts::ZodError"));
    assert!(step1_msg.contains("packages/zod/src/v4/classic/errors.ts::ZodError"));

    // Step 2-4: Agent extracts candidate and retries with qualified `path::Symbol`
    let step4 = send(json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": {
            "name": "engram_inspect_symbol",
            "arguments": { "target": "packages/zod/src/v3/ZodError.ts::ZodError" }
        }
    }));
    assert_eq!(step4["result"]["isError"], json!(false));
    let step4_body: Value =
        serde_json::from_str(step4["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        step4_body["target_file"],
        json!("packages/zod/src/v3/ZodError.ts")
    );
    let mut affected: Vec<&str> = Vec::new();
    for key in [
        "caller_entities",
        "implementation_entities",
        "import_dependent_entities",
        "test_entities",
    ] {
        if let Some(arr) = step4_body["impact_cone"][key].as_array() {
            affected.extend(arr.iter().filter_map(|e| e["path"].as_str()));
        }
    }
    assert!(
        affected.contains(&"packages/zod/src/v3/types.ts"),
        "expected v3/types.ts in impact_cone: {:?}",
        step4_body["impact_cone"]
    );
    // R11.7 isolation check: scoped v3 ZodError must keep both caller_entities and import_dependent_entities free of /v4/ leaks.
    let caller_paths: Vec<&str> = step4_body["impact_cone"]["caller_entities"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["path"].as_str())
        .collect();
    assert!(!caller_paths.iter().any(|p| p.contains("/v4/")));
    assert!(
        !step4_body["impact_cone"]["import_dependent_entities"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["path"].as_str())
            .any(|p| p.contains("/v4/") || p.contains("/mini/")),
        "R11.7 scoped v3 ZodError must not leak /v4/ or /mini/ paths into import_dependent_entities: {:?}",
        step4_body["impact_cone"]["import_dependent_entities"]
    );

    // Also verify dotted `variant/module.Symbol` works end-to-end in MCP retry
    let step5_amb = send(json!({
        "jsonrpc": "2.0",
        "id": 5,
        "method": "tools/call",
        "params": { "name": "engram_inspect_symbol", "arguments": { "target": "coerce.string" } }
    }));
    assert_eq!(step5_amb["result"]["isError"], json!(true));
    let step5_retry = send(json!({
        "jsonrpc": "2.0",
        "id": 6,
        "method": "tools/call",
        "params": { "name": "engram_inspect_symbol", "arguments": { "target": "v4/classic/coerce.string" } }
    }));
    assert_eq!(step5_retry["result"]["isError"], json!(false));
    let step5_body: Value = serde_json::from_str(
        step5_retry["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        step5_body["target_file"],
        json!("packages/zod/src/v4/classic/coerce.ts")
    );

    // Constant inspection over MCP works seamlessly
    let step6_const = send(json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "tools/call",
        "params": { "name": "engram_inspect_symbol", "arguments": { "target": "globalRegistry" } }
    }));
    assert_eq!(step6_const["result"]["isError"], json!(false));
    let step6_body: Value = serde_json::from_str(
        step6_const["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    let mut const_affected: Vec<&str> = Vec::new();
    for key in ["caller_entities", "import_dependent_entities"] {
        if let Some(arr) = step6_body["impact_cone"][key].as_array() {
            const_affected.extend(arr.iter().filter_map(|e| e["path"].as_str()));
        }
    }
    assert!(
        const_affected.contains(&"packages/zod/src/v4/classic/from-json-schema.ts"),
        "expected from-json-schema.ts in globalRegistry impact_cone: {:?}",
        step6_body["impact_cone"]
    );

    // R11.7 parity: `engram_get_impact` detects symbol collisions on bare `ZodError` cleanly
    let gap_impact = send(json!({
        "jsonrpc": "2.0",
        "id": 8,
        "method": "tools/call",
        "params": { "name": "engram_get_impact", "arguments": { "target": "ZodError" } }
    }));
    assert_eq!(gap_impact["result"]["isError"], json!(false));
    let gap_body: Value =
        serde_json::from_str(gap_impact["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(gap_body["ambiguous"], json!(true));
    assert!(
        gap_body["ambiguous_candidates"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .any(|c| c == "packages/zod/src/v3/ZodError.ts::ZodError"),
        "expected v3 candidate in engram_get_impact ambiguity output: {:?}",
        gap_body
    );
    assert!(
        gap_body["reverse_dependencies"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    drop(stdin);
    let _ = child.wait();
}

#[test]
fn test_r11_6_cross_language_regression_protection() {
    // 1. Python alias resolution
    let py_ws = setup_repo(
        "r11_6_py_alias",
        &[
            ("pkg/mod_a.py", "def compute(x):\n    return x + 1\n"),
            ("pkg/mod_b.py", "def compute(x):\n    return x * 2\n"),
            (
                "pkg/__init__.py",
                "from .mod_a import compute as public_compute\n",
            ),
            (
                "app.py",
                "from pkg import public_compute as run_op\ndef run(v):\n    return run_op(v)\n",
            ),
        ],
    );
    let py_conn = open_graph_db(py_ws.path()).expect("py kg");
    let py_idx = KnowledgeGraphIndex::load_from_db(&py_conn).expect("py idx");
    let py_imp = py_idx.impact("pkg/mod_a.py::compute", 2);
    assert!(
        py_imp.affected_files.contains(&"app.py".to_string()),
        "Python alias caller app.py expected: {:?}",
        py_imp.affected_files
    );

    // 2. Go callback argument resolution
    let go_ws = setup_repo(
        "r11_6_go_cb",
        &[
            ("go.mod", "module example.com/app\n\ngo 1.22\n"),
            (
                "pkg/cmd.go",
                "package pkg\nfunc HandleRun() {}\nfunc Register(fn func()) { fn() }\nfunc Init() { Register(HandleRun) }\n",
            ),
        ],
    );
    let go_conn = open_graph_db(go_ws.path()).expect("go kg");
    let go_idx = KnowledgeGraphIndex::load_from_db(&go_conn).expect("go idx");
    let go_imp = go_idx.impact("pkg/cmd.go::HandleRun", 2);
    assert!(
        go_imp.affected_symbols.iter().any(|s| s == "Init"),
        "Go callback caller Init expected: {:?}",
        go_imp.affected_symbols
    );

    // 3. JavaScript CommonJS resolution
    let js_ws = setup_repo(
        "r11_6_js_cjs",
        &[
            (
                "lib/render.js",
                "exports.renderView = function renderView(name) { return name; };\n",
            ),
            (
                "lib/app.js",
                "var render = require('./render');\nexports.handle = function handle() { return render.renderView('home'); };\n",
            ),
        ],
    );
    let js_conn = open_graph_db(js_ws.path()).expect("js kg");
    let js_idx = KnowledgeGraphIndex::load_from_db(&js_conn).expect("js idx");
    let js_imp = js_idx.impact("lib/render.js::renderView", 2);
    assert!(
        js_imp.affected_files.contains(&"lib/app.js".to_string()),
        "JS CommonJS caller lib/app.js expected: {:?}",
        js_imp.affected_files
    );
}
