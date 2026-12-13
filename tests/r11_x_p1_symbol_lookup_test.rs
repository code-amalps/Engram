use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

use engram::analyzer::analyze;
use engram::impact::compute_impact_cone;
use engram::knowledge_graph::{open_graph_db, sync_knowledge_graph};
use engram::mcp::mcp_call;
use engram::storage::db;

struct TempRepo {
    root: PathBuf,
}

impl TempRepo {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("engram_r11_p1_{}_{}", name, uuid::Uuid::new_v4()));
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
fn test_r11_p1_python_constructor_and_class_dict_constants_inspectable() {
    let repo = TempRepo::new("py_consts");
    repo.write(
        "pkg/__init__.py",
        "from ._config import DEFAULT_LIMITS, DEFAULT_TIMEOUT_CONFIG\nfrom ._decoders import SUPPORTED_DECODERS\n",
    );
    repo.write(
        "pkg/_config.py",
        r#"class Limits:
    def __init__(self, max_connections=None, max_keepalive_connections=None):
        self.max_connections = max_connections
        self.max_keepalive_connections = max_keepalive_connections

class Timeout:
    def __init__(self, timeout=None):
        self.timeout = timeout

class HelperClass:
    pass

DEFAULT_LIMITS = Limits(max_connections=100, max_keepalive_connections=20)
DEFAULT_TIMEOUT_CONFIG = Timeout(timeout=5.0)
ALIAS_TARGET = HelperClass
client: Limits = Limits(max_connections=1)
"#,
    );
    repo.write(
        "pkg/_decoders.py",
        r#"class IdentityDecoder:
    pass

class GZipDecoder:
    pass

SUPPORTED_DECODERS = {
    "identity": IdentityDecoder,
    "gzip": GZipDecoder,
}
"#,
    );

    analyze(repo.path()).unwrap();
    sync_knowledge_graph(repo.path(), true).unwrap();

    for sym in [
        "DEFAULT_LIMITS",
        "DEFAULT_TIMEOUT_CONFIG",
        "SUPPORTED_DECODERS",
    ] {
        let res = mcp_call(
            repo.path(),
            "engram_inspect_symbol",
            &json!({ "target": sym }),
        );
        let (is_err, body) = parse_mcp(&res);
        assert!(!is_err, "engram_inspect_symbol failed for {sym}: {body}");
        assert_eq!(body["language"].as_str(), Some("python"));
        assert!(
            body["target_file"].as_str().is_some(),
            "missing target_file for {sym}: {body}"
        );
        assert!(
            body["code_excerpt"]
                .as_str()
                .is_some_and(|s| s.contains(sym)),
            "missing code_excerpt containing {sym}: {body}"
        );
    }

    // Lowercase typed instance & bare CamelCase alias must stay excluded from CONSTANT
    let conn = db(repo.path()).unwrap();
    for excluded in ["ALIAS_TARGET", "client"] {
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM entity_versions WHERE name = ?1 AND kind = 'CONSTANT' AND invalidated_at_revision IS NULL",
                [excluded],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 0, "{excluded} must NOT be indexed as CONSTANT");
    }
}

#[test]
fn test_r11_p1_go_suffix_lookup_and_ambiguity_guard() {
    let repo = TempRepo::new("go_suffix");
    repo.write("go.mod", "module example.com/cobrax\n\ngo 1.22\n");
    repo.write(
        "cmd/flag_groups.go",
        r#"package cmd

type Command struct {
    Name string
}

func (c *Command) MarkFlagsMutuallyExclusive(flagNames ...string) {}

func (c *Command) Save() {}
"#,
    );
    repo.write(
        "cmd/other.go",
        r#"package cmd

type Other struct{}

func (o *Other) Save() {}
"#,
    );

    analyze(repo.path()).unwrap();

    // Unique receiver method via qualified, bare suffix, and path::suffix
    for query in [
        "Command.MarkFlagsMutuallyExclusive",
        "MarkFlagsMutuallyExclusive",
        "cmd/flag_groups.go::MarkFlagsMutuallyExclusive",
    ] {
        let res = mcp_call(
            repo.path(),
            "engram_inspect_symbol",
            &json!({ "target": query }),
        );
        let (is_err, body) = parse_mcp(&res);
        assert!(
            !is_err,
            "expected inspect_symbol success for {query}: {body}"
        );
        assert_eq!(
            body["target_file"].as_str().map(|s| s.replace('\\', "/")),
            Some("cmd/flag_groups.go".to_string())
        );
        assert_eq!(body["language"].as_str(), Some("go"));
    }

    // Ambiguous bare method defined on multiple receiver types must still fail explicitly
    let conn = db(repo.path()).unwrap();
    let amb = compute_impact_cone(&conn, repo.path(), "Save", 2);
    assert!(
        amb.is_err(),
        "ambiguous bare method 'Save' matching Command.Save and Other.Save must error"
    );
    assert!(
        amb.unwrap_err().to_string().contains("ambiguous"),
        "error message must mention ambiguity"
    );
}

#[test]
fn test_r11_p1_dotted_namespace_kg_fallback_and_path_traversal_guard() {
    let repo = TempRepo::new("dotted_kg");
    repo.write(
        "src/coerce.ts",
        r#"export function string(opts?: unknown): string {
    return "str";
}
"#,
    );
    repo.write(
        "src/memoizer.ts",
        r#"export function memoizer(): number {
    return 1;
}
"#,
    );

    analyze(repo.path()).unwrap();
    sync_knowledge_graph(repo.path(), true).unwrap();

    // 1. Dotted namespace symbol lookup (`coerce.string` -> `src/coerce.ts::string`)
    let res = mcp_call(
        repo.path(),
        "engram_inspect_symbol",
        &json!({ "target": "coerce.string" }),
    );
    let (is_err, body) = parse_mcp(&res);
    assert!(!is_err, "coerce.string lookup failed: {body}");
    assert_eq!(
        body["target_file"].as_str().map(|s| s.replace('\\', "/")),
        Some("src/coerce.ts".to_string())
    );
    assert_eq!(body["language"].as_str(), Some("typescript"));

    // 2. Unified kg_nodes fallback: insert a valid workspace symbol only in kg_nodes
    let kg_conn = open_graph_db(repo.path()).unwrap();
    kg_conn
        .execute(
            "INSERT INTO kg_nodes (id, category, label, relative_path, module_path, scope_chain, start_line, end_line, signature, fingerprint, resolution_status, metadata_json)
             VALUES ('sym:custom_const', 'SYMBOL', 'KG_ONLY_CONST', 'src/coerce.ts', 'src/coerce', 'file', 1, 1, 'export const KG_ONLY_CONST = 1', 'fp1', 'RESOLVED', '{}')",
            [],
        )
        .unwrap();
    drop(kg_conn);

    let res_kg = mcp_call(
        repo.path(),
        "engram_inspect_symbol",
        &json!({ "target": "KG_ONLY_CONST" }),
    );
    let (is_err_kg, body_kg) = parse_mcp(&res_kg);
    assert!(!is_err_kg, "kg_nodes fallback failed: {body_kg}");
    assert_eq!(
        body_kg["target_file"]
            .as_str()
            .map(|s| s.replace('\\', "/")),
        Some("src/coerce.ts".to_string())
    );
    assert!(body_kg["code_excerpt"].as_str().is_some());

    // 3. Disputed/missing exact lookup must remain strictly not-found (no substring guess)
    let res_miss = mcp_call(
        repo.path(),
        "engram_inspect_symbol",
        &json!({ "target": "memoize" }),
    );
    let (is_err_miss, _) = parse_mcp(&res_miss);
    assert!(
        is_err_miss,
        "missing symbol 'memoize' must NOT fuzzily match 'memoizer'"
    );

    // 4. Path traversal remains blocked
    for unsafe_target in ["../../etc/passwd", "..\\..\\secret.ts", "../../foo.rs::Bar"] {
        let res_trav = mcp_call(
            repo.path(),
            "engram_inspect_symbol",
            &json!({ "target": unsafe_target }),
        );
        let (is_err_trav, _) = parse_mcp(&res_trav);
        assert!(
            is_err_trav,
            "path traversal target '{unsafe_target}' must be rejected"
        );
    }
}
