use std::fs;
use std::path::{Path, PathBuf};

use engram::analyzer::analyze;
use engram::impact::compute_impact_cone;
use engram::knowledge_graph::{
    KnowledgeGraphIndex, RelationCategory, ResolutionStatus, open_graph_db, sync_knowledge_graph,
};
use engram::storage::db;

struct TempRepo {
    root: PathBuf,
}

impl TempRepo {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("engram_r11_p4_{}_{}", name, uuid::Uuid::new_v4()));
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

#[test]
fn test_r11_p4_ts_role_and_explicit_import_disambiguation_preserves_true_ambiguity() {
    let repo = TempRepo::new("ts_disambig");
    repo.write(
        "src/v3/types.ts",
        r#"export class ZodObject {
    parse(x: unknown) { return x; }
}
export function helperV3() { return 1; }
"#,
    );
    repo.write(
        "src/v4/schemas.ts",
        r#"export interface ZodObject {
    shape: Record<string, unknown>;
}
export class ZodType {
    toJSONSchema() { return {}; }
    validateSchema(v: unknown) { return v; }
}
export function map(xs: number[]) { return xs; }
export function helperV4() { return 2; }
"#,
    );
    repo.write(
        "src/v4/processors.ts",
        r#"export function toJSONSchema(input: unknown) { return input; }
export function validateSchema(v: unknown) { return v; }
"#,
    );
    repo.write(
        "src/v4/alt.ts",
        r#"export function validateSchema(v: unknown) { return v; }
"#,
    );
    // Explicit import of ZodObject from v3/types + helper from v4/schemas, standalone call toJSONSchema, and builtin .map
    repo.write(
        "src/partialUtil.ts",
        r#"import { ZodObject } from "./v3/types.js";
import { helperV4 } from "./v4/schemas.js";

export function usePartial(items: number[], x: ZodObject) {
    const mapped = items.map((n) => n + helperV4());
    return toJSONSchema(x ?? mapped);
}
"#,
    );
    // Genuine conflicting ambiguity: imports two files defining `validateSchema`
    repo.write(
        "src/ambiguousConsumer.ts",
        r#"import * as p from "./v4/processors.js";
import * as a from "./v4/alt.js";

export function check() {
    const _ok = p && a;
    return validateSchema({});
}
"#,
    );

    analyze(repo.path()).unwrap();
    sync_knowledge_graph(repo.path(), true).unwrap();
    let conn = open_graph_db(repo.path()).unwrap();
    let idx = KnowledgeGraphIndex::load_from_db(&conn).unwrap();

    // 1. Explicit import `ZodObject` from v3/types resolves cleanly (NOT Ambiguous despite v4/schemas::ZodObject)
    let partial_edges: Vec<_> = idx
        .outgoing
        .get("file:src/partialUtil.ts")
        .into_iter()
        .flatten()
        .chain(
            idx.nodes_by_id
                .values()
                .filter(|n| n.relative_path == "src/partialUtil.ts")
                .flat_map(|n| idx.outgoing.get(&n.id).into_iter().flatten()),
        )
        .collect();

    assert!(
        partial_edges.iter().any(|e| {
            e.category == RelationCategory::References
                && e.provenance.resolution_status == ResolutionStatus::Resolved
                && idx
                    .nodes_by_id
                    .get(&e.target_id)
                    .is_some_and(|t| t.label == "ZodObject" && t.relative_path == "src/v3/types.ts")
        }),
        "ZodObject reference must resolve unambiguously to src/v3/types.ts: {partial_edges:?}"
    );

    // 2. Standalone call `toJSONSchema(...)` narrows to FUNCTION in processors.ts instead of colliding with METHOD ZodType.toJSONSchema
    assert!(
        partial_edges.iter().any(|e| {
            e.category == RelationCategory::Calls
                && e.provenance.resolution_status == ResolutionStatus::Resolved
                && idx.nodes_by_id.get(&e.target_id).is_some_and(|t| {
                    t.label == "toJSONSchema" && t.relative_path == "src/v4/processors.ts"
                })
        }),
        "standalone toJSONSchema() call must resolve to FUNCTION: {partial_edges:?}"
    );

    // 3. Builtin array `items.map(...)` must NOT create Ambiguous collision with unimported `src/v4/schemas.ts::map`
    assert!(
        !partial_edges.iter().any(|e| {
            e.provenance.resolution_status == ResolutionStatus::Ambiguous
                && e.provenance.target_hint.as_deref() == Some("map")
        }),
        "builtin .map() must not create Ambiguous edge: {partial_edges:?}"
    );

    // 4. Genuine multi-candidate conflict (`validateSchema` across processors.ts & alt.ts) stays Ambiguous
    let amb_edges: Vec<_> = idx
        .nodes_by_id
        .values()
        .filter(|n| n.relative_path == "src/ambiguousConsumer.ts")
        .flat_map(|n| idx.outgoing.get(&n.id).into_iter().flatten())
        .collect();
    assert!(
        amb_edges.iter().any(|e| {
            e.category == RelationCategory::Calls
                && e.provenance.resolution_status == ResolutionStatus::Ambiguous
                && e.provenance.target_hint.as_deref() == Some("validateSchema")
        }),
        "genuine conflicting validateSchema across two files must preserve Ambiguous status: {amb_edges:?}"
    );
}

#[test]
fn test_r11_p4_rust_workspace_cargo_ownership_zero_false_externals() {
    let repo = TempRepo::new("rust_ws");
    repo.write(
        "Cargo.toml",
        r#"[workspace]
members = ["clap_builder"]

[package]
name = "clap"
version = "4.0.0"
"#,
    );
    repo.write("src/lib.rs", "pub use clap_builder::Arg;\n");
    repo.write(
        "clap_builder/Cargo.toml",
        "[package]\nname = \"clap_builder\"\nversion = \"4.0.0\"\n",
    );
    repo.write(
        "clap_builder/src/lib.rs",
        "pub struct Arg { pub id: String }\npub fn helper() {}\n",
    );
    repo.write(
        "tests/builder_test.rs",
        r#"use clap::Arg;
use clap_builder::helper;
use serde::Serialize;

#[test]
fn test_arg() {
    helper();
}
"#,
    );

    analyze(repo.path()).unwrap();
    sync_knowledge_graph(repo.path(), true).unwrap();
    let conn = open_graph_db(repo.path()).unwrap();
    let idx = KnowledgeGraphIndex::load_from_db(&conn).unwrap();

    // No ext:pkg:clap or ext:pkg:clap_builder placeholder nodes may exist
    let clap_ext_nodes: Vec<_> = idx
        .nodes_by_id
        .keys()
        .filter(|id| id.starts_with("ext:pkg:clap"))
        .collect();
    assert!(
        clap_ext_nodes.is_empty(),
        "workspace crates clap/clap_builder must never be ext:pkg placeholders: {clap_ext_nodes:?}"
    );

    // Real third-party `serde` still remains External
    assert!(
        idx.nodes_by_id
            .keys()
            .any(|id| id.starts_with("ext:pkg:serde")),
        "external crate serde must remain External"
    );
}

#[test]
fn test_r11_p4_node_package_json_self_ownership_and_csharp_internal_namespaces() {
    // 1. Express self-owned package (`package.json` name = "express")
    let js_repo = TempRepo::new("js_self_pkg");
    js_repo.write(
        "package.json",
        r#"{ "name": "express", "main": "lib/express.js" }"#,
    );
    js_repo.write(
        "lib/express.js",
        "exports.createApp = function() { return {}; };\n",
    );
    js_repo.write("test/app.test.js", "const express = require('express');\n");

    analyze(js_repo.path()).unwrap();
    let sconn = db(js_repo.path()).unwrap();
    let cone = compute_impact_cone(&sconn, js_repo.path(), "lib/express.js", 2).unwrap();
    let false_ext: Vec<_> = cone
        .all_entities()
        .into_iter()
        .filter(|e| e.is_external && e.path.contains("express"))
        .collect();
    assert!(
        false_ext.is_empty(),
        "self-owned package 'express' must never be is_external: {false_ext:?}"
    );

    // 2. Unrelated Node repo importing `express` MUST still treat `express` as External
    let ext_repo = TempRepo::new("js_ext_pkg");
    ext_repo.write("package.json", r#"{ "name": "my-service" }"#);
    ext_repo.write("src/server.js", "const express = require('express');\n");
    analyze(ext_repo.path()).unwrap();
    let econn = db(ext_repo.path()).unwrap();
    let econe = compute_impact_cone(&econn, ext_repo.path(), "src/server.js", 1).unwrap();
    assert!(
        econe
            .import_dependent_entities
            .iter()
            .any(|e| e.path == "express" && e.is_external),
        "third-party 'express' import in unrelated repo must still be External: {:?}",
        econe.import_dependent_entities
    );

    // 3. C# internal namespaces (TokenGate.Core.Caching, TokenGate.Core) are Workspace, while System.Text is External
    let cs_repo = TempRepo::new("cs_ns");
    cs_repo.write(
        "src/TokenGate.Core/TokenGate.Core.csproj",
        "<Project><PropertyGroup><RootNamespace>TokenGate.Core</RootNamespace></PropertyGroup></Project>\n",
    );
    cs_repo.write(
        "src/TokenGate.Core/Caching/CacheStore.cs",
        r#"namespace TokenGate.Core.Caching {
    public class CacheStore {
        public void Clear() {}
    }
}
"#,
    );
    cs_repo.write(
        "src/TokenGate.Api/Controller.cs",
        r#"using System.Text;
using TokenGate.Core;
using TokenGate.Core.Caching;

namespace TokenGate.Api {
    public class Controller {
        private CacheStore _cache = new CacheStore();
    }
}
"#,
    );

    analyze(cs_repo.path()).unwrap();
    let cconn = db(cs_repo.path()).unwrap();
    let ccone =
        compute_impact_cone(&cconn, cs_repo.path(), "src/TokenGate.Api/Controller.cs", 2).unwrap();
    let cs_false_ext: Vec<_> = ccone
        .all_entities()
        .into_iter()
        .filter(|e| e.is_external && e.path.starts_with("TokenGate."))
        .collect();
    assert!(
        cs_false_ext.is_empty(),
        "internal C# namespaces TokenGate.* must never be marked is_external: {cs_false_ext:?}"
    );
}
