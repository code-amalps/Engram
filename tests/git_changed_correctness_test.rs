//! Focused regression tests for `try_git_changed` / `parse_porcelain_z_paths` and
//! fail-closed error handling across all callers.

use engram::contract::{
    ChangeContract, ContractBoundary, ContractProvenance, ContractStatus, RatificationStatus,
    save_contract,
};
use engram::flywheel::{
    LocalPostflightOptions, LocalPostflightVerdict, LocalStalenessStatus, PostflightOptions,
    PostflightVerdict, postflight_check, validate_local_postflight,
};
use engram::git::GitStateError;
use engram::guard::{analyze_task, impact, validate};
use engram::incremental::incremental_analyze;
use engram::mcp::mcp_call_raw;
use engram::recovery::{
    RecoveryStatus, create_recovery_session, get_recovery_session, recover_contract, save_session,
};
use engram::storage::{
    db, parse_nul_paths, parse_porcelain_z_paths, read_git_head, try_git_changed,
    try_git_diff_name_only_z,
};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use uuid::Uuid;

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "engram_{prefix}_{}_{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn write(&self, rel: &str, content: &str) {
        let full = self.0.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(full, content).unwrap();
    }

    fn git(&self, args: &[&str]) {
        let out = Command::new("git")
            .args(args)
            .current_dir(&self.0)
            .output()
            .expect("git must execute");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn init_repo(&self) {
        self.git(&["init", "-q"]);
        self.git(&["config", "user.email", "test@engram.local"]);
        self.git(&["config", "user.name", "Engram Test"]);
        self.write("src/lib.rs", "pub fn alpha() -> i32 { 1 }\n");
        self.git(&["add", "."]);
        self.git(&["commit", "-qm", "initial"]);
    }

    fn corrupt_index(&self) {
        fs::write(self.0.join(".git").join("index"), b"NOT_A_VALID_INDEX").unwrap();
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn make_contract(contract_id: &str, baseline_commit: &str) -> ChangeContract {
    ChangeContract {
        contract_id: contract_id.to_string(),
        task_id: format!("task_{contract_id}"),
        task_goal: "Verify git status fail-closed behavior".to_string(),
        version: 1,
        baseline_revision: baseline_commit.to_string(),
        status: ContractStatus::Active,
        boundary: ContractBoundary {
            expected_modules: vec![],
            expected_files: vec!["src/lib.rs".to_string()],
            targets: vec![],
            expected_symbols: vec![],
            expected_tests: vec![],
            forbidden_boundaries: vec!["secrets/**".to_string()],
            constraints: vec![],
        },
        provenance: ContractProvenance {
            origin: "test".to_string(),
            baseline_commit: baseline_commit.to_string(),
            created_at: chrono::Utc::now(),
            ratification_status: RatificationStatus::Unratified,
            ratified_by: None,
            ratification_reason: None,
        },
        input_fingerprint: None,
        reconciliation_history: vec![],
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
    }
}

#[test]
fn test_parse_porcelain_z_rename_and_copy_two_record_layouts() {
    let raw = concat!(
        "R  new_module.rs\0old_module.rs\0",
        "RM modified_new.rs\0modified_old.rs\0",
        "C  copy_dst.rs\0copy_src.rs\0",
        "CM copy_mod_dst.rs\0copy_mod_src.rs\0",
        " M normal.rs\0",
        "?? untracked.rs\0",
    );
    assert_eq!(
        parse_porcelain_z_paths(raw.as_bytes()).unwrap(),
        vec![
            "new_module.rs",
            "old_module.rs",
            "modified_new.rs",
            "modified_old.rs",
            "copy_dst.rs",
            "copy_src.rs",
            "copy_mod_dst.rs",
            "copy_mod_src.rs",
            "normal.rs",
            "untracked.rs",
        ]
    );
}

#[test]
fn test_parse_porcelain_z_spaces_unicode_short_paths_and_quotes() {
    let raw = concat!(
        "R  dir with space/caf\u{00e9}_new (v2).txt\0dir with space/caf\u{00e9}_old.txt\0",
        "R  renamed_from_a.txt\0a\0",
        "R  renamed_from_xy.txt\0xy\0",
        "R  renamed_space2.txt\0ab c.txt\0",
        "?? \"quoted\".txt\0",
        "?? \u{65e5}\u{672c}\u{8a9e}.txt\0",
    );
    assert_eq!(
        parse_porcelain_z_paths(raw.as_bytes()).unwrap(),
        vec![
            "dir with space/caf\u{00e9}_new (v2).txt",
            "dir with space/caf\u{00e9}_old.txt",
            "renamed_from_a.txt",
            "a",
            "renamed_from_xy.txt",
            "xy",
            "renamed_space2.txt",
            "ab c.txt",
            "\"quoted\".txt",
            "\u{65e5}\u{672c}\u{8a9e}.txt",
        ]
    );
}

#[test]
fn test_parse_porcelain_z_forbidden_dirs_and_internal_filtering() {
    let raw = concat!(
        "R  src/api.rs\0secrets/api.rs\0",
        "R  secrets/config.rs\0src/config.rs\0",
        "R  src/leaked.rs\0.engram/config.yaml\0",
        " M .engram/cache/index.db\0",
        " M .git/HEAD\0",
    );
    assert_eq!(
        parse_porcelain_z_paths(raw.as_bytes()).unwrap(),
        vec![
            "src/api.rs",
            "secrets/api.rs",
            "secrets/config.rs",
            "src/config.rs",
            "src/leaked.rs",
        ]
    );
}

#[test]
fn test_parse_porcelain_z_malformed_truncated_and_invalid_utf8() {
    assert!(parse_porcelain_z_paths(b"bad\0XYno_space.rs\0 M ok.rs\0").is_err());
    assert!(parse_porcelain_z_paths(b"R  new_only.rs").is_err());
    assert!(parse_porcelain_z_paths(b"R  new_only.rs\0").is_err());
    assert!(parse_porcelain_z_paths(b"R  new.rs\0\0 M ok.rs\0").is_err());
    assert!(parse_porcelain_z_paths(b"R  new.rs\0ab").is_err());
    assert!(parse_porcelain_z_paths(b" M a.rs\0\0 M b.rs\0").is_err());
    assert!(matches!(
        parse_porcelain_z_paths(b" M \xff\xfe.rs\0"),
        Err(GitStateError::InvalidUtf8)
    ));
    assert!(matches!(
        parse_porcelain_z_paths(b"R  new.rs\0\xff\xfe.rs\0"),
        Err(GitStateError::InvalidUtf8)
    ));
    assert!(parse_porcelain_z_paths(b"").unwrap().is_empty());
    assert!(parse_porcelain_z_paths(b"\0").is_err());
    assert!(parse_porcelain_z_paths(b"\0\0").is_err());

    assert!(matches!(
        parse_nul_paths(b"ok.rs\0\xff.rs\0"),
        Err(GitStateError::InvalidUtf8)
    ));
    assert!(parse_nul_paths(b"truncated.rs").is_err());
    assert!(parse_nul_paths(b"a.rs\0\0b.rs\0").is_err());
    assert_eq!(
        parse_nul_paths(b"caf\xc3\xa9.txt\0with space.rs\0").unwrap(),
        vec!["caf\u{00e9}.txt", "with space.rs"]
    );
    assert!(parse_nul_paths(b"").unwrap().is_empty());
}

#[test]
fn test_real_git_staged_unstaged_unicode_short_and_boundary_renames() {
    let repo = TempDir::new("real_git_renames");
    repo.init_repo();
    let payload = "pub fn rename_detection_payload() -> &'static str { \"payload\" }\n".repeat(6);
    repo.write("old_module.rs", &payload);
    repo.write("dir with space/caf\u{00e9}_old.txt", &payload);
    repo.write("a", &payload);
    repo.write("xy", &payload);
    repo.write("ab c.txt", &payload);
    repo.write("secrets/api.rs", &payload);
    repo.write("src/config.rs", &payload);
    repo.write("unstaged_old.rs", &payload);
    repo.git(&["add", "."]);
    repo.git(&["commit", "-qm", "seed rename fixtures"]);

    repo.git(&["mv", "old_module.rs", "new_module.rs"]);
    repo.write("new_module.rs", &format!("{payload}// unstaged edit\n"));
    repo.git(&[
        "mv",
        "dir with space/caf\u{00e9}_old.txt",
        "dir with space/caf\u{00e9}_new (v2).txt",
    ]);
    repo.git(&["mv", "a", "renamed_from_a.txt"]);
    repo.git(&["mv", "xy", "renamed_from_xy.txt"]);
    repo.git(&["mv", "ab c.txt", "renamed_space2.txt"]);
    repo.git(&["mv", "secrets/api.rs", "src/api.rs"]);
    repo.git(&["mv", "src/config.rs", "secrets/config.rs"]);
    fs::rename(
        repo.path().join("unstaged_old.rs"),
        repo.path().join("unstaged_new.rs"),
    )
    .unwrap();

    let changed = try_git_changed(repo.path()).unwrap();
    for expected in [
        "new_module.rs",
        "old_module.rs",
        "dir with space/caf\u{00e9}_new (v2).txt",
        "dir with space/caf\u{00e9}_old.txt",
        "renamed_from_a.txt",
        "a",
        "renamed_from_xy.txt",
        "xy",
        "renamed_space2.txt",
        "ab c.txt",
        "src/api.rs",
        "secrets/api.rs",
        "secrets/config.rs",
        "src/config.rs",
        "unstaged_old.rs",
        "unstaged_new.rs",
    ] {
        assert!(
            changed.contains(&expected.to_string()),
            "missing '{expected}' in {changed:?}"
        );
    }
    for mangled in ["d_module.rs", "crets/api.rs", "c/config.rs", "c.txt"] {
        assert!(
            !changed.contains(&mangled.to_string()),
            "unexpected truncated path '{mangled}' in {changed:?}"
        );
    }
}

#[test]
fn test_corrupt_index_and_non_git_directory_contracts() {
    // 1. Corrupt index inside a real Git repository must fail closed everywhere.
    let repo = TempDir::new("corrupt_index");
    repo.init_repo();
    let head = read_git_head(repo.path()).unwrap();
    let contract = make_contract("ctr_corrupt_idx", &head);
    save_contract(repo.path(), &contract).unwrap();
    let (task_id, _) = analyze_task(repo.path(), "edit lib", 800).unwrap();
    let mut rec_session = create_recovery_session(&contract.contract_id);
    rec_session.status = RecoveryStatus::InProgress;
    save_session(repo.path(), &rec_session).unwrap();

    repo.corrupt_index();

    assert!(matches!(
        try_git_changed(repo.path()),
        Err(GitStateError::CommandFailed(Some(128), _))
    ));
    assert!(
        postflight_check(
            repo.path(),
            &PostflightOptions {
                contract_id: Some(contract.contract_id.clone()),
                strict: false,
                staged: false,
                base_commit: None,
                ci_mode: false,
            }
        )
        .is_err(),
        "postflight_check must never return Pass / exit 0 on corrupt .git/index"
    );
    let local_rep = validate_local_postflight(
        repo.path(),
        &LocalPostflightOptions {
            contract_id: Some(contract.contract_id.clone()),
            staged: false,
            strict: false,
            test_evidence: Some(true),
            build_evidence: None,
        },
    )
    .unwrap();
    assert_eq!(
        local_rep.verdict,
        LocalPostflightVerdict::IndeterminateGitUnavailable
    );
    assert_eq!(
        local_rep.staleness_status,
        LocalStalenessStatus::GitUnavailable
    );
    assert_eq!(local_rep.exit_code, 2);

    assert!(
        recover_contract(repo.path(), &contract.contract_id).is_err(),
        "recover_contract must fail closed on corrupt .git/index"
    );
    let persisted = get_recovery_session(repo.path(), &contract.contract_id)
        .unwrap()
        .unwrap();
    assert_ne!(persisted.status, RecoveryStatus::Resolved);

    assert!(
        mcp_call_raw(repo.path(), "engram_check_constitution", &json!({})).is_err(),
        "engram_check_constitution must return an error instead of empty violations"
    );

    assert!(analyze_task(repo.path(), "another edit", 800).is_err());
    assert!(impact(repo.path(), &task_id).is_err());
    assert!(validate(repo.path(), &task_id).is_err());

    // 2. Plain non-Git directory: try_git_changed returns Err (never Ok([])),
    //    postflight/recovery/MCP fail closed, while guard non-Git compatibility remains intact.
    let nongit = TempDir::new("non_git_compat");
    nongit.write("src/lib.rs", "pub fn beta() -> i32 { 2 }\n");
    assert!(matches!(
        try_git_changed(nongit.path()),
        Err(GitStateError::CommandFailed(Some(128), _))
    ));
    let ng_contract = make_contract("ctr_nongit", "WORKTREE");
    save_contract(nongit.path(), &ng_contract).unwrap();
    assert!(
        postflight_check(
            nongit.path(),
            &PostflightOptions {
                contract_id: Some(ng_contract.contract_id.clone()),
                strict: false,
                staged: false,
                base_commit: None,
                ci_mode: false,
            }
        )
        .is_err()
    );
    assert!(recover_contract(nongit.path(), &ng_contract.contract_id).is_err());
    assert!(mcp_call_raw(nongit.path(), "engram_check_constitution", &json!({})).is_err());
    let (ng_task, _) = analyze_task(nongit.path(), "non-git check", 800).unwrap();
    assert!(validate(nongit.path(), &ng_task).is_ok());
}

#[test]
fn test_incremental_analyze_forces_rehash_on_git_status_failure() {
    let repo = TempDir::new("incremental_corrupt_index");
    repo.init_repo();
    let original = "pub fn value() -> i32 { 111 }\n";
    let modified = "pub fn value() -> i32 { 222 }\n";
    assert_eq!(original.len(), modified.len());

    repo.write("src/lib.rs", original);
    repo.git(&["add", "."]);
    repo.git(&["commit", "-qm", "seed value"]);

    // Prime metadata cache with the clean repository.
    let _ = incremental_analyze(repo.path()).unwrap();
    let conn = db(repo.path()).unwrap();
    let old_hash: String = conn
        .query_row(
            "SELECT content_hash FROM files WHERE path = 'src/lib.rs'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    drop(conn);

    // Rewrite same-size content with the exact prior modification timestamp.
    let file_path = repo.path().join("src/lib.rs");
    let old_mtime = fs::metadata(&file_path).unwrap().modified().unwrap();
    fs::write(&file_path, modified).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&file_path)
        .unwrap()
        .set_modified(old_mtime)
        .unwrap();

    // Break git status via corrupt index: incremental_analyze must not trust the stale cache.
    repo.corrupt_index();
    let res = incremental_analyze(repo.path()).unwrap();
    assert_eq!(res.fast_path_hits, 0);

    let conn = db(repo.path()).unwrap();
    let new_hash: String = conn
        .query_row(
            "SELECT content_hash FROM files WHERE path = 'src/lib.rs'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_ne!(new_hash, old_hash);
}

#[test]
fn test_postflight_diff_failures_and_non_ascii_staged_paths() {
    let repo = TempDir::new("postflight_diff_fail");
    repo.init_repo();
    let baseline = read_git_head(repo.path()).unwrap();
    let mut contract = make_contract("ctr_diff_fail", &baseline);
    contract.boundary.forbidden_boundaries = vec!["secrets/**".to_string()];
    save_contract(repo.path(), &contract).unwrap();

    // 1. Invalid base_commit in postflight_check must fail closed (never Pass).
    assert!(
        postflight_check(
            repo.path(),
            &PostflightOptions {
                contract_id: Some(contract.contract_id.clone()),
                strict: false,
                staged: false,
                base_commit: Some("nonexistent_base_sha_xyz".to_string()),
                ci_mode: false,
            }
        )
        .is_err()
    );

    // 2. Non-ASCII staged file under forbidden boundary must be decoded unquoted & blocked.
    let non_ascii_path = "secrets/caf\u{00e9} (v1).txt";
    repo.write(non_ascii_path, "secret data\n");
    repo.git(&["add", non_ascii_path]);
    assert_eq!(
        try_git_diff_name_only_z(repo.path(), &["--cached"]).unwrap(),
        vec![non_ascii_path]
    );
    let blocked = postflight_check(
        repo.path(),
        &PostflightOptions {
            contract_id: Some(contract.contract_id.clone()),
            strict: false,
            staged: true,
            base_commit: None,
            ci_mode: false,
        },
    )
    .unwrap();
    assert_eq!(blocked.verdict, PostflightVerdict::BlockedBoundaryViolation);
    assert_eq!(blocked.exit_code, 1);

    // 3. Corrupt index with staged=true must fail closed in both postflight_check and
    //    validate_local_postflight (even while HEAD remains valid).
    repo.corrupt_index();
    assert!(
        postflight_check(
            repo.path(),
            &PostflightOptions {
                contract_id: Some(contract.contract_id.clone()),
                strict: false,
                staged: true,
                base_commit: None,
                ci_mode: false,
            }
        )
        .is_err()
    );
    let local_staged = validate_local_postflight(
        repo.path(),
        &LocalPostflightOptions {
            contract_id: Some(contract.contract_id.clone()),
            staged: true,
            strict: false,
            test_evidence: Some(true),
            build_evidence: None,
        },
    )
    .unwrap();
    assert_eq!(
        local_staged.verdict,
        LocalPostflightVerdict::IndeterminateGitUnavailable
    );
    assert_eq!(
        local_staged.staleness_status,
        LocalStalenessStatus::GitUnavailable
    );
    assert_eq!(local_staged.exit_code, 2);
}

#[test]
fn test_validate_local_postflight_diff_between_failure_cannot_become_fresh() {
    let repo = TempDir::new("diff_between_fail");
    repo.init_repo();
    let baseline = read_git_head(repo.path()).unwrap();
    let base_tree = String::from_utf8(
        Command::new("git")
            .args(["rev-parse", "HEAD^{tree}"])
            .current_dir(repo.path())
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();

    repo.write("src/lib.rs", "pub fn alpha() -> i32 { 99 }\n");
    repo.git(&["add", "src/lib.rs"]);
    repo.git(&["commit", "-qm", "second commit"]);

    let contract = make_contract("ctr_diff_between", &baseline);
    save_contract(repo.path(), &contract).unwrap();

    // Corrupt baseline's tree object while leaving commit objects intact so `cat-file -e`
    // succeeds for `baseline` and `rev-parse HEAD` succeeds, forcing `git diff` to fail.
    let tree_obj = repo
        .path()
        .join(".git")
        .join("objects")
        .join(&base_tree[..2])
        .join(&base_tree[2..]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tree_obj, fs::Permissions::from_mode(0o600)).unwrap();
    }
    #[cfg(windows)]
    {
        let mut perms = fs::metadata(&tree_obj).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(&tree_obj, perms).unwrap();
    }
    fs::write(&tree_obj, b"CORRUPTED_TREE_OBJECT").unwrap();

    let rep = validate_local_postflight(
        repo.path(),
        &LocalPostflightOptions {
            contract_id: Some(contract.contract_id.clone()),
            staged: false,
            strict: false,
            test_evidence: Some(true),
            build_evidence: None,
        },
    )
    .unwrap();
    assert_eq!(
        rep.verdict,
        LocalPostflightVerdict::IndeterminateGitUnavailable
    );
    assert_ne!(rep.staleness_status, LocalStalenessStatus::Fresh);
    assert_eq!(rep.staleness_status, LocalStalenessStatus::GitUnavailable);
    assert_eq!(rep.exit_code, 2);
}

#[test]
fn test_repo_topologies_bare_worktree_nested_broken_gitfile_and_guard_validate_ids() {
    // 1. Bare repository must fail closed (never classified as absent non-Git repo).
    let bare = TempDir::new("bare_repo");
    bare.git(&["init", "--bare", "-q"]);
    assert!(matches!(
        try_git_changed(bare.path()),
        Err(GitStateError::CommandFailed(Some(128), _))
    ));
    assert!(analyze_task(bare.path(), "bare check", 800).is_err());

    // 2. Broken regular `.git` file (gitdir: nonexistent) must fail closed.
    let bad_gitfile = TempDir::new("broken_gitfile");
    bad_gitfile.write(".git", "gitdir: ./does_not_exist\n");
    bad_gitfile.write("src/lib.rs", "pub fn x() {}\n");
    assert!(analyze_task(bad_gitfile.path(), "broken gitfile", 800).is_err());

    // 3. Broken `.git` symlink must fail closed when symlinks are permitted by OS.
    let bad_symlink = TempDir::new("broken_gitsymlink");
    bad_symlink.write("src/lib.rs", "pub fn y() {}\n");
    let link_target = bad_symlink.path().join("missing_git_target");
    let link_path = bad_symlink.path().join(".git");
    #[cfg(unix)]
    let link_created = std::os::unix::fs::symlink(&link_target, &link_path).is_ok();
    #[cfg(windows)]
    let link_created = std::os::windows::fs::symlink_dir(&link_target, &link_path).is_ok();
    if link_created {
        assert!(analyze_task(bad_symlink.path(), "broken symlink", 800).is_err());
    } else {
        eprintln!("SKIP broken-.git-symlink assertion: OS denied symlink creation privilege");
    }

    // 4. Nested subdirectory + linked worktree + guard::validate missing/invalid task IDs.
    let main_repo = TempDir::new("topology_main");
    main_repo.init_repo();
    main_repo.write("sub/nested/mod.rs", "pub fn nested() {}\n");
    main_repo.git(&["add", "."]);
    main_repo.git(&["commit", "-qm", "add nested"]);
    let wt_parent = TempDir::new("topology_wt");
    let wt_path = wt_parent.path().join("linked");
    let wt_str = wt_path.to_str().unwrap();
    main_repo.git(&["worktree", "add", "-q", "-b", "wt-branch", wt_str]);
    fs::write(wt_path.join("src/lib.rs"), "pub fn alpha() -> i32 { 7 }\n").unwrap();
    assert_eq!(try_git_changed(&wt_path).unwrap(), vec!["src/lib.rs"]);

    // Corrupt linked worktree index -> fails closed.
    let wt_index = main_repo
        .path()
        .join(".git")
        .join("worktrees")
        .join("linked")
        .join("index");
    fs::write(&wt_index, b"CORRUPT_WT_INDEX").unwrap();
    assert!(try_git_changed(&wt_path).is_err());
    assert!(analyze_task(&wt_path, "wt check", 800).is_err());

    // Corrupt main repo index -> nested subdir and guard::validate missing/invalid IDs fail closed.
    main_repo.corrupt_index();
    let nested = main_repo.path().join("sub").join("nested");
    assert!(try_git_changed(&nested).is_err());
    assert!(analyze_task(&nested, "nested check", 800).is_err());
    assert!(validate(main_repo.path(), "task_nonexistent_missing_id").is_err());
    assert!(validate(main_repo.path(), "not_a_task_invalid_id").is_err());

    // Non-Git directory preserves compatibility for missing/invalid task IDs.
    let ng = TempDir::new("nongit_ids");
    ng.write("src/lib.rs", "pub fn z() {}\n");
    assert!(validate(ng.path(), "task_nonexistent_missing_id").is_ok());
    assert!(validate(ng.path(), "not_a_task_invalid_id").is_ok());
}
