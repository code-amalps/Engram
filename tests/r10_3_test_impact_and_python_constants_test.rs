use std::fs;
use std::path::Path;

use engram::analyzer::parse_file_ast;
use engram::ast_deps::{TestFileRole, classify_test_role};
use engram::impact::{ImpactCategory, compute_impact_cone};
use engram::knowledge_graph::{
    KnowledgeGraphIndex, NodeCategory, RelationCategory, ResolutionStatus, TestImpactTier,
    open_graph_db, sync_knowledge_graph,
};
use engram::storage::db;

struct TempRepo {
    path: std::path::PathBuf,
}

impl TempRepo {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{prefix}_{}", uuid::Uuid::new_v4()));
        if dir.exists() {
            let _ = fs::remove_dir_all(&dir);
        }
        fs::create_dir_all(&dir).unwrap();
        Self { path: dir }
    }

    fn write(&self, rel: &str, content: &str) {
        let full = self.path.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(full, content).unwrap();
    }

    fn delete(&self, rel: &str) {
        let full = self.path.join(rel);
        if full.exists() {
            fs::remove_file(full).unwrap();
        }
    }

    fn root(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn test_r10_3_test_role_classification_matrix() {
    assert_eq!(
        classify_test_role("tests/test_auth.py"),
        TestFileRole::TestSuite
    );
    assert_eq!(
        classify_test_role("tests/unit/auth_test.py"),
        TestFileRole::TestSuite
    );
    assert_eq!(
        classify_test_role("tests/math_test.rs"),
        TestFileRole::TestSuite
    );
    assert_eq!(
        classify_test_role("src/app.spec.ts"),
        TestFileRole::TestSuite
    );
    assert_eq!(
        classify_test_role("src/utils.test.tsx"),
        TestFileRole::TestSuite
    );
    assert_eq!(
        classify_test_role("src/test/java/com/ex/CalcTest.java"),
        TestFileRole::TestSuite
    );
    assert_eq!(
        classify_test_role("dotnet/Tests/CartTests.cs"),
        TestFileRole::TestSuite
    );

    assert_eq!(
        classify_test_role("tests/conftest.py"),
        TestFileRole::SharedFixtureOrHelper
    );
    assert_eq!(
        classify_test_role("tests/helpers/factory.py"),
        TestFileRole::SharedFixtureOrHelper
    );
    assert_eq!(
        classify_test_role("tests/fixtures/users.py"),
        TestFileRole::SharedFixtureOrHelper
    );
    assert_eq!(
        classify_test_role("tests/__init__.py"),
        TestFileRole::SharedFixtureOrHelper
    );
    assert_eq!(
        classify_test_role("tests/common/mod.rs"),
        TestFileRole::SharedFixtureOrHelper
    );

    assert_eq!(
        classify_test_role("contest/runner.py"),
        TestFileRole::Production
    );
    assert_eq!(
        classify_test_role("attestation/service.py"),
        TestFileRole::Production
    );
    assert_eq!(
        classify_test_role("latest_report.py"),
        TestFileRole::Production
    );
    assert_eq!(
        classify_test_role("src/click/decorators.py"),
        TestFileRole::Production
    );
    assert_eq!(classify_test_role("api/views.py"), TestFileRole::Production);
}

#[test]
fn test_r10_3_imports_never_cloned_to_tests_and_prod_callers_never_test() {
    let repo = TempRepo::new("engram_r10_3_no_clone");
    repo.write("config/__init__.py", "");
    repo.write("config/settings.py", "TOKEN_TTL_SECONDS = 900\n");
    repo.write("auth/__init__.py", "");
    repo.write(
        "auth/tokens.py",
        r#"from config.settings import TOKEN_TTL_SECONDS

def issue_token(user_id: int) -> str:
    return f"tok_{user_id}_{TOKEN_TTL_SECONDS}"

def revoke_token(tok: str) -> bool:
    return bool(tok)
"#,
    );
    repo.write("api/__init__.py", "");
    repo.write(
        "api/views.py",
        r#"from auth.tokens import issue_token

def login_endpoint(uid: int) -> str:
    return issue_token(uid)
"#,
    );
    repo.write("contest/__init__.py", "");
    repo.write(
        "contest/runner.py",
        r#"from auth.tokens import revoke_token

def run_contest() -> bool:
    return revoke_token("abc")
"#,
    );
    repo.write(
        "tests/conftest.py",
        r#"def helper_user_id() -> int:
    return 42
"#,
    );
    repo.write(
        "tests/test_auth.py",
        r#"from auth.tokens import issue_token
from api.views import login_endpoint
from tests.conftest import helper_user_id

def test_issue():
    assert issue_token(helper_user_id()).startswith("tok_42")
"#,
    );

    engram::analyzer::analyze(repo.root()).unwrap();
    sync_knowledge_graph(repo.root(), true).unwrap();

    let conn = open_graph_db(repo.root()).unwrap();
    let idx = KnowledgeGraphIndex::load_from_db(&conn).unwrap();

    // Production path with "test" substring & helper file must NOT have NodeCategory::Test
    let contest_node = idx.nodes_by_id.get("file:contest/runner.py").unwrap();
    assert_eq!(contest_node.category, NodeCategory::File);
    let conftest_node = idx.nodes_by_id.get("file:tests/conftest.py").unwrap();
    assert_eq!(conftest_node.category, NodeCategory::File);
    assert_eq!(
        conftest_node
            .metadata
            .get("is_test_helper")
            .and_then(|v| v.as_bool()),
        Some(true)
    );

    // Unused import from test_auth -> api/views.py MUST NOT emit TESTS edge
    let all_edges: Vec<_> = idx.outgoing.values().flatten().collect();
    assert!(
        !all_edges.iter().any(|e| {
            e.category == RelationCategory::Tests
                && e.source_id == "file:tests/test_auth.py"
                && e.target_id.contains("api/views.py")
        }),
        "bare unused import must not emit TESTS edge to api/views.py"
    );

    // Sibling unexercised function revoke_token must NOT be falsely covered by test_auth.py
    let revoke_impact = idx.impact("auth/tokens.py::revoke_token", 4);
    assert!(
        !revoke_impact
            .exercised_tests
            .contains(&"tests/test_auth.py".to_string()),
        "unexercised sibling symbol revoke_token must not inherit tests/test_auth.py"
    );

    // Exercised issue_token MUST cover tests/test_auth.py directly and without duplicates
    let issue_impact = idx.impact("auth/tokens.py::issue_token", 4);
    assert_eq!(
        issue_impact.exercised_tests,
        vec!["tests/test_auth.py".to_string()]
    );

    // SQLite impact_cone for issue_token must NEVER classify production caller api/views.py as Test
    let sconn = db(repo.root()).unwrap();
    let cone = compute_impact_cone(&sconn, repo.root(), "auth/tokens.py::issue_token", 3).unwrap();
    assert!(
        !cone
            .test_entities
            .iter()
            .any(|e| e.path.contains("api/views.py")),
        "production caller api/views.py must NEVER be categorized as ImpactCategory::Test: {:?}",
        cone.test_entities
    );
    assert!(
        cone.caller_entities
            .iter()
            .any(|e| e.path.contains("api/views.py") && e.category == ImpactCategory::Caller),
        "api/views.py should remain a production Caller: {:?}",
        cone.caller_entities
    );
}

#[test]
fn test_r10_3_hierarchical_test_impact_tiers() {
    let repo = TempRepo::new("engram_r10_3_tiers");
    repo.write("core/__init__.py", "");
    repo.write(
        "core/billing.py",
        r#"def charge_card(amount: int) -> str:
    return f"ok:{amount}"
"#,
    );
    repo.write(
        "core/checkout.py",
        r#"from core.billing import charge_card

def complete_checkout(total: int) -> str:
    return charge_card(total)
"#,
    );
    repo.write(
        "core/legacy.py",
        r#"def legacy_noop() -> None:
    return None
"#,
    );
    repo.write(
        "core/unrelated.py",
        r#"def separate_feature() -> int:
    return 7
"#,
    );
    repo.write(
        "tests/conftest.py",
        r#"from core.billing import charge_card

def fixture_charge() -> str:
    return charge_card(10)
"#,
    );
    repo.write(
        "tests/test_direct_billing.py",
        r#"from core.billing import charge_card as run_charge

def test_charge():
    assert run_charge(50) == "ok:50"
"#,
    );
    repo.write(
        "tests/test_checkout_indirect.py",
        r#"from core.checkout import complete_checkout

def test_checkout():
    assert complete_checkout(99) == "ok:99"
"#,
    );
    repo.write(
        "tests/test_shared_fixture_consumer.py",
        r#"from tests.conftest import fixture_charge

def test_via_fixture():
    assert fixture_charge() == "ok:10"
"#,
    );
    repo.write(
        "tests/test_legacy.py",
        r#"def test_smoke_name_only():
    assert True
"#,
    );
    repo.write(
        "tests/test_unrelated.py",
        r#"from core.unrelated import separate_feature

def test_sep():
    assert separate_feature() == 7
"#,
    );

    sync_knowledge_graph(repo.root(), true).unwrap();
    let conn = open_graph_db(repo.root()).unwrap();
    let idx = KnowledgeGraphIndex::load_from_db(&conn).unwrap();

    let billing_tiers = idx.classify_test_impact("core/billing.py::charge_card", 5);
    assert_eq!(
        billing_tiers.direct_tests,
        vec!["tests/test_direct_billing.py".to_string()]
    );
    assert!(
        billing_tiers
            .indirect_tests
            .contains(&"tests/test_checkout_indirect.py".to_string()),
        "caller-chain test must be Indirect: {:?}",
        billing_tiers
    );
    assert!(
        billing_tiers
            .shared_integration_tests
            .contains(&"tests/test_shared_fixture_consumer.py".to_string()),
        "conftest helper consumer must be SharedIntegration: {:?}",
        billing_tiers
    );
    assert!(
        !billing_tiers
            .classified_hits
            .iter()
            .any(|h| h.test_path == "tests/test_unrelated.py")
    );

    // Weak naming fallback still works when a test matches stem with no calls
    let legacy_tiers = idx.classify_test_impact("core/legacy.py", 3);
    assert_eq!(
        legacy_tiers.weak_naming_tests,
        vec!["tests/test_legacy.py".to_string()]
    );
    assert_eq!(
        legacy_tiers.classified_hits[0].tier,
        TestImpactTier::WeakNamingHeuristic
    );
}

#[test]
fn test_r10_3_python_constant_extraction_and_exclusions() {
    let repo = TempRepo::new("engram_r10_3_const_extract");
    let src = r#"TOKEN_TTL_SECONDS = 900
DEFAULT_REGION = "ap-south-1"
MAX_RETRIES: int = 5
max_backoff: int = 30
CHAIN_A = CHAIN_B = 10
HOST, PORT = "127.0.0.1", 8080
ALLOWED_ROLES = {"admin", "user"}
PORTS = [80, 443]
DEFAULTS = {"k": 1}
DUP_CONST = 1
DUP_CONST = 2

__all__ = ["TOKEN_TTL_SECONDS"]

ALIAS_TARGET = HelperClass
logger = build_logger()

if True:
    CONDITIONAL_CONST = 99

class ServiceConfig:
    CLASS_ATTR = 123

    def __init__(self):
        self.INSTANCE_ATTR = 456

def worker(PARAM_X: int = 1):
    LOCAL_CONST = 789
    ITEMS = [x for x in range(3)]
    return LOCAL_CONST + PARAM_X + len(ITEMS)
"#;
    repo.write("settings.py", src);
    let parsed = parse_file_ast(repo.root(), "settings.py", src.as_bytes(), "head").unwrap();

    let const_names: Vec<&str> = parsed
        .symbols
        .iter()
        .filter(|s| s.kind == "CONSTANT")
        .map(|s| s.name.as_str())
        .collect();

    for expected in [
        "TOKEN_TTL_SECONDS",
        "DEFAULT_REGION",
        "MAX_RETRIES",
        "max_backoff",
        "CHAIN_A",
        "CHAIN_B",
        "HOST",
        "PORT",
        "ALLOWED_ROLES",
        "PORTS",
        "DEFAULTS",
        "DUP_CONST",
    ] {
        assert!(
            const_names.contains(&expected),
            "expected constant {expected} in {const_names:?}"
        );
    }

    // Deduplicated per file
    assert_eq!(const_names.iter().filter(|&&n| n == "DUP_CONST").count(), 1);

    // Exclusions
    for excluded in [
        "__all__",
        "ALIAS_TARGET",
        "logger",
        "CONDITIONAL_CONST",
        "CLASS_ATTR",
        "INSTANCE_ATTR",
        "PARAM_X",
        "LOCAL_CONST",
        "ITEMS",
    ] {
        assert!(
            !const_names.contains(&excluded),
            "non-constant {excluded} must NOT be indexed as CONSTANT: {const_names:?}"
        );
    }
}

#[test]
fn test_r10_3_python_constant_resolution_matrix_and_exclusions() {
    let repo = TempRepo::new("engram_r10_3_const_res");
    repo.write("config/__init__.py", "");
    repo.write(
        "config/settings.py",
        r#"TOKEN_TTL_SECONDS = 900
MAX_RETRIES = 5
max_backoff: int = 30
"#,
    );
    repo.write(
        "config/reexports.py",
        "from .settings import TOKEN_TTL_SECONDS as EXPORTED_TTL\n",
    );
    repo.write(
        "consumers/use_cases.py",
        r#"from config.settings import TOKEN_TTL_SECONDS
from config.settings import TOKEN_TTL_SECONDS as TTL_SEC
from config.reexports import EXPORTED_TTL
from config.settings import max_backoff
import config.settings
import config.settings as cfg
from missing_pkg import MISSING_CONST
import os

SAME_FILE_LIMIT = 42

def take_kw(TOKEN_TTL_SECONDS=1, ttl=0):
    return TOKEN_TTL_SECONDS + ttl

def resolve_all():
    a = TOKEN_TTL_SECONDS
    b = TTL_SEC
    c = config.settings.MAX_RETRIES
    d = cfg.MAX_RETRIES
    e = EXPORTED_TTL
    f = max_backoff
    g = SAME_FILE_LIMIT
    h = take_kw(TOKEN_TTL_SECONDS=10)
    i = take_kw(ttl=TOKEN_TTL_SECONDS)
    j = MISSING_CONST
    k = os.MAX_PATH if hasattr(os, "MAX_PATH") else 0
    return a + b + c + d + e + f + g + h + i + j + k

def shadowed_param(TOKEN_TTL_SECONDS=1):
    return TOKEN_TTL_SECONDS

def aug_shadow():
    TOKEN_TTL_SECONDS = 1
    TOKEN_TTL_SECONDS += 2
    return TOKEN_TTL_SECONDS

def reassigned():
    TOKEN_TTL_SECONDS = 99
    return TOKEN_TTL_SECONDS
"#,
    );

    sync_knowledge_graph(repo.root(), true).unwrap();
    let conn = open_graph_db(repo.root()).unwrap();
    let idx = KnowledgeGraphIndex::load_from_db(&conn).unwrap();

    let all_edges: Vec<_> = idx.outgoing.values().flatten().collect();

    // No constant should ever produce CALLS edge
    assert!(
        !all_edges
            .iter()
            .any(|e| e.category == RelationCategory::Calls
                && e.target_id.contains("TOKEN_TTL_SECONDS")),
        "constant reference must emit REFERENCES, never CALLS"
    );

    // Target constant symbols exist
    let ttl_id = idx
        .nodes_by_id
        .values()
        .find(|n| n.label == "TOKEN_TTL_SECONDS" && n.relative_path == "config/settings.py")
        .unwrap()
        .id
        .clone();
    let retries_id = idx
        .nodes_by_id
        .values()
        .find(|n| n.label == "MAX_RETRIES" && n.relative_path == "config/settings.py")
        .unwrap()
        .id
        .clone();
    let backoff_id = idx
        .nodes_by_id
        .values()
        .find(|n| n.label == "max_backoff" && n.relative_path == "config/settings.py")
        .unwrap()
        .id
        .clone();

    let resolve_all_id = idx
        .nodes_by_id
        .values()
        .find(|n| n.label == "resolve_all" && n.relative_path == "consumers/use_cases.py")
        .unwrap()
        .id
        .clone();

    // Direct, aliased, re-exported, typed lowercase resolved to target constants
    assert!(all_edges.iter().any(|e| {
        e.source_id == resolve_all_id
            && e.target_id == ttl_id
            && e.category == RelationCategory::References
    }));
    assert!(all_edges.iter().any(|e| {
        e.source_id == resolve_all_id
            && e.target_id == retries_id
            && e.category == RelationCategory::References
    }));
    assert!(all_edges.iter().any(|e| {
        e.source_id == resolve_all_id
            && e.target_id == backoff_id
            && e.category == RelationCategory::References
    }));

    // Shadowed parameter / local assignment / augmented assignment must NOT resolve to config/settings.py::TOKEN_TTL_SECONDS
    for shadowed_fn in ["shadowed_param", "aug_shadow", "reassigned"] {
        let fn_id = idx
            .nodes_by_id
            .values()
            .find(|n| n.label == shadowed_fn && n.relative_path == "consumers/use_cases.py")
            .unwrap()
            .id
            .clone();
        assert!(
            !all_edges
                .iter()
                .any(|e| e.source_id == fn_id && e.target_id == ttl_id),
            "{shadowed_fn} must NOT resolve to external TOKEN_TTL_SECONDS"
        );
    }

    // Keyword arg name `take_kw(TOKEN_TTL_SECONDS=10)` must NOT create ref edge on keyword name line
    let use_src = fs::read_to_string(repo.root().join("consumers/use_cases.py")).unwrap();
    let parsed = parse_file_ast(
        repo.root(),
        "consumers/use_cases.py",
        use_src.as_bytes(),
        "head",
    )
    .unwrap();
    let kw_line = use_src
        .lines()
        .position(|l| l.contains("h = take_kw(TOKEN_TTL_SECONDS=10)"))
        .unwrap()
        + 1;
    assert!(
        !parsed
            .python_refs
            .iter()
            .any(|r| r.line == kw_line && r.ref_name == "TOKEN_TTL_SECONDS"),
        "keyword argument name must not emit PythonRefSite on line {kw_line}"
    );

    // Unresolved missing import stays unresolved
    assert!(all_edges.iter().any(|e| {
        e.source_id == resolve_all_id
            && e.target_id.contains("MISSING_CONST")
            && e.provenance.resolution_status == ResolutionStatus::Unresolved
    }));
}

#[test]
fn test_r10_3_constant_impact_propagation_and_persistence_incremental() {
    let repo = TempRepo::new("engram_r10_3_const_persist");
    repo.write("config/__init__.py", "");
    repo.write("config/settings.py", "TOKEN_TTL_SECONDS = 900\n");
    repo.write("auth/__init__.py", "");
    repo.write(
        "auth/tokens.py",
        r#"from config.settings import TOKEN_TTL_SECONDS as TTL_SEC

def issue_token(uid: int) -> int:
    return uid + TTL_SEC
"#,
    );
    repo.write(
        "tests/test_auth.py",
        r#"from auth.tokens import issue_token

def test_issue():
    assert issue_token(1) == 901
"#,
    );
    repo.write("tests/test_other.py", "def test_ok():\n    assert 1 == 1\n");

    sync_knowledge_graph(repo.root(), true).unwrap();
    {
        let conn = open_graph_db(repo.root()).unwrap();
        let idx = KnowledgeGraphIndex::load_from_db(&conn).unwrap();
        let rep = idx.impact("config/settings.py::TOKEN_TTL_SECONDS", 5);
        assert!(
            rep.affected_files.contains(&"auth/tokens.py".to_string()),
            "impact must propagate from constant to auth/tokens.py: {:?}",
            rep
        );
        assert!(
            rep.indirect_tests
                .contains(&"tests/test_auth.py".to_string()),
            "2-hop impact must propagate from constant via issue_token to tests/test_auth.py indirect_tests: {:?}",
            rep
        );
        assert!(
            !rep.exercised_tests
                .contains(&"tests/test_auth.py".to_string()),
            "indirect caller test must not be mislabeled as direct exercised_tests: {:?}",
            rep
        );
        assert!(
            !rep.exercised_tests
                .contains(&"tests/test_other.py".to_string())
        );
        assert!(
            !rep.indirect_tests
                .contains(&"tests/test_other.py".to_string())
        );
    }

    // Reopen persisted DB without rebuilding & modify source incrementally
    repo.write("api/__init__.py", "");
    repo.write(
        "api/views.py",
        r#"from config.settings import TOKEN_TTL_SECONDS

def ttl_view() -> int:
    return TOKEN_TTL_SECONDS
"#,
    );
    sync_knowledge_graph(repo.root(), false).unwrap();

    let conn_inc = open_graph_db(repo.root()).unwrap();
    let idx_inc = KnowledgeGraphIndex::load_from_db(&conn_inc).unwrap();
    let rep_inc = idx_inc.impact("config/settings.py::TOKEN_TTL_SECONDS", 5);
    assert!(rep_inc.affected_files.contains(&"api/views.py".to_string()));

    // Delete api/views.py -> stale edge cleanup
    repo.delete("api/views.py");
    sync_knowledge_graph(repo.root(), false).unwrap();
    let conn_del = open_graph_db(repo.root()).unwrap();
    let idx_del = KnowledgeGraphIndex::load_from_db(&conn_del).unwrap();
    let rep_del = idx_del.impact("config/settings.py::TOKEN_TTL_SECONDS", 5);
    assert!(!rep_del.affected_files.contains(&"api/views.py".to_string()));
}

#[test]
fn test_r10_3_non_python_languages_and_contest_isolation() {
    let repo = TempRepo::new("engram_r10_3_non_py");
    repo.write(
        "Cargo.toml",
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    repo.write("src/lib.rs", "pub mod math;\npub mod contest;\n");
    repo.write(
        "src/math.rs",
        "pub fn add(a: i32, b: i32) -> i32 { a + b }\n",
    );
    repo.write(
        "src/contest.rs",
        "pub fn score(x: i32) -> i32 { crate::math::add(x, 1) }\n",
    );
    repo.write(
        "tests/math_test.rs",
        "#[test]\nfn it_adds() { assert_eq!(demo::math::add(1, 2), 3); }\n",
    );

    sync_knowledge_graph(repo.root(), true).unwrap();
    let conn = open_graph_db(repo.root()).unwrap();
    let idx = KnowledgeGraphIndex::load_from_db(&conn).unwrap();

    assert_eq!(
        idx.nodes_by_id.get("file:src/contest.rs").unwrap().category,
        NodeCategory::File
    );
    assert_eq!(
        idx.nodes_by_id
            .get("file:tests/math_test.rs")
            .unwrap()
            .category,
        NodeCategory::Test
    );
    let rep = idx.impact("src/math.rs", 3);
    assert!(
        rep.exercised_tests
            .contains(&"tests/math_test.rs".to_string())
    );
    assert!(!rep.exercised_tests.contains(&"src/contest.rs".to_string()));
}
