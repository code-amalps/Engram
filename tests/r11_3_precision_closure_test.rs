use engram::knowledge_graph::{KnowledgeGraphIndex, open_graph_db, sync_knowledge_graph};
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
    sync_knowledge_graph(dir.path(), true).expect("sync_knowledge_graph");
    dir
}

#[test]
fn test_r11_3_rust_stdlib_osstr_isolated_from_local_and_benches_excluded() {
    let dir = setup_repo(
        "r11_3_osstr",
        &[
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"my_builder\", \"my_bench\"]\n",
            ),
            (
                "my_builder/Cargo.toml",
                "[package]\nname = \"my_builder\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            ),
            (
                "my_builder/src/lib.rs",
                "pub mod os_str;\npub mod other;\npub mod valid_caller;\n",
            ),
            (
                "my_builder/src/os_str.rs",
                "pub struct OsStr(String);\nimpl OsStr { pub fn new_local(s: &str) -> Self { Self(s.into()) } }\n",
            ),
            (
                "my_builder/src/other.rs",
                "pub fn inspect_std(v: &std::ffi::OsStr) -> usize { let _ = std::ffi::OsStr::new(\"x\"); v.len() }\n\
             pub struct Holder { raw: Box<std::ffi::OsStr> }\n",
            ),
            (
                "my_builder/src/valid_caller.rs",
                "use crate::os_str::OsStr;\npub fn make_local() -> OsStr { OsStr::new_local(\"a\") }\n",
            ),
            (
                "my_bench/Cargo.toml",
                "[package]\nname = \"my_bench\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            ),
            (
                "my_bench/benches/throughput.rs",
                "use my_builder::os_str::OsStr;\npub fn bench_run() -> OsStr { OsStr::new_local(\"b\") }\n",
            ),
            (
                "my_builder/tests/testsuite/engine.rs",
                "fn custom_completer(cur: &std::ffi::OsStr) -> usize { cur.len() }\n#[test] fn t_engine() { let s = std::ffi::OsStr::new(\"ok\"); assert_eq!(custom_completer(s), 2); }\n",
            ),
            (
                "my_builder/tests/builder/valid_os.rs",
                "use my_builder::os_str::OsStr;\n#[test] fn t_local_os() { let _ = OsStr::new_local(\"ok\"); }\n",
            ),
        ],
    );

    let conn = open_graph_db(dir.path()).expect("open db");
    let idx = KnowledgeGraphIndex::load_from_db(&conn).expect("load index");
    let report = idx.impact("OsStr", 2);

    assert!(
        report
            .affected_files
            .iter()
            .any(|f| f == "my_builder/src/valid_caller.rs"),
        "valid caller using local OsStr must be retained: {:?}",
        report.affected_files
    );
    assert!(
        !report
            .affected_files
            .iter()
            .any(|f| f == "my_builder/src/other.rs"),
        "std::ffi::OsStr must NOT match local OsStr in production files: {:?}",
        report.affected_files
    );
    assert!(
        !report
            .affected_files
            .iter()
            .any(|f| f == "my_bench/benches/throughput.rs"),
        "benchmark crate files under benches/ must be excluded from impact: {:?}",
        report.affected_files
    );
    assert!(
        report
            .direct_tests
            .iter()
            .any(|f| f == "my_builder/tests/builder/valid_os.rs"),
        "test exercising local OsStr must remain in direct_tests: {:?}",
        report.direct_tests
    );
    assert!(
        !report
            .direct_tests
            .iter()
            .any(|f| f == "my_builder/tests/testsuite/engine.rs"),
        "test referencing &std::ffi::OsStr must NOT enter direct_tests for local OsStr: {:?}",
        report.direct_tests
    );
}

#[test]
fn test_r11_3_rust_utils_is_helper_while_direct_test_retains_association() {
    let dir = setup_repo(
        "r11_3_utils",
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"enum_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            ),
            ("src/lib.rs", "pub mod kind;\n"),
            (
                "src/kind.rs",
                "#[derive(Debug, PartialEq)]\npub enum ErrorKind { ArgumentConflict, DisplayHelp }\n\
             impl ErrorKind { pub fn label(&self) -> &'static str { \"err\" } pub fn display_help() -> Self { Self::DisplayHelp } }\n",
            ),
            (
                "tests/builder/utils.rs",
                "use enum_demo::kind::ErrorKind;\npub fn assert_kind(actual: ErrorKind, expected: ErrorKind) { assert_eq!(actual, expected); }\n",
            ),
            (
                "tests/builder/action.rs",
                "use enum_demo::kind::ErrorKind;\nmod utils;\nfn check_label(k: ErrorKind) -> &'static str { k.label() }\n#[test]\nfn conflict_kind() {\n    let k = ErrorKind::display_help();\n    assert_ne!(check_label(k), \"\");\n}\n",
            ),
        ],
    );

    let conn = open_graph_db(dir.path()).expect("open db");
    let idx = KnowledgeGraphIndex::load_from_db(&conn).expect("load index");
    let report = idx.impact("ErrorKind", 2);

    assert!(
        report
            .direct_tests
            .iter()
            .any(|f| f == "tests/builder/action.rs"),
        "test typing against ErrorKind must remain in direct_tests: {:?}",
        report.direct_tests
    );
    assert!(
        !report
            .direct_tests
            .iter()
            .any(|f| f == "tests/builder/utils.rs"),
        "helper module tests/builder/utils.rs must NOT enter direct_tests: {:?}",
        report.direct_tests
    );
}

#[test]
fn test_r11_3_go_exported_callback_argument_links_direct_test() {
    let dir = setup_repo(
        "r11_3_go_cb",
        &[
            ("go.mod", "module example.com/cobra_demo\ngo 1.21\n"),
            (
                "args.go",
                "package cobra_demo\nfunc NoDuplicateArgs(args []string) error { return nil }\n",
            ),
            (
                "runner.go",
                "package cobra_demo\nfunc ExecuteValidator(fn func([]string) error) error { return fn(nil) }\n",
            ),
            (
                "validators_test.go",
                "package cobra_demo\nimport \"testing\"\nfunc TestCallback(t *testing.T) {\n\t_ = ExecuteValidator(NoDuplicateArgs)\n}\n",
            ),
        ],
    );

    let conn = open_graph_db(dir.path()).expect("open db");
    let idx = KnowledgeGraphIndex::load_from_db(&conn).expect("load index");
    let report = idx.impact("NoDuplicateArgs", 2);

    assert!(
        report
            .direct_tests
            .iter()
            .any(|f| f == "validators_test.go"),
        "Go test passing NoDuplicateArgs as callback argument must be in direct_tests: {:?}",
        report.direct_tests
    );
}
