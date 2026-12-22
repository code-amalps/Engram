use engram::impact::{compute_impact_cone, compute_impact_cone_scoped};
use engram::knowledge_graph::sync_knowledge_graph;
use engram::mcp::{all_tools_definitions, mcp_call};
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

fn zod_fixture_files() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "package.json",
            r#"{ "name": "zod-r11-7-fixture", "version": "4.0.0" }"#,
        ),
        (
            "packages/zod/src/v3/ZodError.ts",
            r#"export type ZodIssue = { message: string };
export class ZodError extends Error {
    issues: ZodIssue[] = [];
    constructor(issues: ZodIssue[]) {
        super("ZodError");
        this.issues = issues;
    }
}
"#,
        ),
        (
            "packages/zod/src/v3/errors.ts",
            r#"import { ZodError, type ZodIssue } from "./ZodError.js";
export function makeV3Error(issues: ZodIssue[]): ZodError {
    return new ZodError(issues);
}
"#,
        ),
        (
            "packages/zod/src/v3/helpers/partialUtil.ts",
            r#"import type { ZodObject } from "../types.js";
export function deepPartialify(schema: ZodObject): ZodObject {
    return schema;
}
"#,
        ),
        (
            "packages/zod/src/v3/types.ts",
            r#"import { ZodError } from "./ZodError.js";

export function unrelatedOwnKeys(obj: object) {
    return Object.keys(obj);
}

export function unrelatedHelperWithBareSymbols() {
    const Mask = 1;
    const Items = [Mask];
    const Shape = { Value: Items };
    return Promise.resolve(Shape).then((x) => x);
}

export class ZodObject {
    readonly _type = "object";
    parseError() {
        return new ZodError([]);
    }
}
"#,
        ),
        (
            "packages/zod/src/v3/tests/error.test.ts",
            r#"import { ZodError } from "../ZodError.js";
export function testV3ZodError() {
    const err = new ZodError([{ message: "bad" }]);
    return err.issues.length;
}
"#,
        ),
        (
            "packages/zod/src/v3/tests/promise.test.ts",
            r#"export const PromiseHarness = {
    then(cb: () => void) {
        cb();
    }
};
"#,
        ),
        (
            "packages/zod/src/v4/core/registries.ts",
            r#"export class $ZodRegistry<T = unknown> {
    get(_k: unknown): T | undefined {
        return undefined;
    }
}
export const globalRegistry = new $ZodRegistry();
"#,
        ),
        (
            "packages/zod/src/v4/core/util.ts",
            r#"export type Mask<T> = { [K in keyof T]?: true };
export function cloneMask<T>(m: Mask<T>): Mask<T> {
    return { ...m };
}
"#,
        ),
        (
            "packages/zod/src/v4/core/json_processors.ts",
            r#"export function toJSONSchema(input: unknown) {
    return { schema: input };
}
"#,
        ),
        (
            "packages/zod/src/v4/classic/errors.ts",
            r#"export class ZodError extends Error {
    readonly version = 4;
    constructor(msg: string) {
        super(msg);
    }
}
"#,
        ),
        (
            "packages/zod/src/v4/classic/parse.ts",
            r#"import { ZodError } from "./errors.js";
export function parseClassic(val: unknown): ZodError | null {
    if (!val) {
        return new ZodError("invalid");
    }
    return null;
}
"#,
        ),
        (
            "packages/zod/src/v4/classic/schemas.ts",
            r#"import { toJSONSchema } from "../core/json_processors.js";
export class ZodObject {
    kind = "v4-classic-object";
    toJSONSchema() {
        return toJSONSchema(this);
    }
    async checkAsync() {
        return Promise.resolve(1).then((n) => n + 1);
    }
}
export function createStr() {
    return new ZodObject();
}
export function createBig() {
    return { big: true };
}
"#,
        ),
        (
            "packages/zod/src/v4/classic/coerce.ts",
            r#"import * as schemas from "./schemas.js";
export function string() {
    return schemas.createStr();
}
export function bigint() {
    return schemas.createBig();
}
"#,
        ),
        (
            "packages/zod/src/v4/classic/index.ts",
            r#"export * as coerce from "./coerce.js";
export * from "./schemas.js";
"#,
        ),
        (
            "packages/zod/src/v4/classic/from-json-schema.ts",
            r#"import { globalRegistry } from "../core/registries.js";
export function fromJsonSchema(r?: unknown) {
    return r ?? globalRegistry;
}
"#,
        ),
        (
            "packages/zod/src/v4/classic/tests/error-utils.test.ts",
            r#"import { ZodError } from "../errors.js";
export function testV4ErrorUtils() {
    return new ZodError("v4");
}
"#,
        ),
        (
            "packages/zod/src/v4/classic/tests/coerce.test.ts",
            r#"import * as z from "../index.js";
export function testClassicCoerceString() {
    return z.coerce.string();
}
"#,
        ),
        (
            "packages/zod/src/v4/classic/tests/assignability.test.ts",
            r#"export type Items<T> = T[];
export function isolatedSoloSymbol() {
    return "solo";
}
"#,
        ),
        (
            "packages/zod/src/v4/mini/coerce.ts",
            r#"export function string() {
    return "mini-coerce";
}
"#,
        ),
        (
            "packages/zod/src/v4/mini/tests/coerce.test.ts",
            r#"import * as coerce from "../coerce.js";
export function testMiniCoerceString() {
    return coerce.string();
}
"#,
        ),
    ]
}

fn parse_mcp_body(resp: &Value) -> Value {
    assert_eq!(
        resp["isError"],
        json!(false),
        "Unexpected MCP error response: {resp}"
    );
    let txt = resp["content"][0]["text"]
        .as_str()
        .expect("MCP content[0].text string");
    serde_json::from_str(txt).expect("parse MCP JSON body")
}

fn collect_impact_cone_affected_paths(cone_json: &Value) -> Vec<String> {
    let mut paths = Vec::new();
    for key in [
        "caller_entities",
        "implementation_entities",
        "import_dependent_entities",
        "test_entities",
        "configuration_entities",
    ] {
        if let Some(arr) = cone_json[key].as_array() {
            for e in arr {
                if let Some(p) = e["path"].as_str() {
                    paths.push(p.replace('\\', "/"));
                }
            }
        }
    }
    paths
}

#[test]
fn test_r11_7_scoped_impact_isolation_zod_multi_variant() {
    let ws = setup_repo("r11_7_zod_isolation", &zod_fixture_files());
    let conn = db(ws.path()).expect("db");

    // LCASE-1 & LCASE-4 & LCASE-6: Scoped ZodError (v3) retains v3 refs & tests, ZERO /v4/ or /mini/ leaks.
    let v3_err_cone = compute_impact_cone(
        &conn,
        ws.path(),
        "packages/zod/src/v3/ZodError.ts::ZodError",
        2,
    )
    .expect("scoped v3 ZodError impact cone");
    assert_eq!(
        v3_err_cone.target_file.as_deref(),
        Some("packages/zod/src/v3/ZodError.ts")
    );
    let v3_err_paths: Vec<String> = v3_err_cone
        .all_affected_paths()
        .into_iter()
        .map(|p| p.replace('\\', "/"))
        .collect();
    assert!(
        v3_err_paths
            .iter()
            .any(|p| p == "packages/zod/src/v3/errors.ts"),
        "Must retain legitimate v3/errors.ts importer/caller: {:?}",
        v3_err_paths
    );
    assert!(
        v3_err_paths
            .iter()
            .any(|p| p == "packages/zod/src/v3/types.ts"),
        "Must retain legitimate v3/types.ts importer/caller: {:?}",
        v3_err_paths
    );
    assert!(
        v3_err_paths
            .iter()
            .any(|p| p == "packages/zod/src/v3/tests/error.test.ts"),
        "Must retain legitimate v3/tests/error.test.ts: {:?}",
        v3_err_paths
    );
    assert!(
        !v3_err_paths
            .iter()
            .any(|p| p.contains("/v4/") || p.contains("/mini/")),
        "Scoped v3 ZodError must NOT leak any /v4/ or /mini/ paths: {:?}",
        v3_err_paths
    );

    // Same isolation when resolved via separate file_scope argument
    let v3_err_scoped = compute_impact_cone_scoped(
        &conn,
        ws.path(),
        "ZodError",
        Some("packages/zod/src/v3/ZodError.ts"),
        2,
    )
    .expect("compute_impact_cone_scoped for ZodError + file_scope");
    let v3_err_scoped_paths: Vec<String> = v3_err_scoped
        .all_affected_paths()
        .into_iter()
        .map(|p| p.replace('\\', "/"))
        .collect();
    assert!(
        !v3_err_scoped_paths
            .iter()
            .any(|p| p.contains("/v4/") || p.contains("/mini/")),
        "file_scope ZodError must NOT leak /v4/ or /mini/: {:?}",
        v3_err_scoped_paths
    );
    assert_eq!(v3_err_scoped_paths, v3_err_paths);

    // LCASE-2: Scoped v4/classic/coerce.ts::coerce.string must NOT leak v3/tests/promise.test.ts or /mini/.
    let coerce_cone = compute_impact_cone(
        &conn,
        ws.path(),
        "packages/zod/src/v4/classic/coerce.ts::coerce.string",
        2,
    )
    .expect("scoped classic coerce.string");
    let coerce_paths: Vec<String> = coerce_cone
        .all_affected_paths()
        .into_iter()
        .map(|p| p.replace('\\', "/"))
        .collect();
    assert!(
        coerce_paths
            .iter()
            .any(|p| p == "packages/zod/src/v4/classic/tests/coerce.test.ts"
                || p == "packages/zod/src/v4/classic/index.ts"),
        "Must retain barrel classic consumer/test: {:?}",
        coerce_paths
    );
    assert!(
        !coerce_paths
            .iter()
            .any(|p| p.contains("/v3/") || p.contains("/mini/")),
        "Scoped classic coerce.string must NOT leak /v3/ or /mini/: {:?}",
        coerce_paths
    );

    // LCASE-3: Scoped v3/types.ts::ZodObject retains partialUtil and must NOT leak v4/mini modules or tests.
    let zod_obj_cone = compute_impact_cone(
        &conn,
        ws.path(),
        "packages/zod/src/v3/types.ts::ZodObject",
        2,
    )
    .expect("scoped v3 ZodObject");
    let zod_obj_paths: Vec<String> = zod_obj_cone
        .all_affected_paths()
        .into_iter()
        .map(|p| p.replace('\\', "/"))
        .collect();
    assert!(
        zod_obj_paths
            .iter()
            .any(|p| p == "packages/zod/src/v3/helpers/partialUtil.ts"),
        "Must retain legitimate v3/helpers/partialUtil.ts: {:?}",
        zod_obj_paths
    );
    assert!(
        !zod_obj_paths
            .iter()
            .any(|p| p.contains("/v4/") || p.contains("/mini/")),
        "Scoped v3 ZodObject must NOT leak /v4/ or /mini/: {:?}",
        zod_obj_paths
    );

    // LCASE-5: Nonexistent symbol in existing file MUST error cleanly (no file-level fallback).
    let missing_qual = compute_impact_cone(
        &conn,
        ws.path(),
        "packages/zod/src/v3/ZodError.ts::NonExistentSymbol",
        2,
    );
    assert!(
        missing_qual.is_err(),
        "Missing symbol with existing file qualifier must fail cleanly instead of file fallback"
    );
    let missing_scoped = compute_impact_cone_scoped(
        &conn,
        ws.path(),
        "NonExistentSymbol",
        Some("packages/zod/src/v3/ZodError.ts"),
        2,
    );
    assert!(
        missing_scoped.is_err(),
        "Missing symbol with explicit file_scope must fail cleanly"
    );
    let mismatched_scope = compute_impact_cone_scoped(
        &conn,
        ws.path(),
        "packages/zod/src/v4/classic/errors.ts::ZodError",
        Some("packages/zod/src/v3/ZodError.ts"),
        2,
    );
    assert!(
        mismatched_scope.is_err(),
        "Conflicting embedded path and explicit file_scope must fail cleanly"
    );

    // Plain file-level target continues to work cleanly without /v4/ leakage
    let plain_file_cone =
        compute_impact_cone(&conn, ws.path(), "packages/zod/src/v3/ZodError.ts", 2)
            .expect("Plain existing file target must continue to resolve cleanly");
    assert_eq!(
        plain_file_cone.target_file.as_deref(),
        Some("packages/zod/src/v3/ZodError.ts")
    );
    let plain_file_paths: Vec<String> = plain_file_cone
        .all_affected_paths()
        .into_iter()
        .map(|p| p.replace('\\', "/"))
        .collect();
    assert!(
        !plain_file_paths
            .iter()
            .any(|p| p.contains("/v4/") || p.contains("/mini/")),
        "Plain v3/ZodError.ts file query must NOT leak /v4/ or /mini/: {:?}",
        plain_file_paths
    );

    // Method vs top-level function precedence (`toJSONSchema`) and constant refs (`globalRegistry`) preserved
    let to_json = compute_impact_cone(&conn, ws.path(), "toJSONSchema", 2)
        .expect("Bare toJSONSchema resolves top-level function");
    assert_eq!(
        to_json.target_file.as_deref(),
        Some("packages/zod/src/v4/core/json_processors.ts")
    );
    let greg = compute_impact_cone(&conn, ws.path(), "globalRegistry", 2)
        .expect("globalRegistry constant resolves");
    assert!(
        greg.all_affected_paths()
            .iter()
            .any(|p| p.replace('\\', "/") == "packages/zod/src/v4/classic/from-json-schema.ts"),
        "globalRegistry must retain from-json-schema.ts reference"
    );
}

#[test]
fn test_r11_7_mcp_parity_inspect_symbol_and_get_impact() {
    let ws = setup_repo("r11_7_mcp_parity", &zod_fixture_files());

    // Verify all_tools_definitions exposes optional `file` on BOTH engram_inspect_symbol and engram_get_impact
    let all_defs = all_tools_definitions();
    let all_arr = all_defs.as_array().expect("all_tools array");
    for tool_name in ["engram_inspect_symbol", "engram_get_impact"] {
        let tool = all_arr
            .iter()
            .find(|t| t["name"] == tool_name)
            .unwrap_or_else(|| panic!("{tool_name} must exist in all_tools_definitions"));
        assert_eq!(
            tool["inputSchema"]["properties"]["file"]["type"],
            json!("string"),
            "{tool_name} inputSchema must expose optional `file` property"
        );
    }

    // Spawn live MCP stdio server and verify tools/list + parity across both tools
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

    let _ = send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}));
    let tools_resp = send(json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}));
    let tools = tools_resp["result"]["tools"].as_array().unwrap();
    let inspect_schema = tools
        .iter()
        .find(|t| t["name"] == "engram_inspect_symbol")
        .expect("engram_inspect_symbol in tools/list");
    assert_eq!(
        inspect_schema["inputSchema"]["properties"]["file"]["type"],
        json!("string"),
        "tools/list engram_inspect_symbol must expose optional `file`"
    );

    // 1. Ambiguous bare ZodError in engram_inspect_symbol -> isError=true with deterministic sorted candidates
    let ins_amb = send(json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": { "name": "engram_inspect_symbol", "arguments": { "target": "ZodError" } }
    }));
    assert_eq!(ins_amb["result"]["isError"], json!(true));
    let ins_amb_txt = ins_amb["result"]["content"][0]["text"].as_str().unwrap();
    assert!(ins_amb_txt.contains("packages/zod/src/v3/ZodError.ts::ZodError"));
    assert!(ins_amb_txt.contains("packages/zod/src/v4/classic/errors.ts::ZodError"));

    // 2. Ambiguous bare ZodError in engram_get_impact -> ambiguous=true + matches/ambiguous_candidates + empty rev deps
    let imp_amb = send(json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": { "name": "engram_get_impact", "arguments": { "target": "ZodError" } }
    }));
    assert_eq!(imp_amb["result"]["isError"], json!(false));
    let imp_amb_body: Value =
        serde_json::from_str(imp_amb["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(imp_amb_body["ambiguous"], json!(true));
    assert_eq!(
        imp_amb_body["ambiguous_candidates"],
        json!([
            "packages/zod/src/v3/ZodError.ts::ZodError",
            "packages/zod/src/v4/classic/errors.ts::ZodError"
        ])
    );
    assert_eq!(
        imp_amb_body["matches"],
        imp_amb_body["ambiguous_candidates"]
    );
    assert!(
        imp_amb_body["reverse_dependencies"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // 3. Disambiguate ZodError via separate `file` param in BOTH engram_inspect_symbol and engram_get_impact
    let ins_v3 = send(json!({
        "jsonrpc": "2.0",
        "id": 5,
        "method": "tools/call",
        "params": {
            "name": "engram_inspect_symbol",
            "arguments": {
                "target": "ZodError",
                "file": "packages/zod/src/v3/ZodError.ts"
            }
        }
    }));
    assert_eq!(ins_v3["result"]["isError"], json!(false));
    let ins_v3_body: Value =
        serde_json::from_str(ins_v3["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        ins_v3_body["target_file"],
        json!("packages/zod/src/v3/ZodError.ts")
    );
    let ins_v3_paths = collect_impact_cone_affected_paths(&ins_v3_body["impact_cone"]);
    assert!(
        ins_v3_paths
            .iter()
            .any(|p| p == "packages/zod/src/v3/errors.ts"),
        "scoped inspect_symbol must preserve v3/errors.ts: {:?}",
        ins_v3_paths
    );
    assert!(
        !ins_v3_paths
            .iter()
            .any(|p| p.contains("/v4/") || p.contains("/mini/")),
        "scoped inspect_symbol must NOT leak /v4/ or /mini/: {:?}",
        ins_v3_paths
    );

    let imp_v3 = send(json!({
        "jsonrpc": "2.0",
        "id": 6,
        "method": "tools/call",
        "params": {
            "name": "engram_get_impact",
            "arguments": {
                "target": "ZodError",
                "file": "packages/zod/src/v3/ZodError.ts"
            }
        }
    }));
    assert_eq!(imp_v3["result"]["isError"], json!(false));
    let imp_v3_body: Value =
        serde_json::from_str(imp_v3["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(imp_v3_body["ambiguous"].is_null());
    assert_eq!(
        imp_v3_body["resolved_target"],
        json!("packages/zod/src/v3/ZodError.ts::ZodError")
    );
    let imp_v3_sources: Vec<String> = imp_v3_body["reverse_dependencies"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["source"].as_str().map(|s| s.replace('\\', "/")))
        .collect();
    assert!(
        imp_v3_sources
            .iter()
            .any(|s| s.starts_with("packages/zod/src/v3/errors.ts")),
        "engram_get_impact must retain v3/errors.ts: {:?}",
        imp_v3_sources
    );
    assert!(
        !imp_v3_sources
            .iter()
            .any(|s| s.contains("/v4/") || s.contains("/mini/")),
        "engram_get_impact scoped to v3 must NOT leak /v4/ or /mini/: {:?}",
        imp_v3_sources
    );

    // 4. Scoped v4/classic/coerce.string via `file` param in engram_inspect_symbol & engram_get_impact
    let ins_classic = send(json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "tools/call",
        "params": {
            "name": "engram_inspect_symbol",
            "arguments": {
                "target": "coerce.string",
                "file": "packages/zod/src/v4/classic/coerce.ts"
            }
        }
    }));
    assert_eq!(ins_classic["result"]["isError"], json!(false));
    let ins_classic_body: Value = serde_json::from_str(
        ins_classic["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    let ins_classic_paths = collect_impact_cone_affected_paths(&ins_classic_body["impact_cone"]);
    assert!(
        !ins_classic_paths
            .iter()
            .any(|p| p.contains("/v3/") || p.contains("/mini/")),
        "scoped classic coerce.string via MCP `file` must NOT leak /v3/ or /mini/: {:?}",
        ins_classic_paths
    );

    // 5. Invalid symbol in existing file over BOTH MCP tools -> explicit isError=true (no file fallback!)
    for (id, tool_name, arguments) in [
        (
            8,
            "engram_inspect_symbol",
            json!({ "target": "packages/zod/src/v3/ZodError.ts::NonExistentSymbol" }),
        ),
        (
            9,
            "engram_inspect_symbol",
            json!({ "target": "NonExistentSymbol", "file": "packages/zod/src/v3/ZodError.ts" }),
        ),
        (
            10,
            "engram_get_impact",
            json!({ "target": "packages/zod/src/v3/ZodError.ts::NonExistentSymbol" }),
        ),
        (
            11,
            "engram_get_impact",
            json!({ "target": "NonExistentSymbol", "file": "packages/zod/src/v3/ZodError.ts" }),
        ),
    ] {
        let resp = send(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": tool_name, "arguments": arguments }
        }));
        assert_eq!(
            resp["result"]["isError"],
            json!(true),
            "{tool_name} id={id} must error on missing symbol inside existing file: {:?}",
            resp
        );
    }

    drop(stdin);
    let _ = child.wait();

    // Direct mcp_call security and type checks on optional `file`
    assert!(
        mcp_call(
            ws.path(),
            "engram_get_impact",
            &json!({ "target": "ZodError", "file": "../escape.ts" })
        )
        .is_err(),
        "Traversal in `file` parameter must be blocked"
    );
    assert!(
        mcp_call(
            ws.path(),
            "engram_inspect_symbol",
            &json!({ "target": "ZodError", "file": 123 })
        )
        .is_err(),
        "Non-string `file` parameter must fail cleanly"
    );
}

#[test]
fn test_r11_7_cli_graph_query_json_ambiguity_and_compat() {
    let ws = setup_repo("r11_7_cli_json", &zod_fixture_files());

    // 1. Ambiguous target with `--json`: structured ambiguity object on stdout, clean stderr
    let amb_out = Command::new(env!("CARGO_BIN_EXE_engram"))
        .arg("-C")
        .arg(ws.path())
        .arg("--json")
        .args(["graph", "query", "ZodError"])
        .output()
        .expect("run engram --json graph query ZodError");
    assert!(amb_out.status.success());
    let amb_stdout = String::from_utf8_lossy(&amb_out.stdout);
    let amb_json: Value = serde_json::from_str(&amb_stdout)
        .unwrap_or_else(|e| panic!("Expected structured JSON on stdout, got: {amb_stdout} ({e})"));
    assert_eq!(amb_json["ambiguous"], json!(true));
    assert_eq!(amb_json["target"], json!("ZodError"));
    assert_eq!(
        amb_json["ambiguous_candidates"],
        json!([
            "packages/zod/src/v3/ZodError.ts::ZodError",
            "packages/zod/src/v4/classic/errors.ts::ZodError"
        ])
    );
    assert_eq!(amb_json["edges"], json!([]));

    // 2. Scoped query via `--file` with `--json`: standard array of GraphEdge, strictly v3
    let scoped_out = Command::new(env!("CARGO_BIN_EXE_engram"))
        .arg("-C")
        .arg(ws.path())
        .arg("--json")
        .args([
            "graph",
            "query",
            "ZodError",
            "--file",
            "packages/zod/src/v3/ZodError.ts",
        ])
        .output()
        .expect("run scoped engram --json graph query");
    assert!(scoped_out.status.success());
    let scoped_json: Value = serde_json::from_slice(&scoped_out.stdout).expect("array JSON");
    let edges = scoped_json
        .as_array()
        .expect("Non-ambiguous `graph query --json` must preserve array schema");
    assert!(!edges.is_empty(), "Expected v3 ZodError neighborhood edges");
    assert!(
        !edges.iter().any(|e| {
            e["source_id"].as_str().unwrap_or("").contains("/v4/")
                || e["target_id"].as_str().unwrap_or("").contains("/v4/")
        }),
        "Scoped v3 ZodError CLI query must not leak /v4/ edges: {:?}",
        edges
    );

    // 3. Existing isolated symbol continues returning a JSON array (backward compatible Schema),
    //    while an unconnected/non-existent target returns `[]` JSON array.
    let solo_out = Command::new(env!("CARGO_BIN_EXE_engram"))
        .arg("-C")
        .arg(ws.path())
        .arg("--json")
        .args(["graph", "query", "isolatedSoloSymbol"])
        .output()
        .expect("run isolated graph query");
    assert!(solo_out.status.success());
    let solo_json: Value = serde_json::from_slice(&solo_out.stdout).expect("solo JSON array");
    assert!(solo_json.is_array());

    let empty_out = Command::new(env!("CARGO_BIN_EXE_engram"))
        .arg("-C")
        .arg(ws.path())
        .arg("--json")
        .args(["graph", "query", "nonExistentEdgeTarget"])
        .output()
        .expect("run non-existent graph query");
    assert!(empty_out.status.success());
    let empty_json: Value = serde_json::from_slice(&empty_out.stdout).expect("empty JSON array");
    assert_eq!(empty_json, json!([]));

    // 4. Human-readable mode without `--json` preserves readable ambiguity message + candidates
    let txt_out = Command::new(env!("CARGO_BIN_EXE_engram"))
        .arg("-C")
        .arg(ws.path())
        .args(["graph", "query", "ZodError"])
        .output()
        .expect("run text graph query");
    assert!(txt_out.status.success());
    let txt = String::from_utf8_lossy(&txt_out.stdout);
    assert!(txt.contains("ambiguous across multiple modules"));
    assert!(txt.contains("packages/zod/src/v3/ZodError.ts::ZodError"));
}

#[test]
fn test_r11_7_cross_language_preservation_py_go_rust_js() {
    let ws = setup_repo(
        "r11_7_cross_lang",
        &[
            // Python: aliased import vs unrelated file defining same symbol name
            (
                "py_pkg/tokens.py",
                "def issue_token(uid: int) -> str:\n    return f'tok_{uid}'\n",
            ),
            (
                "py_pkg/views.py",
                "from py_pkg.tokens import issue_token as mint_token\n\ndef login(uid: int) -> str:\n    return mint_token(uid)\n",
            ),
            (
                "py_pkg/shadow_other.py",
                "def mint_token(uid: int) -> str:\n    return f'other_{uid}'\n\ndef unrelated() -> str:\n    return mint_token(9)\n",
            ),
            // Go: same-package callers vs unrelated package
            ("go.mod", "module example.com/demo\ngo 1.21\n"),
            (
                "orders/service.go",
                "package orders\ntype OrderSvc struct{}\nfunc (s *OrderSvc) SaveOrder() string { return \"ok\" }\n",
            ),
            (
                "orders/service_test.go",
                "package orders\nimport \"testing\"\nfunc TestSaveOrder(t *testing.T) { (&OrderSvc{}).SaveOrder() }\n",
            ),
            (
                "billing/service.go",
                "package billing\ntype BillingSvc struct{}\nfunc (s *BillingSvc) SaveOrder() string { return \"bill\" }\n",
            ),
            // JS CommonJS: distinct exports across modules
            (
                "js_a/route.js",
                "exports.handleReq = function handleReq(req) { return req; };\n",
            ),
            (
                "js_a/app.js",
                "const route = require('./route');\nfunction main(r) { return route.handleReq(r); }\n",
            ),
            (
                "js_b/route.js",
                "exports.handleReq = function handleReq(req) { return null; };\n",
            ),
        ],
    );

    // Python: scoped issue_token preserves py_pkg/views.py and does not confuse with shadow_other
    let py_inspect_resp = mcp_call(
        ws.path(),
        "engram_inspect_symbol",
        &json!({ "target": "issue_token", "file": "py_pkg/tokens.py" }),
    )
    .expect("py inspect issue_token");
    let py_inspect = parse_mcp_body(&py_inspect_resp);
    let py_paths = collect_impact_cone_affected_paths(&py_inspect["impact_cone"]);
    assert!(
        py_paths.iter().any(|p| p == "py_pkg/views.py"),
        "Python aliased caller py_pkg/views.py must be preserved: {:?}",
        py_paths
    );
    assert!(
        !py_paths.iter().any(|p| p == "py_pkg/shadow_other.py"),
        "Unrelated Python file must not leak: {:?}",
        py_paths
    );

    // Go: colliding SaveOrder errors bare and scopes cleanly via `file` without billing leakage
    assert!(
        mcp_call(
            ws.path(),
            "engram_inspect_symbol",
            &json!({ "target": "SaveOrder" })
        )
        .is_err()
    );
    let go_inspect_resp = mcp_call(
        ws.path(),
        "engram_inspect_symbol",
        &json!({ "target": "SaveOrder", "file": "orders/service.go" }),
    )
    .expect("scoped Go SaveOrder");
    let go_inspect = parse_mcp_body(&go_inspect_resp);
    let go_paths = collect_impact_cone_affected_paths(&go_inspect["impact_cone"]);
    assert!(
        go_paths.iter().any(|p| p == "orders/service_test.go"),
        "Scoped Go SaveOrder must retain orders/service_test.go: {:?}",
        go_paths
    );
    assert!(
        !go_paths.iter().any(|p| p.contains("billing/")),
        "Scoped orders/service.go must not leak billing/: {:?}",
        go_paths
    );

    // JS: colliding handleReq reports ambiguity in engram_get_impact and scopes cleanly via `file`
    let js_amb_resp = mcp_call(
        ws.path(),
        "engram_get_impact",
        &json!({ "target": "handleReq" }),
    )
    .expect("js handleReq ambiguity JSON");
    let js_amb = parse_mcp_body(&js_amb_resp);
    assert_eq!(js_amb["ambiguous"], json!(true));
    let js_a_resp = mcp_call(
        ws.path(),
        "engram_get_impact",
        &json!({ "target": "handleReq", "file": "js_a/route.js" }),
    )
    .expect("scoped js_a handleReq");
    let js_a = parse_mcp_body(&js_a_resp);
    assert_eq!(js_a["resolved_target"], json!("js_a/route.js::handleReq"));
    let js_a_srcs: Vec<&str> = js_a["reverse_dependencies"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["source"].as_str())
        .collect();
    assert!(
        js_a_srcs.iter().any(|s| *s == "js_a/app.js"),
        "Scoped js_a/route.js must retain js_a/app.js: {:?}",
        js_a_srcs
    );
    assert!(
        !js_a_srcs.iter().any(|s| s.contains("js_b/")),
        "Scoped js_a/route.js must not leak js_b/: {:?}",
        js_a_srcs
    );
}
