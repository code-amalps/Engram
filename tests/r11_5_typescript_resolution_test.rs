use engram::impact::compute_impact_cone;
use engram::knowledge_graph::{
    KnowledgeGraphIndex, RelationCategory, open_graph_db, sync_knowledge_graph,
};
use engram::storage::db;
use std::fs;
use std::path::{Path, PathBuf};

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

#[test]
fn test_r11_5_d1_same_symbol_two_modules_v3_v4_no_collision() {
    let ws = setup_repo(
        "r11_5_d1_v3_v4",
        &[
            (
                "package.json",
                r#"{ "name": "zod-fixture", "version": "1.0.0" }"#,
            ),
            (
                "packages/zod/src/v3/ZodError.ts",
                r#"export class ZodError extends Error {
    static create(issues: unknown[]) { return new ZodError(); }
}
"#,
            ),
            (
                "packages/zod/src/v3/types.ts",
                r#"import { ZodError } from "./ZodError.js";
export function makeV3Error() {
    return new ZodError();
}
"#,
            ),
            (
                "packages/zod/src/v3/tests/error.test.ts",
                r#"import { ZodError } from "../ZodError.js";
export function runV3Test() {
    return new ZodError();
}
"#,
            ),
            (
                "packages/zod/src/v4/classic/errors.ts",
                r#"export interface ZodError {
    issues: string[];
}
export function makeV4Error(): ZodError {
    return { issues: [] };
}
"#,
            ),
            (
                "packages/zod/src/v4/classic/parse.ts",
                r#"import { type ZodError, makeV4Error } from "./errors.js";
export function parseV4(): ZodError {
    return makeV4Error();
}
"#,
            ),
            (
                "packages/zod/src/v4/classic/tests/error.test.ts",
                r#"import { type ZodError, makeV4Error } from "../errors.js";
export function runV4Test(): ZodError {
    return makeV4Error();
}
"#,
            ),
        ],
    );

    let kg_conn = open_graph_db(ws.path()).expect("open_graph_db");
    let idx = KnowledgeGraphIndex::load_from_db(&kg_conn).expect("load_from_db");

    // 1. Module-scoped lookup targeting v3 (suffix path::sym AND --file scope helper) must stay isolated to v3
    let v3_qual = idx.impact("v3/ZodError.ts::ZodError", 2);
    assert!(!v3_qual.ambiguous);
    assert!(
        v3_qual
            .exercised_tests
            .contains(&"packages/zod/src/v3/tests/error.test.ts".to_string()),
        "v3/ZodError.ts::ZodError should hit v3 error.test.ts: {:?}",
        v3_qual.exercised_tests
    );
    assert!(
        !v3_qual
            .exercised_tests
            .contains(&"packages/zod/src/v4/classic/tests/error.test.ts".to_string()),
        "v3 lookup must never include v4 test: {:?}",
        v3_qual.exercised_tests
    );
    assert!(
        !v3_qual.affected_files.iter().any(|p| p.contains("/v4/")),
        "v3 lookup must never impact v4 files: {:?}",
        v3_qual.affected_files
    );

    let v3_scoped = idx.impact_with_scope("ZodError", Some("packages/zod/src/v3/ZodError.ts"), 2);
    assert!(!v3_scoped.ambiguous);
    assert!(
        v3_scoped
            .affected_files
            .contains(&"packages/zod/src/v3/types.ts".to_string())
    );
    assert!(!v3_scoped.affected_files.iter().any(|p| p.contains("/v4/")));

    // 2. Full path::sym AND --file scope lookup targeting v4 must stay isolated to v4
    let v4_scoped =
        idx.impact_with_scope("ZodError", Some("packages/zod/src/v4/classic/errors.ts"), 2);
    assert!(!v4_scoped.ambiguous);
    assert!(
        v4_scoped
            .exercised_tests
            .contains(&"packages/zod/src/v4/classic/tests/error.test.ts".to_string()),
        "v4 lookup should hit v4 error.test.ts: {:?}",
        v4_scoped.exercised_tests
    );
    assert!(
        !v4_scoped.affected_files.iter().any(|p| p.contains("/v3/")),
        "v4 lookup must never impact v3 files: {:?}",
        v4_scoped.affected_files
    );

    // 3. Unqualified lookup when ZodError exists in v3 and v4 must explicitly report ambiguity and NOT mix v3 and v4 results
    let unq = idx.impact("ZodError", 2);
    assert!(
        unq.ambiguous,
        "Unqualified ZodError across v3 and v4 must set ambiguous=true: {:?}",
        unq
    );
    assert!(
        unq.ambiguous_candidates.len() >= 2
            && unq
                .ambiguous_candidates
                .iter()
                .any(|c| c.contains("v3/ZodError.ts::ZodError"))
            && unq
                .ambiguous_candidates
                .iter()
                .any(|c| c.contains("v4/classic/errors.ts::ZodError")),
        "Expected v3 & v4 candidates, got {:?}",
        unq.ambiguous_candidates
    );
    assert!(unq.exercised_tests.is_empty());
    assert!(unq.affected_files.is_empty());

    let unq_edges = idx.neighborhood("ZodError", 1, 50);
    assert!(
        unq_edges.is_empty(),
        "Ambiguous unqualified neighborhood must not silently merge v3 and v4 edges: {:?}",
        unq_edges
    );
    let v3_edges =
        idx.neighborhood_with_scope("ZodError", Some("packages/zod/src/v3/ZodError.ts"), 1, 50);
    assert!(
        v3_edges
            .iter()
            .any(|e| e.target_id.contains("packages/zod/src/v3/ZodError.ts")),
        "Scoped neighborhood must return v3 edges"
    );
    assert!(
        !v3_edges
            .iter()
            .any(|e| e.source_id.contains("/v4/") || e.target_id.contains("/v4/")),
        "Scoped v3 neighborhood must not leak v4 edges"
    );

    // 4. impact.rs compute_impact_cone must also enforce ambiguity on unqualified ZodError
    let sconn = db(ws.path()).expect("db");
    let cone_err = compute_impact_cone(&sconn, ws.path(), "ZodError", 2);
    assert!(
        cone_err.is_err(),
        "Unqualified ZodError in compute_impact_cone must explicitly fail as ambiguous"
    );
    let cone_v3 = compute_impact_cone(
        &sconn,
        ws.path(),
        "packages/zod/src/v3/ZodError.ts::ZodError",
        2,
    )
    .expect("scoped v3 impact cone");
    assert_eq!(
        cone_v3.target_file.as_deref(),
        Some("packages/zod/src/v3/ZodError.ts")
    );
}

#[test]
fn test_r11_5_d1_classic_vs_mini_coerce_string_no_collision() {
    let ws = setup_repo(
        "r11_5_d1_classic_mini",
        &[
            (
                "package.json",
                r#"{ "name": "zod-coerce-fixture", "version": "1.0.0" }"#,
            ),
            (
                "packages/zod/src/v4/classic/coerce.ts",
                r#"export function string(params?: unknown) {
    return { variant: "classic", params };
}
"#,
            ),
            (
                "packages/zod/src/v4/classic/index.ts",
                r#"export * as coerce from "./coerce.js";
"#,
            ),
            (
                "packages/zod/src/v4/classic/tests/coerce.test.ts",
                r#"import * as z from "../index.js";
export function testClassicCoerce() {
    return z.coerce.string();
}
"#,
            ),
            (
                "packages/zod/src/v4/mini/coerce.ts",
                r#"export function string(params?: unknown) {
    return { variant: "mini", params };
}
"#,
            ),
            (
                "packages/zod/src/v4/mini/index.ts",
                r#"export * as coerce from "./coerce.js";
"#,
            ),
            (
                "packages/zod/src/v4/mini/tests/index.test.ts",
                r#"import * as z from "../index.js";
export function testMiniCoerce() {
    return z.coerce.string();
}
"#,
            ),
        ],
    );

    let kg_conn = open_graph_db(ws.path()).expect("open_graph_db");
    let idx = KnowledgeGraphIndex::load_from_db(&kg_conn).expect("load_from_db");

    // Variant-qualified dotted lookups and path::coerce.string lookups must resolve to exact variant
    let classic_path_sym = idx.impact("packages/zod/src/v4/classic/coerce.ts::coerce.string", 2);
    assert!(
        classic_path_sym
            .exercised_tests
            .contains(&"packages/zod/src/v4/classic/tests/coerce.test.ts".to_string()),
        "classic coerce.test.ts expected: {:?}",
        classic_path_sym.exercised_tests
    );
    assert!(
        !classic_path_sym
            .exercised_tests
            .contains(&"packages/zod/src/v4/mini/tests/index.test.ts".to_string()),
        "classic query must never hit mini/tests/index.test.ts: {:?}",
        classic_path_sym.exercised_tests
    );

    let classic_variant = idx.impact("v4/classic/coerce.string", 2);
    assert!(
        classic_variant
            .exercised_tests
            .contains(&"packages/zod/src/v4/classic/tests/coerce.test.ts".to_string())
    );
    assert!(
        !classic_variant
            .exercised_tests
            .contains(&"packages/zod/src/v4/mini/tests/index.test.ts".to_string())
    );

    let mini_variant = idx.impact("v4/mini/coerce.string", 2);
    assert!(
        mini_variant
            .exercised_tests
            .contains(&"packages/zod/src/v4/mini/tests/index.test.ts".to_string())
    );
    assert!(
        !mini_variant
            .exercised_tests
            .contains(&"packages/zod/src/v4/classic/tests/coerce.test.ts".to_string())
    );

    // Unqualified "coerce.string" spans two distinct modules (classic & mini) -> explicit ambiguity
    let unq = idx.impact("coerce.string", 2);
    assert!(
        unq.ambiguous && unq.ambiguous_candidates.len() >= 2,
        "Unqualified coerce.string spanning classic & mini must report explicit ambiguity: {:?}",
        unq
    );
    assert!(
        unq.exercised_tests.is_empty(),
        "Ambiguous unqualified coerce.string must not merge classic+mini: {:?}",
        unq.exercised_tests
    );

    // compute_impact_cone on qualified classic::coerce.string must succeed without merging mini!
    let sconn = db(ws.path()).expect("db");
    let cone_classic = compute_impact_cone(
        &sconn,
        ws.path(),
        "packages/zod/src/v4/classic/coerce.ts::coerce.string",
        2,
    )
    .expect("scoped coerce.string impact cone");
    assert_eq!(
        cone_classic.target_file.as_deref(),
        Some("packages/zod/src/v4/classic/coerce.ts")
    );
    assert!(
        !cone_classic
            .all_affected_paths()
            .iter()
            .any(|p| p.contains("/mini/")),
        "Scoped classic coerce.string cone must not leak mini/: {:?}",
        cone_classic.all_affected_paths()
    );
    let cone_unq = compute_impact_cone(&sconn, ws.path(), "coerce.string", 2);
    assert!(
        cone_unq.is_err(),
        "Unqualified coerce.string in compute_impact_cone must error as ambiguous"
    );
}

#[test]
fn test_r11_5_d1_unambiguous_and_legitimate_cross_module_lookup_preserved() {
    let ws = setup_repo(
        "r11_5_d1_unambiguous",
        &[
            (
                "src/core/unique.ts",
                "export function computeDigest(s: string) { return s.length; }\n",
            ),
            (
                "src/api/handler.ts",
                "import { computeDigest } from '../core/unique.js';\nexport function handleReq(s: string) { return computeDigest(s); }\n",
            ),
            (
                "src/tests/unique.test.ts",
                "import { computeDigest } from '../core/unique.js';\nexport function testDigest() { return computeDigest('abc'); }\n",
            ),
            (
                "src/core/json_processors.ts",
                "export function toJSONSchema(x: unknown) { return { x }; }\n",
            ),
            (
                "src/classic/schemas.ts",
                "import { toJSONSchema } from '../core/json_processors.js';\nexport class ZodType {\n    toJSONSchema() { return toJSONSchema(this); }\n}\n",
            ),
        ],
    );

    let kg_conn = open_graph_db(ws.path()).expect("open_graph_db");
    let idx = KnowledgeGraphIndex::load_from_db(&kg_conn).expect("load_from_db");

    let imp = idx.impact("computeDigest", 2);
    assert!(!imp.ambiguous);
    assert!(imp.ambiguous_candidates.is_empty());
    assert!(
        imp.affected_files
            .contains(&"src/api/handler.ts".to_string())
    );
    assert!(
        imp.exercised_tests
            .contains(&"src/tests/unique.test.ts".to_string())
    );

    let edges = idx.neighborhood("computeDigest", 1, 20);
    assert!(!edges.is_empty());

    // Bare name `toJSONSchema` prefers top-level function over same-named method in both KG and impact cone.
    let to_json_imp = idx.impact("toJSONSchema", 2);
    assert!(!to_json_imp.ambiguous);
    let sconn = db(ws.path()).expect("db");
    let to_json_cone = compute_impact_cone(&sconn, ws.path(), "toJSONSchema", 2)
        .expect("bare toJSONSchema must prefer top-level function over class method");
    assert_eq!(
        to_json_cone.target_file.as_deref(),
        Some("src/core/json_processors.ts")
    );
}

#[test]
fn test_r11_5_d2_ts_constant_references_expressions_args_unused_and_local() {
    let ws = setup_repo(
        "r11_5_d2_ts_constants",
        &[
            (
                "packages/zod/src/v4/core/registries.ts",
                r#"export class $ZodRegistry<T = unknown> {
    get(k: unknown): T | undefined { return undefined; }
}
export const globalRegistry = new $ZodRegistry();
"#,
            ),
            (
                "packages/zod/src/v4/classic/from-json-schema.ts",
                r#"import { type $ZodRegistry, globalRegistry } from "../core/registries.js";
export function convertFromJsonSchema(params?: { registry?: $ZodRegistry }) {
    return { registry: params?.registry ?? globalRegistry };
}
"#,
            ),
            (
                "packages/zod/src/v4/core/to-json-schema.ts",
                r#"import { type $ZodRegistry, globalRegistry } from "./registries.js";
function acceptRegistry(r: $ZodRegistry) { return r; }
export function initializeContext(params?: { metadata?: $ZodRegistry }) {
    const first = acceptRegistry(globalRegistry);
    const second = params?.metadata ?? globalRegistry;
    return { metadataRegistry: second, first };
}
"#,
            ),
            (
                "packages/zod/src/v4/core/unused_const_import.ts",
                r#"import { globalRegistry } from "./registries.js";
export function unrelatedHelper(x: number) {
    return x + 1;
}
"#,
            ),
            (
                "packages/zod/src/v4/core/shadowed_const.ts",
                r#"import { globalRegistry } from "./registries.js";
export function usesShadowParam(globalRegistry: number) {
    return globalRegistry * 2;
}
"#,
            ),
            (
                "packages/zod/src/v4/core/local_const.ts",
                r#"const LOCAL_LIMIT = 42;
export function readLocalLimit() {
    return LOCAL_LIMIT + 1;
}
"#,
            ),
        ],
    );

    let kg_conn = open_graph_db(ws.path()).expect("open_graph_db");
    let idx = KnowledgeGraphIndex::load_from_db(&kg_conn).expect("load_from_db");

    // 1. Both from-json-schema.ts and to-json-schema.ts must emit REFERENCES edges to globalRegistry
    let imp = idx.impact("packages/zod/src/v4/core/registries.ts::globalRegistry", 2);
    assert!(
        imp.affected_files
            .contains(&"packages/zod/src/v4/classic/from-json-schema.ts".to_string()),
        "from-json-schema.ts must appear in globalRegistry impact: {:?}",
        imp.affected_files
    );
    assert!(
        imp.affected_files
            .contains(&"packages/zod/src/v4/core/to-json-schema.ts".to_string()),
        "to-json-schema.ts must appear in globalRegistry impact: {:?}",
        imp.affected_files
    );

    // 2. Unused import MUST NOT create a false REFERENCES edge
    assert!(
        !imp.affected_files
            .contains(&"packages/zod/src/v4/core/unused_const_import.ts".to_string()),
        "Unused import of globalRegistry must NOT emit REFERENCES edge: {:?}",
        imp.affected_files
    );

    // 3. Locally shadowed parameter MUST NOT create a false REFERENCES edge
    assert!(
        !imp.affected_files
            .contains(&"packages/zod/src/v4/core/shadowed_const.ts".to_string()),
        "Shadowed parameter named globalRegistry must NOT emit REFERENCES edge: {:?}",
        imp.affected_files
    );

    // 4. Multiple references inside initializeContext must deduplicate cleanly (no inflated edges)
    let reg_node_id = idx
        .resolve_node_ids("packages/zod/src/v4/core/registries.ts::globalRegistry")
        .into_iter()
        .next()
        .expect("globalRegistry node");
    let init_ctx_edges: Vec<_> = idx
        .incoming
        .get(&reg_node_id)
        .map(|v| {
            v.iter()
                .filter(|e| {
                    e.category == RelationCategory::References
                        && e.source_id
                            .contains("to-json-schema.ts::FUNCTION::initializeContext")
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    assert_eq!(
        init_ctx_edges.len(),
        1,
        "Multiple uses inside initializeContext must deduplicate to 1 REFERENCES edge, got {:?}",
        init_ctx_edges
    );

    // 5. Local same-file non-exported constant reference works
    let local_imp = idx.impact("packages/zod/src/v4/core/local_const.ts::LOCAL_LIMIT", 2);
    assert!(
        local_imp
            .affected_symbols
            .iter()
            .any(|s| s.contains("readLocalLimit")),
        "Local constant LOCAL_LIMIT should reference readLocalLimit: {:?}",
        local_imp.affected_symbols
    );
}

#[test]
fn test_r11_5_d2_same_constant_name_different_modules_no_collision() {
    let ws = setup_repo(
        "r11_5_d2_const_collision",
        &[
            ("src/mod_a.ts", "export const SHARED_TTL = 10;\n"),
            ("src/mod_b.ts", "export const SHARED_TTL = 99;\n"),
            (
                "src/consumer_a.ts",
                "import { SHARED_TTL } from './mod_a.js';\nexport function readA() { return SHARED_TTL; }\n",
            ),
        ],
    );

    let kg_conn = open_graph_db(ws.path()).expect("open_graph_db");
    let idx = KnowledgeGraphIndex::load_from_db(&kg_conn).expect("load_from_db");

    let imp_a = idx.impact("src/mod_a.ts::SHARED_TTL", 2);
    assert!(
        imp_a
            .affected_files
            .contains(&"src/consumer_a.ts".to_string())
    );

    let imp_b = idx.impact("src/mod_b.ts::SHARED_TTL", 2);
    assert!(
        !imp_b
            .affected_files
            .contains(&"src/consumer_a.ts".to_string()),
        "mod_b.ts::SHARED_TTL must NOT collide with consumer_a.ts importing from mod_a.ts: {:?}",
        imp_b.affected_files
    );
}
