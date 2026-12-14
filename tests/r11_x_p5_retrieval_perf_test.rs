use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use engram::analyzer::analyze;
use engram::impact::compute_impact_cone;
use engram::knowledge_graph::{rank_context_with_graph, sync_knowledge_graph};
use engram::mcp::mcp_call;
use engram::storage::db;

struct TempRepo {
    root: PathBuf,
}

impl TempRepo {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("engram_r11_p5_{}_{}", name, uuid::Uuid::new_v4()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Self { root }
    }

    fn write(&self, rel: &str, content: &str) {
        let p = self.root.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(p, content).unwrap();
    }

    fn path(&self) -> &Path {
        &self.root
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn parse_mcp(res: &anyhow::Result<Value>) -> (bool, Value) {
    match res {
        Err(e) => (true, json!({ "error": e.to_string() })),
        Ok(val) => {
            let is_err = val["isError"].as_bool().unwrap_or(false);
            let txt = val["content"][0]["text"].as_str().unwrap_or("");
            let body = serde_json::from_str(txt).unwrap_or_else(|_| json!({ "raw": txt }));
            (is_err, body)
        }
    }
}

#[test]
fn test_r11_p5_impact_cone_separates_unresolved_outgoing_and_routes_test_calls() {
    let repo = TempRepo::new("cone_separation");
    repo.write("pkg/__init__.py", "");
    repo.write(
        "pkg/decoders.py",
        r#"def decode_chunk(data: bytes) -> str:
    txt = unknown_decode(data)
    if txt.endswith("x"):
        return decompressor_flush(txt)
    return txt
"#,
    );
    repo.write(
        "pkg/models.py",
        r#"from pkg.decoders import decode_chunk

def read_stream(raw: bytes) -> str:
    return decode_chunk(raw)
"#,
    );
    repo.write(
        "tests/test_decoders.py",
        r#"from pkg.decoders import decode_chunk

def test_decode():
    assert decode_chunk(b"a") == "a"
"#,
    );

    analyze(repo.path()).unwrap();
    let conn = db(repo.path()).unwrap();
    let cone = compute_impact_cone(&conn, repo.path(), "decode_chunk", 2).unwrap();

    // Unresolved outgoing stdlib/local invocations stay out of caller_entities
    assert!(
        !cone.caller_entities.iter().any(|c| matches!(
            c.path.as_str(),
            "endswith" | "unknown_decode" | "decompressor_flush"
        )),
        "unresolved outgoing calls must not pollute caller_entities: {:?}",
        cone.caller_entities
    );

    // Real production caller appears cleanly in caller_entities (and NOT evicted)
    assert!(
        cone.caller_entities
            .iter()
            .any(|c| c.path == "pkg/models.py" && !c.is_external),
        "pkg/models.py must appear in caller_entities: {:?}",
        cone.caller_entities
    );

    // Direct test function call routes into test_entities (NOT mixed into production caller_entities)
    assert!(
        cone.test_entities
            .iter()
            .any(|t| t.path == "tests/test_decoders.py"),
        "tests/test_decoders.py calling decode_chunk must populate test_entities: {:?}",
        cone.test_entities
    );
    assert!(
        !cone
            .caller_entities
            .iter()
            .any(|c| c.path == "tests/test_decoders.py"),
        "test file should be in test_entities, not caller_entities: {:?}",
        cone.caller_entities
    );

    // Unresolved outgoing deps are preserved in import_dependent_entities rather than silently dropped
    assert!(
        cone.import_dependent_entities.iter().any(|d| matches!(
            d.path.as_str(),
            "endswith" | "unknown_decode" | "decompressor_flush"
        )),
        "unresolved outgoing calls should remain tracked outside caller_entities: {:?}",
        cone.import_dependent_entities
    );
}

#[test]
fn test_r11_p5_get_context_uses_bounded_kg_label_ranking_at_1200_budget() {
    let repo = TempRepo::new("kg_context_parity");
    repo.write(
        "src/core/serializers.ts",
        r#"export function serializeSchema(obj: unknown): string {
    return JSON.stringify(obj);
}
"#,
    );
    repo.write(
        "src/core/consumers.ts",
        r#"import { serializeSchema } from "./serializers.js";
export function runExport(input: unknown) {
    return serializeSchema(input);
}
"#,
    );
    // Add noisy lexical decoy docs/notes mentioning the general domain words repeatedly
    for i in 0..12 {
        repo.write(
            &format!("docs/notes_{i}.ts"),
            "export const note = 'schema export format json serialize helper pipeline config';\n",
        );
    }

    analyze(repo.path()).unwrap();
    sync_knowledge_graph(repo.path(), true).unwrap();

    let res = mcp_call(
        repo.path(),
        "engram_get_context",
        &json!({
            "task": "Fix serializeSchema output when handling nested schema export",
            "token_budget": 1200
        }),
    );
    let (is_err, body) = parse_mcp(&res);
    assert!(!is_err, "engram_get_context failed: {body}");
    let target_files: Vec<String> = body["target_files"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["path"].as_str().map(|s| s.replace('\\', "/")))
        .collect();
    assert!(
        target_files
            .iter()
            .take(3)
            .any(|p| p == "src/core/serializers.ts"),
        "expected src/core/serializers.ts in top-3 packed target_files at 1200 budget, got {target_files:?}"
    );
}

#[test]
fn test_r11_p5_linear_analyze_and_fast_graph_rerank_scaling() {
    let repo = TempRepo::new("scaling_perf");
    for i in 0..80 {
        repo.write(
            &format!("src/mod_{i}.ts"),
            &format!(
                r#"export function string(v: string) {{ return v; }}
export function fn_{i}(x: string) {{
    return string(x);
}}
export class Handler_{i} {{
    parse(raw: string) {{ return fn_{i}(raw); }}
}}
"#
            ),
        );
    }
    repo.write(
        "src/entry.ts",
        r#"import { fn_0 } from "./mod_0.js";
export function mainEntry() { return fn_0("hi"); }
"#,
    );

    let t0 = Instant::now();
    analyze(repo.path()).unwrap();
    let analyze_elapsed = t0.elapsed();
    assert!(
        analyze_elapsed.as_secs_f64() < 20.0,
        "81-file TS analyze took too long: {analyze_elapsed:?}"
    );

    sync_knowledge_graph(repo.path(), true).unwrap();

    let candidates: Vec<String> = (0..80).map(|i| format!("src/mod_{i}.ts")).collect();
    let t1 = Instant::now();
    let rank_rep = rank_context_with_graph(
        repo.path(),
        "Update string and parse handling in Handler_0 and fn_0",
        &candidates,
        1200,
    )
    .unwrap();
    let rerank_elapsed = t1.elapsed();
    assert!(
        !rank_rep.prioritized_files.is_empty(),
        "rank_context_with_graph should return prioritized files"
    );
    assert!(
        rerank_elapsed.as_secs_f64() < 5.0,
        "rank_context_with_graph with high-frequency label 'string' took too long: {rerank_elapsed:?}"
    );
}
