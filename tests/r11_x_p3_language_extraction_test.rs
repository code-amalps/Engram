use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

use engram::analyzer::analyze;
use engram::knowledge_graph::{
    KnowledgeGraphIndex, RelationCategory, ResolutionStatus, open_graph_db, sync_knowledge_graph,
};
use engram::mcp::mcp_call;
use engram::storage::db;

struct TempRepo {
    root: PathBuf,
}

impl TempRepo {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("engram_r11_p3_{}_{}", name, uuid::Uuid::new_v4()));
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
fn test_r11_p3_go_calls_selectors_aliases_and_same_package_tests() {
    let repo = TempRepo::new("go_calls");
    repo.write("go.mod", "module example.com/cobra\n\ngo 1.22\n");
    repo.write(
        "pkg/command.go",
        r#"package cobra

type Command struct {
    Name string
}

func NewCommand(name string) *Command {
    return &Command{Name: name}
}

func (c *Command) Execute() error {
    return c.ValidateFlagGroups()
}
"#,
    );
    repo.write(
        "pkg/flag_groups.go",
        r#"package cobra

func checkGroupRule(name string) bool {
    return len(name) > 0
}

func (c *Command) ValidateFlagGroups() error {
    _ = checkGroupRule(c.Name)
    return nil
}
"#,
    );
    repo.write(
        "pkg/flag_suite_test.go",
        r#"package cobra

import "testing"

func TestFlagGroupValidation(t *testing.T) {
    c := &Command{Name: "root"}
    _ = c.ValidateFlagGroups()
}
"#,
    );
    repo.write(
        "cmd/main.go",
        r#"package main

import (
    "fmt"
    cob "example.com/cobra/pkg"
)

func main() {
    c := cob.NewCommand("cli")
    _ = c.Execute()
    fmt.Println("ok")
}
"#,
    );

    analyze(repo.path()).unwrap();
    sync_knowledge_graph(repo.path(), true).unwrap();
    let conn = open_graph_db(repo.path()).unwrap();
    let idx = KnowledgeGraphIndex::load_from_db(&conn).unwrap();

    let all_edges: Vec<_> = idx.outgoing.values().flatten().collect();
    let call_count = all_edges
        .iter()
        .filter(|e| e.category == RelationCategory::Calls)
        .count();
    let ref_count = all_edges
        .iter()
        .filter(|e| e.category == RelationCategory::References)
        .count();
    assert!(
        call_count >= 4,
        "Go must emit CALLS edges, got {call_count}"
    );
    assert!(
        ref_count >= 1,
        "Go must emit REFERENCES edges, got {ref_count}"
    );

    // Same-package receiver call `c.ValidateFlagGroups()` resolves cleanly across command.go -> flag_groups.go
    let vfg_imp = idx.impact("ValidateFlagGroups", 3);
    assert!(
        vfg_imp
            .affected_files
            .contains(&"pkg/command.go".to_string()),
        "expected pkg/command.go as caller of ValidateFlagGroups: {vfg_imp:?}"
    );
    // White-box test in same package `pkg/flag_suite_test.go` (non-matching stem) must be Direct test
    assert!(
        vfg_imp
            .exercised_tests
            .contains(&"pkg/flag_suite_test.go".to_string()),
        "expected pkg/flag_suite_test.go as direct test of ValidateFlagGroups: {vfg_imp:?}"
    );

    // Import alias `cob.NewCommand` in cmd/main.go resolves NewCommand caller
    let new_imp = idx.impact("NewCommand", 3);
    assert!(
        new_imp.affected_files.contains(&"cmd/main.go".to_string()),
        "expected aliased import caller cmd/main.go for NewCommand: {new_imp:?}"
    );
}

#[test]
fn test_r11_p3_js_commonjs_exports_and_app_methods_indexed() {
    let repo = TempRepo::new("js_cjs");
    repo.write(
        "lib/utils.js",
        r#"exports.compileETag = function compileETag(val) {
    return String(val);
};

module.exports.setCharset = function (type, charset) {
    return type + ";" + charset;
};

const compileTrust = (val) => {
    return Boolean(val);
};

function wetagHelper(body) {
    return body;
}

module.exports = {
    wetag: function (body) { return wetagHelper(body); },
    compileTrust
};
"#,
    );
    repo.write(
        "lib/application.js",
        r#"const app = {};
app.engine = function engine(ext, fn) {
    return ext;
};
exports.init = () => app;
"#,
    );

    analyze(repo.path()).unwrap();
    let sconn = db(repo.path()).unwrap();
    let names: Vec<String> = sconn
        .prepare("SELECT name FROM entity_versions WHERE invalidated_at_revision IS NULL")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .flatten()
        .collect();

    for expected in [
        "compileETag",
        "setCharset",
        "compileTrust",
        "wetag",
        "app.engine",
        "init",
    ] {
        assert!(
            names.iter().any(|n| n == expected),
            "expected JS CommonJS symbol '{expected}' in {names:?}"
        );
    }

    for target in ["compileETag", "setCharset", "app.engine", "engine"] {
        let res = mcp_call(
            repo.path(),
            "engram_inspect_symbol",
            &json!({ "target": target }),
        );
        let (is_err, body) = parse_mcp(&res);
        assert!(
            !is_err,
            "engram_inspect_symbol failed for '{target}': {body}"
        );
        assert_eq!(body["language"].as_str(), Some("javascript"));
    }
}

#[test]
fn test_r11_p3_ts_value_exports_barrels_and_member_qualifiers() {
    let repo = TempRepo::new("ts_barrels");
    repo.write(
        "packages/core/registries.ts",
        r#"export class Registry {}
export const globalRegistry = new Registry();
"#,
    );
    repo.write(
        "packages/core/coerce.ts",
        r#"export function string(): string {
    return "";
}
"#,
    );
    repo.write(
        "packages/core/index.ts",
        r#"export * from "./registries.js";
export * as coerce from "./coerce.js";
"#,
    );
    repo.write(
        "packages/app/consumer.ts",
        r#"import * as core from "../core/index.js";

export function useAll() {
    return core.coerce.string();
}
"#,
    );

    analyze(repo.path()).unwrap();
    sync_knowledge_graph(repo.path(), true).unwrap();

    // Value export `globalRegistry` is inspectable via MCP
    let res = mcp_call(
        repo.path(),
        "engram_inspect_symbol",
        &json!({ "target": "globalRegistry" }),
    );
    let (is_err, body) = parse_mcp(&res);
    assert!(!is_err, "globalRegistry lookup failed: {body}");
    assert_eq!(body["language"].as_str(), Some("typescript"));

    // Consumer call preserves qualifier (`coerce.string` instead of bare `string`)
    let sconn = db(repo.path()).unwrap();
    let call_targets: Vec<String> = sconn
        .prepare("SELECT target FROM relationships WHERE kind = 'CALLS' AND invalidated_at_revision IS NULL")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .flatten()
        .collect();
    assert!(
        call_targets.iter().any(|t| t == "coerce.string"),
        "TS member call must retain qualifier ('coerce.string'), got {call_targets:?}"
    );

    // Wildcard re-export / namespace import edges extracted
    let evidences: Vec<String> = sconn
        .prepare("SELECT evidence FROM relationships WHERE invalidated_at_revision IS NULL")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .flatten()
        .collect();
    for ev in [
        "TREE_SITTER_NAMESPACE_IMPORT",
        "TREE_SITTER_REEXPORT_STAR",
        "TREE_SITTER_REEXPORT_NAMESPACE",
    ] {
        assert!(
            evidences.iter().any(|e| e == ev),
            "expected relationship evidence '{ev}' in {evidences:?}"
        );
    }

    // Graph does not mark local barrel imports unresolved
    let conn = open_graph_db(repo.path()).unwrap();
    let idx = KnowledgeGraphIndex::load_from_db(&conn).unwrap();
    let imp_edges: Vec<_> = idx
        .outgoing
        .get("file:packages/app/consumer.ts")
        .into_iter()
        .flatten()
        .filter(|e| e.category == RelationCategory::Imports)
        .collect();
    assert!(
        imp_edges
            .iter()
            .any(|e| e.provenance.resolution_status == ResolutionStatus::Resolved),
        "consumer namespace import should resolve packages/core/index.ts: {imp_edges:?}"
    );
}
