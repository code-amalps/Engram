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
            std::env::temp_dir().join(format!("engram_v161_ind_{}_{}", name, uuid::Uuid::new_v4()));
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
fn test_domain_matched_shared_edge_consistent_between_classifier_and_findings() {
    let repo = TempRepo::new("domain_match_shared");
    repo.write("core/__init__.py", "");
    repo.write(
        "core/decoder.py",
        "class StreamDecoder:\n    def decode(self, raw):\n        return raw\n",
    );
    repo.write(
        "core/pipeline.py",
        "from core.decoder import StreamDecoder\n\ndef run_pipeline(raw):\n    return StreamDecoder().decode(raw)\n",
    );
    repo.write(
        "tests/test_decoder.py",
        "from core.pipeline import run_pipeline\n\ndef test_pipeline_decoder():\n    assert run_pipeline(b'x') == b'x'\n",
    );
    repo.write(
        "tests/test_misc.py",
        "from core.pipeline import run_pipeline\n\ndef test_pipeline_misc():\n    assert run_pipeline(b'y') == b'y'\n",
    );

    analyze(repo.path()).unwrap();
    sync_knowledge_graph(repo.path(), true).unwrap();
    let conn = open_graph_db(repo.path()).unwrap();

    // Mark both test TESTS edges as test_shared_regression_usage to verify domain-matched
    // hop-2 alignment between classify_test_impact_with_scope and collect_impact_bfs_from_seeds.
    conn.execute(
        "UPDATE kg_edges SET extraction_method = 'test_shared_regression_usage' WHERE category = 'TESTS'",
        [],
    )
    .unwrap();

    let idx = KnowledgeGraphIndex::load_from_db(&conn).unwrap();
    let rep = idx.impact("core/decoder.py::StreamDecoder", 2);

    assert!(
        rep.indirect_tests
            .contains(&"tests/test_decoder.py".to_string()),
        "domain-matched indirect test missing from indirect_tests: {rep:?}"
    );
    assert!(
        rep.findings
            .iter()
            .any(|f| f.relative_path == "tests/test_decoder.py" && f.hop == 2),
        "domain-matched hop-2 test missing from findings: {:?}",
        rep.findings
    );
    assert!(
        !rep.findings
            .iter()
            .any(|f| f.relative_path == "tests/test_misc.py"),
        "non-domain-matched shared test must stay suppressed from findings: {:?}",
        rep.findings
    );
    assert!(
        rep.direct_tests.is_empty(),
        "hop-2 tests must never promote into direct_tests: {:?}",
        rep.direct_tests
    );
}
