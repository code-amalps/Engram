use std::fs;
use std::path::{Path, PathBuf};

use engram::analyzer::analyze;
use engram::knowledge_graph::{KnowledgeGraphIndex, open_graph_db, sync_knowledge_graph};

struct TempRepo {
    root: PathBuf,
}

impl TempRepo {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("engram_r11_p2_{}_{}", name, uuid::Uuid::new_v4()));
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
fn test_r11_p2_tiered_test_impact_excludes_indirect_and_shared_from_direct() {
    let repo = TempRepo::new("tiered_impact");
    repo.write("core/__init__.py", "");
    repo.write(
        "core/decoders.py",
        r#"def decode_chunk(raw: bytes) -> bytes:
    return raw

def unused_decoder(raw: bytes) -> bytes:
    return raw
"#,
    );
    repo.write(
        "core/models.py",
        r#"from core.decoders import decode_chunk

def read_response(data: bytes) -> bytes:
    return decode_chunk(data)
"#,
    );
    repo.write("contest/__init__.py", "");
    repo.write(
        "contest/bench.py",
        r#"from core.decoders import decode_chunk

def run_bench() -> bytes:
    return decode_chunk(b"x")
"#,
    );
    repo.write(
        "tests/conftest.py",
        r#"from core.decoders import decode_chunk

def shared_decode_fixture() -> bytes:
    return decode_chunk(b"fixture")
"#,
    );
    repo.write(
        "tests/test_decoders.py",
        r#"from core.decoders import decode_chunk

def test_direct_decoder():
    assert decode_chunk(b"hi") == b"hi"
"#,
    );
    repo.write(
        "tests/test_models.py",
        r#"from core.models import read_response

def test_indirect_via_models():
    assert read_response(b"ok") == b"ok"
"#,
    );
    repo.write(
        "tests/test_integration.py",
        r#"from tests.conftest import shared_decode_fixture

def test_uses_conftest():
    assert shared_decode_fixture() == b"fixture"
"#,
    );

    analyze(repo.path()).unwrap();
    sync_knowledge_graph(repo.path(), true).unwrap();
    let conn = open_graph_db(repo.path()).unwrap();
    let idx = KnowledgeGraphIndex::load_from_db(&conn).unwrap();

    let rep = idx.impact("core/decoders.py::decode_chunk", 4);

    // Strict direct only in exercised_tests / direct_tests
    assert_eq!(rep.direct_tests, vec!["tests/test_decoders.py".to_string()]);
    assert_eq!(
        rep.exercised_tests,
        vec!["tests/test_decoders.py".to_string()]
    );

    // 2-hop via models goes strictly to indirect_tests (NOT exercised_tests)
    assert!(
        rep.indirect_tests
            .contains(&"tests/test_models.py".to_string()),
        "expected tests/test_models.py in indirect_tests: {rep:?}"
    );
    assert!(
        !rep.exercised_tests
            .contains(&"tests/test_models.py".to_string()),
        "indirect test must not leak into exercised_tests: {rep:?}"
    );

    // conftest helper consumer goes strictly to shared_integration_tests
    assert!(
        rep.shared_integration_tests
            .contains(&"tests/test_integration.py".to_string()),
        "expected shared helper consumer in shared_integration_tests: {rep:?}"
    );
    assert!(
        !rep.exercised_tests
            .contains(&"tests/test_integration.py".to_string())
    );

    // Production path containing 'test' ('contest/bench.py') never appears in any test bucket
    assert!(
        !rep.exercised_tests
            .contains(&"contest/bench.py".to_string())
    );
    assert!(!rep.indirect_tests.contains(&"contest/bench.py".to_string()));

    // Unexercised sibling symbol must not inherit tests/test_decoders.py
    let sib = idx.impact("core/decoders.py::unused_decoder", 4);
    assert!(
        sib.exercised_tests.is_empty(),
        "unused sibling must not inherit file-level test coverage: {sib:?}"
    );
}

#[test]
fn test_r11_p2_recognizes_test_method_callers_in_csharp_tests() {
    let repo = TempRepo::new("cs_test_methods");
    repo.write(
        "src/TokenService.cs",
        r#"namespace App.Core {
    public class TokenService {
        public string IssueToken(string sub) {
            return sub;
        }
    }
}
"#,
    );
    repo.write(
        "tests/TokenServiceTests.cs",
        r#"using App.Core;

namespace App.Tests {
    public class TokenServiceTests {
        public void TestIssueTokenReturnsSubject() {
            var svc = new TokenService();
            var res = svc.IssueToken("u1");
        }
    }
}
"#,
    );

    analyze(repo.path()).unwrap();
    sync_knowledge_graph(repo.path(), true).unwrap();
    let conn = open_graph_db(repo.path()).unwrap();
    let idx = KnowledgeGraphIndex::load_from_db(&conn).unwrap();

    let rep = idx.impact("src/TokenService.cs::IssueToken", 3);
    assert!(
        rep.exercised_tests
            .contains(&"tests/TokenServiceTests.cs".to_string()),
        "C# test method calling IssueToken must populate direct exercised_tests: {rep:?}"
    );
}
