use std::fs;
use std::path::{Path, PathBuf};

use engram::analyzer::{analyze, ensure_fresh};
use engram::ast_deps::{TestFileRole, classify_test_role};
use engram::compiler::{clear_context_cache, context};
use engram::knowledge_graph::{
    KnowledgeGraphIndex, RelationCategory, open_graph_db, sync_knowledge_graph,
};
use engram::storage::db;

struct TempRepo {
    root: PathBuf,
}

impl TempRepo {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("engram_r11_p6_{}_{}", name, uuid::Uuid::new_v4()));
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
fn test_r11_p6_config_hash_persisted_and_ensure_fresh_is_noop() {
    let ws = TempRepo::new("config_hash_fresh");
    ws.write(
        "src/lib.rs",
        "pub fn compute_alpha(x: i32) -> i32 { x + 1 }\n",
    );
    ws.write(
        "src/caller.rs",
        "use crate::compute_alpha;\npub fn run() -> i32 { compute_alpha(2) }\n",
    );

    let first = analyze(ws.path()).unwrap();
    assert!(first.indexed_files >= 2);

    let conn = db(ws.path()).unwrap();
    let cfg_hash: Option<String> = conn
        .query_row(
            "SELECT value FROM metadata WHERE key = 'config_hash'",
            [],
            |r| r.get(0),
        )
        .ok();
    assert!(
        cfg_hash.as_deref().is_some_and(|s| !s.is_empty()),
        "analyze() must persist metadata.config_hash so ensure_fresh skips redundant re-indexing"
    );
    let cache_rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM file_meta_cache", [], |r| r.get(0))
        .unwrap();
    assert!(
        cache_rows >= 2,
        "analyze() must populate file_meta_cache for fast ensure_fresh checks"
    );
    drop(conn);

    ensure_fresh(ws.path()).unwrap();
    let conn2 = db(ws.path()).unwrap();
    let cfg_hash_after: Option<String> = conn2
        .query_row(
            "SELECT value FROM metadata WHERE key = 'config_hash'",
            [],
            |r| r.get(0),
        )
        .ok();
    assert_eq!(cfg_hash, cfg_hash_after);
    let cache_rows_after: i64 = conn2
        .query_row("SELECT COUNT(*) FROM file_meta_cache", [], |r| r.get(0))
        .unwrap();
    assert_eq!(cache_rows, cache_rows_after);
}

#[test]
fn test_r11_p6_ts_barrel_method_preference_and_type_noise_guard() {
    let ws = TempRepo::new("ts_barrel_type_guard");
    ws.write(
        "package.json",
        r#"{ "name": "mini-schema", "version": "1.0.0" }"#,
    );
    ws.write(
        "src/processors.ts",
        "export function toJSONSchema(val: unknown): string {\n    return JSON.stringify(val);\n}\n",
    );
    ws.write(
        "src/schemas.ts",
        "export class BaseSchema {\n    toJSONSchema(): string {\n        return '{}';\n    }\n}\n",
    );
    ws.write(
        "src/external.ts",
        "export * from './schemas.js';\nexport { toJSONSchema } from './processors.js';\n",
    );
    ws.write(
        "src/index.ts",
        "import * as z from './external.js';\nexport * from './external.js';\nexport { z };\n",
    );
    ws.write(
        "src/tests/schema.test.ts",
        "import * as z from '../index.js';\nexport function runTest() {\n    return z.toJSONSchema({ ok: true });\n}\n",
    );
    ws.write(
        "src/error_types.ts",
        "export class CustomIssueError {\n    formatIssue(): string { return 'err'; }\n}\n",
    );
    ws.write(
        "src/other.ts",
        "export class FormattingHelper {\n    formatIssue(): string { return 'other'; }\n}\nexport function callOther(h: FormattingHelper) { return h.formatIssue(); }\n",
    );

    analyze(ws.path()).unwrap();
    sync_knowledge_graph(ws.path(), true).unwrap();
    let conn = open_graph_db(ws.path()).unwrap();
    let index = KnowledgeGraphIndex::load_from_db(&conn).unwrap();

    // Namespace barrel call z.toJSONSchema must resolve cleanly to top-level FUNCTION rather than METHOD collision
    let imp = index.impact("toJSONSchema", 2);
    assert!(
        imp.direct_tests
            .contains(&"src/tests/schema.test.ts".to_string()),
        "Expected barrel export z.toJSONSchema to link src/tests/schema.test.ts cleanly, got direct_tests={:?}",
        imp.direct_tests
    );

    // CustomIssueError (NodeCategory::Type) must not expand into unrelated callers of same-named methods
    let err_imp = index.impact("CustomIssueError", 2);
    assert!(
        !err_imp.affected_files.contains(&"src/other.ts".to_string()),
        "Type node must not pull unrelated same-named method callers from src/other.ts: {:?}",
        err_imp.affected_files
    );
}

#[test]
fn test_r11_p6_rust_external_std_import_and_shared_common_helper() {
    assert_eq!(
        classify_test_role("tests/testsuite/common.rs"),
        TestFileRole::SharedFixtureOrHelper
    );
    assert_eq!(
        classify_test_role("tests/builder/conflicts.rs"),
        TestFileRole::TestSuite
    );

    let ws = TempRepo::new("rust_std_ext_and_common");
    ws.write(
        "Cargo.toml",
        "[package]\nname = \"demo_cli\"\nversion = \"0.1.0\"\n",
    );
    ws.write(
        "src/os_str.rs",
        "pub struct OsStr(pub String);\nimpl OsStr { pub fn new(s: &str) -> Self { Self(s.to_string()) } }\n",
    );
    ws.write(
        "src/direct_user.rs",
        "use crate::os_str::OsStr;\npub fn make(s: &str) -> OsStr { OsStr::new(s) }\n",
    );
    ws.write(
        "tests/uses_std.rs",
        "use std::ffi::OsStr;\npub fn test_std_osstr(x: &OsStr) -> usize { x.len() }\n",
    );

    analyze(ws.path()).unwrap();
    sync_knowledge_graph(ws.path(), true).unwrap();
    let conn = open_graph_db(ws.path()).unwrap();
    let index = KnowledgeGraphIndex::load_from_db(&conn).unwrap();

    let imp = index.impact("OsStr", 2);
    assert!(
        imp.affected_files
            .contains(&"src/direct_user.rs".to_string()),
        "Workspace import user src/direct_user.rs should be impacted: {:?}",
        imp.affected_files
    );
    assert!(
        !imp.direct_tests.contains(&"tests/uses_std.rs".to_string()),
        "use std::ffi::OsStr must not be hijacked into workspace struct OsStr: {:?}",
        imp.direct_tests
    );
}

#[test]
fn test_r11_p6_python_isinstance_check_and_support_demotion() {
    let ws = TempRepo::new("py_isinstance_and_support");
    ws.write(
        "pkg/auth.py",
        "class BasicAuth:\n    def __init__(self, user: str) -> None:\n        self.user = user\n",
    );
    ws.write(
        "pkg/__init__.py",
        "from .auth import BasicAuth\n__all__ = ['BasicAuth']\n",
    );
    ws.write(
        "tests/test_auth_check.py",
        "import pkg\ndef test_isinstance_auth(val):\n    assert isinstance(val, pkg.BasicAuth)\n",
    );
    ws.write(
        "examples/demo_auth.py",
        "from pkg.auth import BasicAuth\n\ndef run_demo():\n    return BasicAuth('demo')\n",
    );

    analyze(ws.path()).unwrap();
    sync_knowledge_graph(ws.path(), true).unwrap();
    let conn = open_graph_db(ws.path()).unwrap();
    let index = KnowledgeGraphIndex::load_from_db(&conn).unwrap();

    let imp = index.impact("BasicAuth", 2);
    assert!(
        imp.direct_tests
            .contains(&"tests/test_auth_check.py".to_string()),
        "Python isinstance(..., pkg.BasicAuth) must connect direct test: {:?}",
        imp.direct_tests
    );

    // Production implementation must outrank examples/ support files under context budget when no doc/example intent exists
    clear_context_cache();
    let ctx = context(
        ws.path(),
        "Update BasicAuth credential validation in pkg",
        1200,
    )
    .unwrap();
    assert!(!ctx.files.is_empty());
    assert_eq!(ctx.files[0].path, "pkg/auth.py");
    let edges = index.neighborhood("BasicAuth", 1, 20);
    assert!(
        !edges.iter().any(|e| {
            e.source_id.contains("examples/demo_auth.py")
                && matches!(
                    e.category,
                    RelationCategory::Calls | RelationCategory::References
                )
        }),
        "neighborhood should exclude example demo callers from library BasicAuth queries"
    );
}
