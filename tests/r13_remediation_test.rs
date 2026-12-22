use std::fs;
use std::process::Command;

use engram::analyzer::parse_file_ast;
use engram::knowledge_graph::{KnowledgeGraphIndex, open_graph_db, sync_knowledge_graph};

#[test]
fn test_r13_python_upper_snake_helper_call_constants_and_exclusions() {
    let dir = std::env::temp_dir().join(format!("engram_r13_py_const_{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(dir.join("pkg")).unwrap();

    let src = r#"from . import paths

DEFAULT_TIMEOUT = get_default_timeout()
DEFAULT_CONFIG_PATH = paths.where()
COMBINED_PATH = paths.resolve("defaults", 1)
DEFAULT_LIMITS = Limits(max_connections=10)

ALIAS_TARGET = HelperClass
logger = build_logger()
client: Client = make_client()
DYNAMIC_VAL = compute(runtime_arg)
"#;
    fs::write(dir.join("pkg/defaults.py"), src).unwrap();
    fs::write(
        dir.join("pkg/paths.py"),
        "def where() -> str:\n    return '/etc/cfg'\n\ndef resolve(name: str, ver: int) -> str:\n    return f'{name}:{ver}'\n",
    )
    .unwrap();
    fs::write(
        dir.join("pkg/consumer.py"),
        "from pkg.defaults import DEFAULT_CONFIG_PATH\n\ndef read_default() -> str:\n    return DEFAULT_CONFIG_PATH\n",
    )
    .unwrap();

    let parsed = parse_file_ast(&dir, "pkg/defaults.py", src.as_bytes(), "head").unwrap();
    let const_names: Vec<&str> = parsed
        .symbols
        .iter()
        .filter(|s| s.kind == "CONSTANT")
        .map(|s| s.name.as_str())
        .collect();

    for expected in [
        "DEFAULT_TIMEOUT",
        "DEFAULT_CONFIG_PATH",
        "COMBINED_PATH",
        "DEFAULT_LIMITS",
    ] {
        assert!(
            const_names.contains(&expected),
            "expected {expected} in {const_names:?}"
        );
    }
    for excluded in ["ALIAS_TARGET", "logger", "client", "DYNAMIC_VAL"] {
        assert!(
            !const_names.contains(&excluded),
            "excluded {excluded} must NOT be indexed as CONSTANT: {const_names:?}"
        );
    }

    engram::analyzer::analyze(&dir).unwrap();
    sync_knowledge_graph(&dir, true).unwrap();
    let conn = open_graph_db(&dir).unwrap();
    let idx = KnowledgeGraphIndex::load_from_db(&conn).unwrap();
    let imp = idx.impact("pkg/defaults.py::DEFAULT_CONFIG_PATH", 2);
    assert!(
        imp.affected_files.contains(&"pkg/consumer.py".to_string()),
        "expected pkg/consumer.py in impact for DEFAULT_CONFIG_PATH: {:?}",
        imp
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_r13_mcp_help_text_matches_actual_tool_counts() {
    let core_len = engram::mcp::core_tools_definitions()
        .as_array()
        .unwrap()
        .len();
    let all_len = engram::mcp::all_tools_definitions()
        .as_array()
        .unwrap()
        .len();
    assert_eq!(core_len, 5);
    assert_eq!(all_len, 17);

    let bin = env!("CARGO_BIN_EXE_engram");
    let out = Command::new(bin)
        .args(["mcp", "--help"])
        .output()
        .expect("run engram mcp --help");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("all 17 tools") && stdout.contains("5-tool surface"),
        "mcp --help mismatch: {stdout}"
    );
}
