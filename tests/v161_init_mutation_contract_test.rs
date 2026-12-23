use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn temp_repo(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("engram_v161_init_{name}_{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("main.py"), "def hello():\n    return 1\n").unwrap();
    fs::write(dir.join("README.md"), "# User file\n").unwrap();
    let status = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&dir)
        .status()
        .unwrap();
    assert!(status.success(), "git init failed");
    dir
}

fn run_init(dir: &Path, extra_args: &[&str]) -> Value {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_engram"));
    cmd.args(["-C", &dir.to_string_lossy(), "init", "--json"]);
    cmd.args(extra_args);
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "engram init failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("valid JSON output from engram init")
}

fn walk_rel(root: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(cur) = stack.pop() {
        for entry in fs::read_dir(&cur).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if rel == ".git" || rel.starts_with(".git/") {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else {
                out.insert(rel);
            }
        }
    }
    out
}

#[test]
fn test_init_clean_workspace_creates_only_authorized_files() {
    let dir = temp_repo("clean");
    let before = walk_rel(&dir);
    let json = run_init(&dir, &[]);
    let after = walk_rel(&dir);

    assert_eq!(json["initialized"], true);
    assert_eq!(json["mode"], "authorized");
    assert_eq!(json["mutated"], true);

    let diff: BTreeSet<String> = after.difference(&before).cloned().collect();
    let expected: BTreeSet<String> = [
        ".engram/config.yaml",
        ".engram/constitution.yaml",
        ".engramignore",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(diff, expected);

    let authorized: BTreeSet<String> = json["authorized_files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(authorized, expected);
    assert!(diff.is_subset(&authorized));

    let created: BTreeSet<String> = json["created_files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(created, expected);
    assert!(json["preserved_files"].as_array().unwrap().is_empty());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_init_preserves_preexisting_engramignore_and_user_files() {
    let dir = temp_repo("preserve");
    let custom = "# user owned\nsecret_dir/\n";
    fs::write(dir.join(".engramignore"), custom).unwrap();
    let before = walk_rel(&dir);

    let json = run_init(&dir, &[]);
    let after = walk_rel(&dir);

    assert_eq!(
        fs::read_to_string(dir.join(".engramignore")).unwrap(),
        custom
    );
    assert_eq!(
        fs::read_to_string(dir.join("README.md")).unwrap(),
        "# User file\n"
    );

    let diff: BTreeSet<String> = after.difference(&before).cloned().collect();
    let expected_created: BTreeSet<String> = [".engram/config.yaml", ".engram/constitution.yaml"]
        .into_iter()
        .map(String::from)
        .collect();
    assert_eq!(diff, expected_created);
    assert!(
        json["preserved_files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str() == Some(".engramignore"))
    );

    // Re-running init is a strict no-op (mutated = false)
    let json2 = run_init(&dir, &[]);
    assert_eq!(json2["mutated"], false);
    assert!(json2["created_files"].as_array().unwrap().is_empty());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_init_read_only_does_not_mutate_workspace() {
    let dir = temp_repo("readonly");
    let before = walk_rel(&dir);
    let json = run_init(&dir, &["--read-only"]);
    let after = walk_rel(&dir);

    assert_eq!(before, after, "read-only init must not mutate workspace");
    assert!(!dir.join(".engram").exists());
    assert!(!dir.join(".engramignore").exists());
    assert_eq!(json["initialized"], false);
    assert_eq!(json["mode"], "read_only");
    assert_eq!(json["mutated"], false);
    assert!(json["created_files"].as_array().unwrap().is_empty());
    assert_eq!(json["planned_files"].as_array().unwrap().len(), 3);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_init_no_engramignore_enforces_narrow_mutation_allowlist() {
    let dir = temp_repo("no_ig");
    let before = walk_rel(&dir);
    let json = run_init(&dir, &["--no-engramignore"]);
    let after = walk_rel(&dir);

    assert!(!dir.join(".engramignore").exists());
    let diff: BTreeSet<String> = after.difference(&before).cloned().collect();
    let expected: BTreeSet<String> = [".engram/config.yaml", ".engram/constitution.yaml"]
        .into_iter()
        .map(String::from)
        .collect();
    assert_eq!(diff, expected);
    assert_eq!(json["mutated"], true);

    let authorized: BTreeSet<String> = json["authorized_files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(authorized, expected);
    assert!(
        !authorized.contains(".engramignore"),
        "unauthorized .engramignore must not appear in authorized_files"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_mutation_contract_fails_closed_on_unauthorized_file() {
    let dir = temp_repo("unauth_detect");
    let json = run_init(&dir, &["--no-engramignore"]);
    let authorized: BTreeSet<String> = json["authorized_files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    // Simulate an unauthorized write outside authorized_files (e.g. .engramignore under --no-engramignore policy)
    fs::write(dir.join(".engramignore"), "unexpected\n").unwrap();
    let actual_new: BTreeSet<String> = walk_rel(&dir)
        .into_iter()
        .filter(|p| p != "main.py" && p != "README.md")
        .collect();
    let unauthorized: BTreeSet<String> = actual_new.difference(&authorized).cloned().collect();
    assert!(
        unauthorized.contains(".engramignore"),
        "mutation check must fail closed on unauthorized .engramignore"
    );

    let _ = fs::remove_dir_all(&dir);
}
