use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use engram::analyzer::analyze;
use engram::flywheel::{PreflightOptions, preflight_task};
use engram::guard::{analyze_task, validate};
use engram::knowledge_graph::{KnowledgeGraphIndex, open_graph_db, sync_knowledge_graph};
use engram::mcp::{all_tools_definitions, core_tools_definitions};
use engram::storage::{read_git_head, revision_from_changed, try_git_changed};

struct TempRepo {
    root: PathBuf,
}

impl TempRepo {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "engram_post_v161_{}_{}",
            name,
            uuid::Uuid::new_v4()
        ));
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

    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(&self.root)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn init_git(&self) {
        self.git(&["init", "-q"]);
        self.git(&["config", "user.email", "test@local.invalid"]);
        self.git(&["config", "user.name", "Test"]);
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", "initial"]);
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
fn test_read_git_head_branch_detached_packed_and_worktree() {
    let repo = TempRepo::new("git_head");
    repo.write("a.txt", "hello\n");
    assert_eq!(read_git_head(repo.path()), None);

    repo.init_git();
    let expected = repo.git(&["rev-parse", "HEAD"]);
    assert_eq!(
        read_git_head(repo.path()).as_deref(),
        Some(expected.as_str())
    );

    // Packed refs path
    repo.git(&["pack-refs", "--all", "--prune"]);
    assert_eq!(
        read_git_head(repo.path()).as_deref(),
        Some(expected.as_str())
    );

    // Detached HEAD path
    repo.git(&["checkout", "-q", "--detach", "HEAD"]);
    assert_eq!(
        read_git_head(repo.path()).as_deref(),
        Some(expected.as_str())
    );

    // Linked git worktree (.git file with gitdir: + commondir)
    let wt_path = std::env::temp_dir().join(format!("engram_wt_{}", uuid::Uuid::new_v4()));
    repo.git(&[
        "worktree",
        "add",
        "--detach",
        wt_path.to_str().unwrap(),
        &expected,
    ]);
    let wt_head = read_git_head(&wt_path);
    let _ = fs::remove_dir_all(&wt_path);
    assert_eq!(wt_head.as_deref(), Some(expected.as_str()));

    // Malformed / unsafe HEAD contents return None so callers fall back to `git rev-parse HEAD`
    let bad_repo = TempRepo::new("git_head_malformed");
    bad_repo.write("a.txt", "x\n");
    for bad_head in [
        "not-a-valid-head\n",
        "ref: /etc/passwd\n",
        "ref: ../outside\n",
        "ref: refs\\heads\\main\n",
        "ref: refs/heads/does_not_exist\n",
    ] {
        bad_repo.write(".git/HEAD", bad_head);
        assert_eq!(
            read_git_head(bad_repo.path()),
            None,
            "expected None for malformed HEAD {bad_head:?}"
        );
    }
}

#[test]
fn test_revision_from_changed_invalidation_recovery_and_in_process_validate() {
    let repo = TempRepo::new("rev_invalidation");
    repo.write(
        "src/auth.py",
        "def verify(tok: str) -> bool:\n    return tok.startswith('ok_')\n",
    );
    repo.init_git();
    analyze(repo.path()).unwrap();

    let head = read_git_head(repo.path()).unwrap();
    let clean_rev = revision_from_changed(repo.path(), &[]);
    assert_eq!(clean_rev, head);

    // First modification invalidates fingerprint
    repo.write(
        "src/auth.py",
        "def verify(tok: str) -> bool:\n    return tok.startswith('v1_')\n",
    );
    let dirty1 = try_git_changed(repo.path()).unwrap();
    assert!(dirty1.contains(&"src/auth.py".to_string()));
    let rev1 = revision_from_changed(repo.path(), &dirty1);
    assert!(rev1.starts_with(&format!("{head}+dirty:")));

    // Second concurrent modification produces a distinct fingerprint
    repo.write(
        "src/auth.py",
        "def verify(tok: str) -> bool:\n    return tok.startswith('v2_')\n",
    );
    let rev2 = revision_from_changed(repo.path(), &dirty1);
    assert_ne!(rev1, rev2);

    // Revert restores clean HEAD fingerprint
    repo.git(&["checkout", "--", "src/auth.py"]);
    assert_eq!(revision_from_changed(repo.path(), &[]), head);

    // Measure in-process validate latency on clean real task
    let (task_id, _) = analyze_task(repo.path(), "update verify", 800).unwrap();
    let t0 = Instant::now();
    for _ in 0..5 {
        let out = validate(repo.path(), &task_id).unwrap();
        assert_eq!(out["valid"], true);
    }
    let avg_ms = t0.elapsed().as_secs_f64() * 1000.0 / 5.0;
    assert!(avg_ms.is_finite());

    // Dirty validate() exercises impact_with_task_data() -> revision_from_changed()
    // and records matching dirty revision_id in change_events
    repo.write(
        "src/auth.py",
        "def verify(tok: str) -> bool:\n    return tok.startswith('dirty_check_')\n",
    );
    let dirty_actual = try_git_changed(repo.path()).unwrap();
    let expected_dirty_rev = revision_from_changed(repo.path(), &dirty_actual);
    let dirty_out = validate(repo.path(), &task_id).unwrap();
    assert_eq!(dirty_out["valid"], true);
    let conn = engram::storage::db(repo.path()).unwrap();
    let recorded_rev: String = conn
        .query_row(
            "SELECT revision_id FROM change_events WHERE task_id = ?1 LIMIT 1",
            [&task_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(recorded_rev, expected_dirty_rev);
}

#[test]
fn test_mcp_get_context_schema_parity_across_surfaces() {
    let core = core_tools_definitions();
    let all = all_tools_definitions();
    let core_gc = core
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "engram_get_context")
        .unwrap();
    let all_gc = all
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "engram_get_context")
        .unwrap();

    let core_props: Vec<&str> = core_gc["inputSchema"]["properties"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let all_props = all_gc["inputSchema"]["properties"].as_object().unwrap();
    for key in core_props {
        assert!(
            all_props.contains_key(key),
            "all_tools_definitions engram_get_context missing '{key}'"
        );
    }
}

#[test]
fn test_preflight_excludes_bare_external_tokens_from_predicted_impact_paths() {
    let repo = TempRepo::new("preflight_ext_filter");
    repo.write(
        "src/auth.py",
        "import os\n\ndef verify_token(token: str) -> bool:\n    _ = os.path.join('a', 'b')\n    return token.startswith('tok_')\n",
    );
    repo.write(
        "src/api.py",
        "from src.auth import verify_token\n\ndef handle(token: str) -> bool:\n    return verify_token(token)\n",
    );
    repo.init_git();
    analyze(repo.path()).unwrap();

    let opts = PreflightOptions::new("update verify_token in src/auth.py", 1200);
    let res = preflight_task(repo.path(), &opts).unwrap();
    assert!(
        !res.predicted_impact_paths.iter().any(|p| p == "startswith"),
        "bare stdlib method leaked into predicted_impact_paths: {:?}",
        res.predicted_impact_paths
    );
    assert!(
        !res.predicted_impact_paths
            .iter()
            .any(|p| p == "os.path.join"),
        "dotted external symbol leaked into predicted_impact_paths: {:?}",
        res.predicted_impact_paths
    );
    assert!(
        res.predicted_impact_paths
            .iter()
            .any(|p| p == "src/auth.py"),
        "expected src/auth.py in predicted_impact_paths: {:?}",
        res.predicted_impact_paths
    );
}

#[test]
fn test_ecosystem_empty_manifest_cli_guidance() {
    let repo = TempRepo::new("eco_empty");
    repo.write("src/app.py", "def main():\n    return 1\n");
    let out = Command::new(env!("CARGO_BIN_EXE_engram"))
        .args(["-C", repo.path().to_str().unwrap(), "ecosystem"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("No package manifest detected"),
        "expected empty-manifest guidance, got:\n{stdout}"
    );
}

#[test]
fn test_hub_test_fanin_keeps_non_domain_hop2_tests_in_shared_tier() {
    let repo = TempRepo::new("hub_fanin");
    repo.write(
        "core/leaf.py",
        "def compute_leaf(x: int) -> int:\n    return x + 1\n",
    );
    repo.write(
        "core/hub.py",
        "from core.leaf import compute_leaf\n\ndef run_app(x: int) -> int:\n    return compute_leaf(x)\n",
    );
    for name in ["alpha", "beta", "gamma"] {
        repo.write(
            &format!("tests/test_{name}.py"),
            "from core.hub import run_app\n\ndef test_flow():\n    assert run_app(1) == 2\n",
        );
    }
    analyze(repo.path()).unwrap();
    sync_knowledge_graph(repo.path(), true).unwrap();
    let conn = open_graph_db(repo.path()).unwrap();
    let idx = KnowledgeGraphIndex::load_from_db(&conn).unwrap();
    let rep = idx.impact("core/leaf.py::compute_leaf", 2);

    assert!(
        rep.direct_tests.is_empty(),
        "hop-2 tests must never promote to direct_tests: {:?}",
        rep.direct_tests
    );
    for name in ["alpha", "beta", "gamma"] {
        let p = format!("tests/test_{name}.py");
        assert!(
            rep.shared_integration_tests.contains(&p),
            "expected hub-connected test {p} in shared_integration_tests: {rep:?}"
        );
    }
}
