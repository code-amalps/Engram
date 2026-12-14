use std::fs;
use std::path::Path;

use engram::analyzer::{analyze, parse_file_ast};
use engram::guard;
use engram::impact::compute_impact_cone;
use engram::knowledge_graph::{
    KnowledgeGraphIndex, RelationCategory, ResolutionStatus, open_graph_db, sync_knowledge_graph,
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
fn test_r10_2_python_import_forms_and_aliases_preserved() {
    let repo = TempRepo::new("engram_r10_2_imports");
    repo.write("pkg/__init__.py", "");
    repo.write("pkg/sub.py", "def sub_fn():\n    return 1\n");
    repo.write("shared/__init__.py", "");
    repo.write(
        "shared/helpers.py",
        "def normalize(v: str) -> str:\n    return v.strip()\n",
    );
    repo.write("auth/__init__.py", "");
    repo.write(
        "auth/tokens.py",
        "def issue_token(u: int):\n    return str(u)\n",
    );
    repo.write(
        "p2/mod_a.py",
        "def compute_alpha():\n    return 1\ndef collide_fn():\n    return 2\n",
    );
    repo.write("p2/mod_b.py", "def compute_beta():\n    return 3\n");
    repo.write(
        "p2/consumer.py",
        r#"import requests as req_alias
import p2.mod_b as mb
import pkg.sub
from auth.tokens import issue_token as mint_token
from .mod_a import (
    compute_alpha as alpha_fn,
    collide_fn as col_a,
)
from . import mod_b as rel_mb
from ..shared.helpers import normalize as norm_fn

def run():
    a = alpha_fn()
    c = col_a()
    b = mb.compute_beta()
    b2 = rel_mb.compute_beta()
    s = pkg.sub.sub_fn()
    t = mint_token(1)
    n = norm_fn("hi")
    _r = req_alias.get("https://example.invalid")
    return (a, c, b, b2, s, t, n)
"#,
    );

    let src = fs::read(repo.root().join("p2/consumer.py")).unwrap();
    let parsed = parse_file_ast(repo.root(), "p2/consumer.py", &src, "head").unwrap();

    // Explicit typed PythonAliasRecord entries preserve local_name -> target_module/symbol without overloading target strings
    assert!(parsed.python_aliases.iter().any(|a| {
        a.local_name == "req_alias"
            && a.target_module == "requests"
            && a.target_symbol.is_none()
            && a.is_external
    }));
    assert!(parsed.python_aliases.iter().any(|a| {
        a.local_name == "mb"
            && a.target_module == "p2/mod_b.py"
            && a.target_symbol.is_none()
            && !a.is_external
    }));
    assert!(parsed.python_aliases.iter().any(|a| {
        a.local_name == "mint_token"
            && a.target_module == "auth/tokens.py"
            && a.target_symbol.as_deref() == Some("issue_token")
            && !a.is_external
    }));
    assert!(parsed.python_aliases.iter().any(|a| {
        a.local_name == "alpha_fn"
            && a.target_module == "p2/mod_a.py"
            && a.target_symbol.as_deref() == Some("compute_alpha")
    }));
    assert!(parsed.python_aliases.iter().any(|a| {
        a.local_name == "col_a"
            && a.target_module == "p2/mod_a.py"
            && a.target_symbol.as_deref() == Some("collide_fn")
    }));
    assert!(parsed.python_aliases.iter().any(|a| {
        a.local_name == "rel_mb" && a.target_module == "p2/mod_b.py" && a.target_symbol.is_none()
    }));
    assert!(parsed.python_aliases.iter().any(|a| {
        a.local_name == "norm_fn"
            && a.target_module == "shared/helpers.py"
            && a.target_symbol.as_deref() == Some("normalize")
    }));
    assert!(parsed.python_calls.iter().any(|c| {
        c.callee_name == "sub_fn"
            && c.receiver.as_deref() == Some("pkg.sub")
            && c.resolved_target_file.as_deref() == Some("pkg/sub.py")
    }));
}

#[test]
fn test_r10_2_p2_matrix_aliased_calls_reexports_collisions_and_shadowing() {
    let repo = TempRepo::new("engram_r10_2_p2_matrix");
    repo.write(
        "p2_cases/__init__.py",
        "from .mod_a import compute_alpha as reexported_alpha\nfrom .mod_b import only_in_b as b_alias\n",
    );
    repo.write(
        "p2_cases/mod_a.py",
        r#"def compute_alpha(x: int) -> int:
    return x + 1

def collide_fn() -> str:
    return 'a'

class BoxA:
    def inspect(self) -> int:
        return 7
"#,
    );
    repo.write(
        "p2_cases/mod_b.py",
        r#"def compute_beta(x: int) -> int:
    return x * 2

def collide_fn() -> str:
    return 'b'

def only_in_b() -> int:
    return 9

def target_only_b() -> int:
    return 11
"#,
    );
    repo.write(
        "outer/__init__.py",
        "from p2_cases import reexported_alpha as public_alpha\n",
    );
    repo.write("cyc_a.py", "from .cyc_b import y as x\n");
    repo.write("cyc_b.py", "from .cyc_a import x as y\n");
    repo.write(
        "p2_cases/caller.py",
        r#"import requests as req_alias
import p2_cases.mod_b as mb
from .mod_a import compute_alpha as alpha_fn, collide_fn as col_a, BoxA as BoxAlias
from .mod_b import compute_beta as beta_fn
from .mod_a import target_only_b as broken_sym
from missing_mod import missing_fn as broken_mod_fn
from p2_cases import reexported_alpha
from outer import public_alpha
from cyc_a import x as cyclic_alias

def run_p2(n: int):
    a = alpha_fn(n)
    b = mb.compute_beta(n) + beta_fn(n)
    c = col_a()
    r = reexported_alpha(n)
    p = public_alpha(n)
    m = BoxAlias.inspect()
    _ext = req_alias.get('https://example.invalid')
    _u1 = broken_sym()
    _u2 = broken_mod_fn()
    _u3 = cyclic_alias()
    def compute_alpha(local_x: int) -> int:
        return local_x - 1
    shadowed = compute_alpha(n)
    return a + b + r + p + shadowed + len(c)

def param_shadowed(alpha_fn):
    return alpha_fn(1)

def var_shadowed():
    mb = object()
    return mb.compute_beta(1)
"#,
    );

    // Also call reexport & chained reexport from distinct functions so edge deduplication
    // inside `run_p2` does not hide per-caller verification
    repo.write(
        "p2_cases/extra_callers.py",
        r#"from p2_cases import reexported_alpha
from outer import public_alpha

def call_reexport(n: int) -> int:
    return reexported_alpha(n)

def call_chained(n: int) -> int:
    return public_alpha(n)
"#,
    );

    sync_knowledge_graph(repo.root(), true).unwrap();
    let conn = open_graph_db(repo.root()).unwrap();
    let index = KnowledgeGraphIndex::load_from_db(&conn).unwrap();

    let caller_edges: Vec<_> = index
        .outgoing
        .values()
        .flatten()
        .filter(|e| {
            e.category == RelationCategory::Calls
                && e.provenance.source_path == "p2_cases/caller.py"
        })
        .collect();

    let calls_at = |line: usize| -> Vec<_> {
        caller_edges
            .iter()
            .filter(|e| e.provenance.source_line == Some(line))
            .collect()
    };

    // alpha_fn, reexported_alpha, and public_alpha in run_p2 all resolve to mod_a::compute_alpha
    // (collapsed to 1 resolved edge from run_p2 -> mod_a::compute_alpha; distinct callers verified below)
    let l12 = calls_at(12);
    assert_eq!(l12.len(), 1);
    assert_eq!(
        l12[0].provenance.resolution_status,
        ResolutionStatus::Resolved
    );
    assert!(
        l12[0]
            .target_id
            .contains("p2_cases/mod_a.py::FUNCTION::compute_alpha")
    );

    // mb.compute_beta + beta_fn -> both resolve to mod_b::compute_beta (collapsed to 1 unique Calls edge)
    let l13 = calls_at(13);
    assert!(
        !l13.is_empty()
            && l13.iter().all(|e| {
                e.provenance.resolution_status == ResolutionStatus::Resolved
                    && e.target_id
                        .contains("p2_cases/mod_b.py::FUNCTION::compute_beta")
            }),
        "Expected resolved Calls to mod_b::compute_beta on line 13, got {:?}",
        l13
    );

    // col_a -> strictly mod_a::collide_fn (NOT mod_b, NOT ambiguous)
    let l14 = calls_at(14);
    assert_eq!(l14.len(), 1);
    assert_eq!(
        l14[0].provenance.resolution_status,
        ResolutionStatus::Resolved
    );
    assert!(
        l14[0]
            .target_id
            .contains("p2_cases/mod_a.py::FUNCTION::collide_fn")
    );
    assert!(!l14[0].target_id.contains("mod_b"));

    // Explicit reexported_alpha -> p2_cases/__init__.py -> mod_a::compute_alpha
    let extra_edges: Vec<_> = index
        .outgoing
        .values()
        .flatten()
        .filter(|e| {
            e.category == RelationCategory::Calls
                && e.provenance.source_path == "p2_cases/extra_callers.py"
        })
        .collect();
    let reexport_call = extra_edges
        .iter()
        .find(|e| e.source_id.contains("call_reexport"))
        .expect("call_reexport CALLS edge expected");
    assert_eq!(
        reexport_call.provenance.resolution_status,
        ResolutionStatus::Resolved
    );
    assert!(
        reexport_call
            .target_id
            .contains("p2_cases/mod_a.py::FUNCTION::compute_alpha")
    );

    // Chained re-export: outer/__init__.py -> p2_cases/__init__.py -> mod_a::compute_alpha
    let chained_call = extra_edges
        .iter()
        .find(|e| e.source_id.contains("call_chained"))
        .expect("call_chained CALLS edge expected");
    assert_eq!(
        chained_call.provenance.resolution_status,
        ResolutionStatus::Resolved
    );
    assert!(
        chained_call
            .target_id
            .contains("p2_cases/mod_a.py::FUNCTION::compute_alpha")
    );

    // aliased class method BoxAlias.inspect -> BoxA.inspect in mod_a
    let l17 = calls_at(17);
    assert_eq!(l17.len(), 1);
    assert_eq!(
        l17[0].provenance.resolution_status,
        ResolutionStatus::Resolved
    );
    assert!(
        l17[0]
            .target_id
            .contains("p2_cases/mod_a.py::FUNCTION::inspect")
    );

    // external module alias req_alias.get -> External
    let l18 = calls_at(18);
    assert_eq!(l18.len(), 1);
    assert_eq!(
        l18[0].provenance.resolution_status,
        ResolutionStatus::External
    );
    assert!(l18[0].target_id.contains("requests::get"));

    // broken_sym (missing from mod_a, though target_only_b exists in mod_b) -> Unresolved
    let l19 = calls_at(19);
    assert_eq!(l19.len(), 1);
    assert_eq!(
        l19[0].provenance.resolution_status,
        ResolutionStatus::Unresolved
    );

    // broken_mod_fn (from nonexistent module) -> Unresolved
    let l20 = calls_at(20);
    assert_eq!(l20.len(), 1);
    assert_eq!(
        l20[0].provenance.resolution_status,
        ResolutionStatus::Unresolved
    );

    // cyclic re-export terminates without hang and remains Unresolved
    let l21 = calls_at(21);
    assert_eq!(l21.len(), 1);
    assert_eq!(
        l21[0].provenance.resolution_status,
        ResolutionStatus::Unresolved
    );

    // shadowed nested compute_alpha -> caller.py::compute_alpha (NOT mod_a.py)
    let l24 = calls_at(24);
    assert_eq!(l24.len(), 1);
    assert_eq!(
        l24[0].provenance.resolution_status,
        ResolutionStatus::Resolved
    );
    assert!(
        l24[0]
            .target_id
            .contains("p2_cases/caller.py::FUNCTION::compute_alpha")
    );
    assert!(!l24[0].target_id.contains("mod_a.py"));

    // parameter shadowing prevents resolving to import alias alpha_fn
    let l28 = calls_at(28);
    assert_eq!(l28.len(), 1);
    assert_eq!(
        l28[0].provenance.resolution_status,
        ResolutionStatus::Unresolved
    );

    // local variable shadowing `mb = object()` prevents resolving `mb.compute_beta` to mod_b
    let l32 = calls_at(32);
    assert_eq!(l32.len(), 1);
    assert_eq!(
        l32[0].provenance.resolution_status,
        ResolutionStatus::Unresolved
    );
}

#[test]
fn test_r10_2_syn02_syn10_caller_graph_impact_and_call_path() {
    let repo = TempRepo::new("engram_r10_2_syn");
    repo.write(
        "auth/models.py",
        r#"class TokenPayload:
    def __init__(self, user_id: int, ttl: int) -> None:
        self.user_id = user_id
        self.ttl = ttl

class BaseVerifier:
    def verify(self, token: str) -> bool:
        raise NotImplementedError

class StrictVerifier(BaseVerifier):
    def verify(self, token: str) -> bool:
        return bool(token) and token.startswith('tok_')
"#,
    );
    repo.write(
        "auth/tokens.py",
        r#"from .models import TokenPayload, StrictVerifier
from missing_pkg import dead_helper as dh

def sign_raw(user_id: int) -> str:
    return f'tok_{user_id}'

def issue_token(user_id: int) -> TokenPayload:
    raw = sign_raw(user_id)
    if not StrictVerifier().verify(raw):
        raise ValueError('invalid')
    return TokenPayload(user_id=user_id, ttl=3600)

def unreachable_fn():
    return dh()
"#,
    );
    repo.write(
        "api/views.py",
        r#"from auth.tokens import issue_token as mint_token, sign_raw

def login_endpoint(uid: int) -> dict:
    payload = mint_token(uid)
    return {'uid': payload.user_id, 'ttl': payload.ttl}

def preview_endpoint(uid: int) -> str:
    return sign_raw(uid)
"#,
    );
    repo.write(
        "tests/test_auth.py",
        r#"from auth.tokens import issue_token, sign_raw

def test_flow():
    assert sign_raw(1).startswith('tok_')
    assert issue_token(1).user_id == 1
"#,
    );

    analyze(repo.root()).unwrap();
    let conn = db(repo.root()).unwrap();

    // SYN-02: inspect sign_raw must NOT contain self-path `sign_raw` with is_external=true
    let sign_cone = compute_impact_cone(&conn, repo.root(), "sign_raw", 2).unwrap();
    assert!(
        !sign_cone
            .caller_entities
            .iter()
            .any(|c| c.path == "sign_raw" && c.is_external),
        "Local callee sign_raw must never be emitted as is_external=true caller: {:?}",
        sign_cone.caller_entities
    );
    assert!(
        sign_cone
            .caller_entities
            .iter()
            .any(|c| c.path == "api/views.py" && !c.is_external),
        "api/views.py must appear as internal caller of sign_raw"
    );

    // SYN-02: unresolved alias call inside auth/tokens.py must be Unresolved, NOT External
    let tokens_cone = compute_impact_cone(&conn, repo.root(), "auth/tokens.py", 2).unwrap();
    assert!(
        !tokens_cone
            .external_entities()
            .iter()
            .any(|e| e.path == "dh" || e.path == "dead_helper"),
        "Unresolved alias dh must not be falsely flagged external"
    );

    // SYN-02: engram impact issue_token (guard::impact) includes aliased caller api/views.py via CALLS
    let guard_imp = guard::impact(repo.root(), "issue_token").unwrap();
    let rev_deps = guard_imp["reverse_dependencies"].as_array().unwrap();
    assert!(
        rev_deps
            .iter()
            .any(|d| d["source"] == "api/views.py" && d["relationship"] == "CALLS"),
        "guard::impact('issue_token') must see aliased CALLS from api/views.py, got: {:?}",
        rev_deps
    );

    // SYN-02: inspect issue_token also lists api/views.py in caller_entities with is_external=false
    let issue_cone = compute_impact_cone(&conn, repo.root(), "issue_token", 2).unwrap();
    assert!(
        issue_cone
            .caller_entities
            .iter()
            .any(|c| c.path == "api/views.py" && !c.is_external),
        "api/views.py must appear as internal caller of issue_token"
    );

    // SYN-10: KG call_path across aliased edge: login_endpoint -> issue_token -> StrictVerifier
    sync_knowledge_graph(repo.root(), true).unwrap();
    let kg_conn = open_graph_db(repo.root()).unwrap();
    let index = KnowledgeGraphIndex::load_from_db(&kg_conn).unwrap();

    let cp = index
        .call_path("login_endpoint", "StrictVerifier", 5)
        .expect("call_path login_endpoint -> StrictVerifier must resolve through mint_token alias");
    assert!(cp.len() >= 3, "Expected multi-hop call path, got {:?}", cp);
    assert!(cp[0].contains("login_endpoint"));
    assert!(cp.iter().any(|n| n.contains("issue_token")));
    assert!(cp.last().unwrap().contains("StrictVerifier"));

    // Depth bound enforcement
    assert!(
        index
            .call_path("login_endpoint", "StrictVerifier", 1)
            .is_none()
    );
    // Unreachable target returns None
    assert!(
        index
            .call_path("login_endpoint", "unreachable_fn", 5)
            .is_none()
    );
    // Reverse directed path is None on DAG
    assert!(
        index
            .call_path("StrictVerifier", "login_endpoint", 5)
            .is_none()
    );
    // Callee-to-caller traversal via reverse_dependencies discovers login_endpoint through alias
    let rev = index.reverse_dependencies("StrictVerifier", 3);
    assert!(
        rev.iter().any(|e| e.source_id.contains("issue_token")),
        "reverse_dependencies(StrictVerifier) must include issue_token"
    );
    assert!(
        rev.iter().any(|e| e.source_id.contains("login_endpoint")),
        "reverse_dependencies(StrictVerifier) must include aliased login_endpoint"
    );
}

#[test]
fn test_r10_2_call_path_cycles_and_duplicate_avoidance() {
    let repo = TempRepo::new("engram_r10_2_cycles");
    repo.write(
        "cycle_mod.py",
        r#"def target_sink():
    return 42

def loop_b():
    target_sink()
    return loop_a()

def loop_a():
    return loop_b()
"#,
    );
    repo.write(
        "entry.py",
        r#"from cycle_mod import loop_a as enter_cycle, loop_a as enter_again

def start():
    enter_cycle()
    return enter_again()
"#,
    );

    sync_knowledge_graph(repo.root(), true).unwrap();
    let conn = open_graph_db(repo.root()).unwrap();
    let index = KnowledgeGraphIndex::load_from_db(&conn).unwrap();

    let cp = index
        .call_path("start", "target_sink", 5)
        .expect("Cyclic aliased call graph must still find shortest call_path");
    assert_eq!(cp.len(), 4);
    assert!(cp[0].contains("start"));
    assert!(cp[1].contains("loop_a"));
    assert!(cp[2].contains("loop_b"));
    assert!(cp[3].contains("target_sink"));

    // Cycle to nonexistent symbol must terminate without panic/loop and return None
    assert!(index.call_path("start", "does_not_exist", 6).is_none());
}

#[test]
fn test_r10_2_persistence_reload_and_incremental_sync() {
    let repo = TempRepo::new("engram_r10_2_incr");
    repo.write(
        "pkg/__init__.py",
        "from .mod_a import compute as exported_fn\n",
    );
    repo.write("pkg/mod_a.py", "def compute():\n    return 'a'\n");
    repo.write("pkg/mod_b.py", "def compute():\n    return 'b'\n");
    repo.write(
        "app.py",
        "from pkg import exported_fn as run_op\n\ndef main():\n    return run_op()\n",
    );

    // 1. Initial build & reload from DB
    sync_knowledge_graph(repo.root(), true).unwrap();
    {
        let conn = open_graph_db(repo.root()).unwrap();
        let idx = KnowledgeGraphIndex::load_from_db(&conn).unwrap();
        let cp = idx.call_path("main", "compute", 3).unwrap();
        assert!(
            cp.last()
                .unwrap()
                .contains("pkg/mod_a.py::FUNCTION::compute")
        );
    }

    // 2. Re-export target in pkg/__init__.py changes from mod_a to mod_b -> incremental sync updates app.py
    repo.write(
        "pkg/__init__.py",
        "from .mod_b import compute as exported_fn\n",
    );
    sync_knowledge_graph(repo.root(), false).unwrap();
    {
        let conn = open_graph_db(repo.root()).unwrap();
        let idx = KnowledgeGraphIndex::load_from_db(&conn).unwrap();
        let cp = idx.call_path("main", "compute", 3).unwrap();
        assert!(
            cp.last()
                .unwrap()
                .contains("pkg/mod_b.py::FUNCTION::compute"),
            "After __init__.py re-export change, main must route to mod_b::compute, got {:?}",
            cp
        );
    }

    // 3. Remove alias in app.py -> stale CALLS edge disappears
    repo.write("app.py", "def main():\n    return 0\n");
    sync_knowledge_graph(repo.root(), false).unwrap();
    {
        let conn = open_graph_db(repo.root()).unwrap();
        let idx = KnowledgeGraphIndex::load_from_db(&conn).unwrap();
        let cp = idx.call_path("main", "compute", 3);
        assert!(
            cp.is_none(),
            "Unexpected call_path after deleting pkg/mod_a.py: {:?}",
            cp
        );
    }

    // 4. Re-add direct alias to mod_a then delete mod_a.py -> dangling edge becomes Unresolved
    repo.write(
        "app.py",
        "from pkg.mod_a import compute as op_a\n\ndef main():\n    return op_a()\n",
    );
    sync_knowledge_graph(repo.root(), false).unwrap();
    fs::remove_file(repo.root().join("pkg/mod_a.py")).unwrap();
    sync_knowledge_graph(repo.root(), false).unwrap();
    {
        let conn = open_graph_db(repo.root()).unwrap();
        let idx = KnowledgeGraphIndex::load_from_db(&conn).unwrap();
        let cp = idx.call_path("main", "compute", 3);
        assert!(
            cp.is_none(),
            "Unexpected call_path after deleting pkg/mod_a.py: {:?}",
            cp
        );
        let app_calls: Vec<_> = idx
            .outgoing
            .values()
            .flatten()
            .filter(|e| {
                e.provenance.source_path == "app.py" && e.category == RelationCategory::Calls
            })
            .collect();
        assert_eq!(app_calls.len(), 1);
        assert_eq!(
            app_calls[0].provenance.resolution_status,
            ResolutionStatus::Unresolved
        );
    }
}

#[test]
fn test_r10_2_non_python_languages_regression_safety() {
    let repo = TempRepo::new("engram_r10_2_non_py");
    repo.write(
        "src/math.ts",
        "export function add(a: number, b: number) { return a + b; }\n",
    );
    repo.write("src/index.ts", "export { add } from './math';\n");
    repo.write(
        "src/main.ts",
        "import { add } from './index';\nexport function run() { return add(1, 2); }\n",
    );
    repo.write(
        "src/lib.rs",
        "mod helper;\nuse helper::work;\npub fn boot() -> i32 { work() }\n",
    );
    repo.write("src/helper.rs", "pub fn work() -> i32 { 7 }\n");
    repo.write("go.mod", "module example.com/app\n\ngo 1.22\n");
    repo.write(
        "pkg/util.go",
        "package pkg\nfunc Helper() int { return 1 }\n",
    );
    repo.write(
        "main.go",
        "package main\nimport \"example.com/app/pkg\"\nfunc MainRun() int { return pkg.Helper() }\n",
    );

    sync_knowledge_graph(repo.root(), true).unwrap();
    let conn = open_graph_db(repo.root()).unwrap();
    let idx = KnowledgeGraphIndex::load_from_db(&conn).unwrap();

    // TS barrel re-export still works
    assert!(idx.call_path("run", "add", 3).is_some());
    // Rust call graph works
    assert!(idx.call_path("boot", "work", 3).is_some());
    // Go local package import graph works (`go_parser` emits IMPORTS / IMPLEMENTS edges)
    assert!(idx
        .dependencies("main.go", 2, false)
        .iter()
        .any(|e| e.category == RelationCategory::Imports && e.target_id.contains("pkg/util.go")));
}
