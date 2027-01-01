use anyhow::{Context, Result};
use chrono::Utc;
use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

pub const CURRENT_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ParseStatus {
    Complete,
    Partial,
    NotAvailable,
    Error,
}

impl ParseStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            ParseStatus::Complete => "COMPLETE",
            ParseStatus::Partial => "PARTIAL",
            ParseStatus::NotAvailable => "NOT_AVAILABLE",
            ParseStatus::Error => "ERROR",
        }
    }

    // Infallible lossy parse defaulting to Complete; cannot implement std::str::FromStr without changing API.
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Self {
        match s {
            "PARTIAL" => ParseStatus::Partial,
            "NOT_AVAILABLE" => ParseStatus::NotAvailable,
            "ERROR" => ParseStatus::Error,
            _ => ParseStatus::Complete,
        }
    }
}

impl std::fmt::Display for ParseStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EntityMember {
    pub member_id: String,
    pub entity_id: String,
    pub name: String,
    pub member_kind: String,
    pub signature: String,
    pub return_type: Option<String>,
    pub start_line: usize,
    pub end_line: usize,
    pub visibility: String,
    pub is_async: bool,
    pub is_static: bool,
    pub decorators: Option<String>,
}

impl EntityMember {
    pub fn new(
        entity_id: impl Into<String>,
        name: impl Into<String>,
        member_kind: impl Into<String>,
        signature: impl Into<String>,
        start_line: usize,
        end_line: usize,
    ) -> Self {
        let entity_id = entity_id.into();
        let name = name.into();
        let signature = signature.into();
        let member_id = member_id(&entity_id, &name, &signature);
        Self {
            member_id,
            entity_id,
            name,
            member_kind: member_kind.into(),
            signature,
            return_type: None,
            start_line,
            end_line,
            visibility: "public".to_string(),
            is_async: false,
            is_static: false,
            decorators: None,
        }
    }
}

pub fn member_id(entity_id: &str, name: &str, signature: &str) -> String {
    let payload = format!("{entity_id}:{name}:{signature}");
    hash(payload.as_bytes())[..16].to_string()
}

pub fn now() -> String {
    Utc::now().to_rfc3339()
}

pub fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn root_path(root: &Path) -> Result<PathBuf> {
    fs::canonicalize(root)
        .with_context(|| format!("Cannot resolve repository root {}", root.display()))
}

pub fn project_id(root: &Path) -> String {
    let clean = root
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_lowercase()
        .replace('\\', "/");
    hash(clean.as_bytes())[..24].to_string()
}

pub fn dirs_fallback() -> PathBuf {
    env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir)
}

pub fn cache_dir(root: &Path) -> Result<PathBuf> {
    let root = root_path(root)?;
    let base = if cfg!(windows) {
        env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(env::temp_dir)
            .join("Engram")
            .join("cache")
    } else {
        env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| dirs_fallback().join(".cache"))
            .join("engram")
    };
    Ok(base.join(project_id(&root)))
}

pub fn get_schema_version(conn: &Connection) -> Result<u32> {
    let version: u32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    Ok(version)
}

pub fn migrate_database(conn: &mut Connection) -> Result<()> {
    let version = get_schema_version(conn)?;
    if version >= CURRENT_SCHEMA_VERSION {
        return Ok(());
    }

    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;

    // Step 1: Ensure entities has parse_status and is_external
    {
        let mut stmt = tx.prepare("PRAGMA table_info(entities)")?;
        let cols: Vec<String> = stmt
            .query_map([], |row| row.get(1))?
            .collect::<rusqlite::Result<_>>()?;
        if !cols.iter().any(|c| c == "parse_status") {
            tx.execute_batch(
                "ALTER TABLE entities ADD COLUMN parse_status TEXT NOT NULL DEFAULT 'COMPLETE';",
            )?;
        }
        if !cols.iter().any(|c| c == "is_external") {
            tx.execute_batch(
                "ALTER TABLE entities ADD COLUMN is_external INTEGER NOT NULL DEFAULT 0;",
            )?;
        }
    }

    // Step 2: Ensure relationships has is_external
    {
        let mut stmt = tx.prepare("PRAGMA table_info(relationships)")?;
        let cols: Vec<String> = stmt
            .query_map([], |row| row.get(1))?
            .collect::<rusqlite::Result<_>>()?;
        if !cols.iter().any(|c| c == "is_external") {
            tx.execute_batch(
                "ALTER TABLE relationships ADD COLUMN is_external INTEGER NOT NULL DEFAULT 0;",
            )?;
        }
    }

    // Step 3: Create entity_members table and indexes
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS entity_members (
            member_id TEXT PRIMARY KEY,
            entity_id TEXT NOT NULL,
            name TEXT NOT NULL,
            member_kind TEXT NOT NULL,
            signature TEXT NOT NULL,
            return_type TEXT,
            start_line INTEGER NOT NULL,
            end_line INTEGER NOT NULL,
            visibility TEXT NOT NULL DEFAULT 'public',
            is_async BOOLEAN NOT NULL DEFAULT 0,
            is_static BOOLEAN NOT NULL DEFAULT 0,
            decorators TEXT,
            FOREIGN KEY(entity_id) REFERENCES entities(entity_id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_members_entity ON entity_members(entity_id);
        CREATE INDEX IF NOT EXISTS idx_members_entity_name ON entity_members(entity_id, name);
        CREATE INDEX IF NOT EXISTS idx_members_name ON entity_members(name);
        CREATE INDEX IF NOT EXISTS idx_relationships_ext ON relationships(source_id, is_external);",
    )?;

    tx.commit()?;

    conn.pragma_update(None, "user_version", CURRENT_SCHEMA_VERSION)?;

    Ok(())
}

pub fn init_db(conn: &mut Connection) -> Result<()> {
    let already_ready = get_schema_version(conn).ok() == Some(CURRENT_SCHEMA_VERSION)
        && conn
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type='table' AND name='entity_versions' LIMIT 1",
                [],
                |_| Ok(()),
            )
            .is_ok();
    conn.pragma_update(None, "foreign_keys", "ON")?;
    let _ = conn.pragma_update(None, "synchronous", "NORMAL");
    let _ = conn.pragma_update(None, "temp_store", "MEMORY");
    let _ = conn.pragma_update(None, "cache_size", -64000);
    if already_ready {
        return Ok(());
    }
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS files(
            path TEXT PRIMARY KEY,
            content_hash TEXT NOT NULL,
            analysis_key TEXT NOT NULL DEFAULT '',
            language TEXT NOT NULL,
            excerpt TEXT NOT NULL,
            revision TEXT NOT NULL,
            analyzed_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS entities(
            entity_id TEXT PRIMARY KEY,
            path TEXT NOT NULL,
            name TEXT NOT NULL,
            kind TEXT NOT NULL,
            start_line INTEGER NOT NULL,
            end_line INTEGER NOT NULL,
            signature TEXT NOT NULL,
            ast_fingerprint TEXT NOT NULL,
            created_at_revision TEXT NOT NULL,
            invalidated_at_revision TEXT,
            status TEXT NOT NULL DEFAULT 'OBSERVED',
            parse_status TEXT NOT NULL DEFAULT 'COMPLETE',
            is_external INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS entities_path ON entities(path);
        CREATE TABLE IF NOT EXISTS entity_identity(
            entity_id TEXT PRIMARY KEY,
            kind TEXT NOT NULL,
            created_at_revision TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS entity_versions(
            version_id TEXT PRIMARY KEY,
            entity_id TEXT NOT NULL,
            path TEXT NOT NULL,
            name TEXT NOT NULL,
            kind TEXT NOT NULL,
            start_line INTEGER NOT NULL,
            end_line INTEGER NOT NULL,
            signature TEXT NOT NULL,
            ast_fingerprint TEXT NOT NULL,
            created_at_revision TEXT NOT NULL,
            invalidated_at_revision TEXT,
            status TEXT NOT NULL DEFAULT 'OBSERVED',
            UNIQUE(entity_id, created_at_revision)
        );
        CREATE INDEX IF NOT EXISTS entity_versions_path ON entity_versions(path, invalidated_at_revision);
        CREATE INDEX IF NOT EXISTS entity_versions_name ON entity_versions(name, invalidated_at_revision);
        CREATE TABLE IF NOT EXISTS relationships(
            source_id TEXT NOT NULL,
            target TEXT NOT NULL,
            kind TEXT NOT NULL,
            evidence TEXT NOT NULL,
            confidence REAL NOT NULL,
            path TEXT NOT NULL,
            line INTEGER NOT NULL,
            created_at_revision TEXT NOT NULL,
            invalidated_at_revision TEXT,
            is_external INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS revisions(
            revision_id TEXT PRIMARY KEY,
            commit_hash TEXT NOT NULL,
            branch_name TEXT,
            dirty INTEGER NOT NULL,
            parent_hash TEXT,
            analysis_key TEXT NOT NULL DEFAULT '',
            recorded_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS evidence(
            evidence_id TEXT PRIMARY KEY,
            target_id TEXT NOT NULL,
            target_type TEXT NOT NULL,
            tier TEXT NOT NULL,
            confidence REAL NOT NULL,
            source_type TEXT NOT NULL,
            source_path TEXT,
            source_line INTEGER,
            recorded_at TEXT NOT NULL,
            decay_half_life_commits INTEGER,
            verification_status TEXT NOT NULL,
            details_json TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS evidence_target ON evidence(target_id);
        CREATE TABLE IF NOT EXISTS observations(
            observation_id TEXT PRIMARY KEY,
            target_id TEXT NOT NULL,
            revision_id TEXT NOT NULL,
            property_name TEXT NOT NULL,
            value_json TEXT NOT NULL,
            observed_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS contracts(
            task_id TEXT NOT NULL,
            version INTEGER NOT NULL,
            revision_id TEXT NOT NULL,
            body_json TEXT NOT NULL,
            created_at TEXT NOT NULL,
            PRIMARY KEY(task_id, version)
        );
        CREATE TABLE IF NOT EXISTS task_gaps(
            gap_id TEXT PRIMARY KEY,
            task_id TEXT NOT NULL,
            code TEXT NOT NULL,
            description TEXT NOT NULL,
            status TEXT NOT NULL,
            created_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS change_events(
            change_id TEXT PRIMARY KEY,
            task_id TEXT NOT NULL,
            revision_id TEXT NOT NULL,
            path TEXT NOT NULL,
            symbol_name TEXT,
            change_kind TEXT NOT NULL,
            origin TEXT NOT NULL,
            evidence_tier TEXT NOT NULL,
            observed_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS tasks(
            task_id TEXT PRIMARY KEY,
            task TEXT NOT NULL,
            created_at TEXT NOT NULL,
            state TEXT NOT NULL,
            baseline_json TEXT NOT NULL,
            contract_json TEXT
        );
        CREATE TABLE IF NOT EXISTS decisions(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            task_id TEXT NOT NULL,
            decision TEXT NOT NULL,
            reason TEXT NOT NULL,
            rule_id TEXT,
            violation_id TEXT,
            created_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS memories(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            task_id TEXT NOT NULL,
            content TEXT NOT NULL,
            tier TEXT NOT NULL,
            created_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS project_ecosystem(
            name TEXT NOT NULL,
            ecosystem TEXT NOT NULL,
            declared_version TEXT NOT NULL,
            resolved_version TEXT,
            is_dev INTEGER NOT NULL DEFAULT 0,
            source_manifest TEXT NOT NULL,
            PRIMARY KEY(name, ecosystem)
        );
        CREATE INDEX IF NOT EXISTS relationships_src ON relationships(source_id);
        CREATE INDEX IF NOT EXISTS relationships_tgt ON relationships(target);
        CREATE INDEX IF NOT EXISTS relationships_path ON relationships(path);
        CREATE TABLE IF NOT EXISTS metadata(
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );"
    )?;

    conn.execute(
        "INSERT OR IGNORE INTO metadata(key, value) VALUES('index_generation', '1')",
        [],
    )?;

    for (table, column, definition) in [
        ("files", "analysis_key", "TEXT NOT NULL DEFAULT ''"),
        ("revisions", "analysis_key", "TEXT NOT NULL DEFAULT ''"),
        ("decisions", "rule_id", "TEXT"),
        ("decisions", "violation_id", "TEXT"),
    ] {
        let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let columns: Vec<String> = stmt
            .query_map([], |row| row.get(1))?
            .collect::<rusqlite::Result<_>>()?;
        if !columns.iter().any(|name| name == column) {
            conn.execute_batch(&format!(
                "ALTER TABLE {table} ADD COLUMN {column} {definition}"
            ))?;
        }
    }

    migrate_database(conn)?;

    conn.execute_batch(
        "INSERT OR IGNORE INTO entity_identity(entity_id, kind, created_at_revision)
         SELECT entity_id, kind, created_at_revision FROM entities;
         INSERT OR IGNORE INTO entity_versions(version_id, entity_id, path, name, kind, start_line, end_line, signature, ast_fingerprint, created_at_revision, invalidated_at_revision, status)
         SELECT lower(hex(randomblob(16))), entity_id, path, name, kind, start_line, end_line, signature, ast_fingerprint, created_at_revision, invalidated_at_revision, status FROM entities;"
    )?;

    Ok(())
}

pub fn db(root: &Path) -> Result<Connection> {
    let dir = cache_dir(root)?;
    fs::create_dir_all(&dir)?;
    let mut conn = Connection::open(dir.join("derived_symbols.db"))?;
    conn.busy_timeout(std::time::Duration::from_secs(30))?;
    init_db(&mut conn)?;
    Ok(conn)
}

pub fn db_at_path(db_file: &Path) -> Result<Connection> {
    if let Some(parent) = db_file.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut conn = Connection::open(db_file)?;
    conn.busy_timeout(std::time::Duration::from_secs(30))?;
    init_db(&mut conn)?;
    Ok(conn)
}

pub fn insert_entity_members(conn: &Connection, members: &[EntityMember]) -> Result<usize> {
    if members.is_empty() {
        return Ok(0);
    }
    use rusqlite::OptionalExtension;

    let mut check_stmt =
        conn.prepare("SELECT entity_id, name, signature FROM entity_members WHERE member_id = ?1")?;

    let mut insert_stmt = conn.prepare(
        "INSERT INTO entity_members (
            member_id, entity_id, name, member_kind, signature, return_type,
            start_line, end_line, visibility, is_async, is_static, decorators
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
    )?;

    let mut update_stmt = conn.prepare(
        "UPDATE entity_members SET
            entity_id = ?2, name = ?3, member_kind = ?4, signature = ?5, return_type = ?6,
            start_line = ?7, end_line = ?8, visibility = ?9, is_async = ?10, is_static = ?11,
            decorators = ?12
         WHERE member_id = ?1",
    )?;

    let mut count = 0;
    for m in members {
        let existing: Option<(String, String, String)> = check_stmt
            .query_row([&m.member_id], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .optional()?;

        match existing {
            None => {
                insert_stmt.execute(rusqlite::params![
                    m.member_id,
                    m.entity_id,
                    m.name,
                    m.member_kind,
                    m.signature,
                    m.return_type,
                    m.start_line as i64,
                    m.end_line as i64,
                    m.visibility,
                    m.is_async as i64,
                    m.is_static as i64,
                    m.decorators,
                ])?;
                count += 1;
            }
            Some((ref ex_entity, ref ex_name, ref ex_sig)) => {
                if ex_entity == &m.entity_id && ex_name == &m.name && ex_sig == &m.signature {
                    update_stmt.execute(rusqlite::params![
                        m.member_id,
                        m.entity_id,
                        m.name,
                        m.member_kind,
                        m.signature,
                        m.return_type,
                        m.start_line as i64,
                        m.end_line as i64,
                        m.visibility,
                        m.is_async as i64,
                        m.is_static as i64,
                        m.decorators,
                    ])?;
                    count += 1;
                } else {
                    anyhow::bail!(
                        "Hash collision detected in entity_members for member_id '{}'. Existing member ({}, {}, {}) cannot be overwritten by ({}, {}, {})",
                        m.member_id,
                        ex_entity,
                        ex_name,
                        ex_sig,
                        m.entity_id,
                        m.name,
                        m.signature
                    );
                }
            }
        }
    }
    Ok(count)
}

pub fn get_entity_members(conn: &Connection, entity_id: &str) -> Result<Vec<EntityMember>> {
    let mut stmt = conn.prepare(
        "SELECT member_id, entity_id, name, member_kind, signature, return_type,
                start_line, end_line, visibility, is_async, is_static, decorators
         FROM entity_members
         WHERE entity_id = ?1
         ORDER BY start_line ASC, name ASC",
    )?;

    let rows = stmt.query_map([entity_id], |row| {
        Ok(EntityMember {
            member_id: row.get(0)?,
            entity_id: row.get(1)?,
            name: row.get(2)?,
            member_kind: row.get(3)?,
            signature: row.get(4)?,
            return_type: row.get(5)?,
            start_line: row.get::<_, i64>(6)? as usize,
            end_line: row.get::<_, i64>(7)? as usize,
            visibility: row.get(8)?,
            is_async: row.get::<_, i64>(9)? != 0,
            is_static: row.get::<_, i64>(10)? != 0,
            decorators: row.get(11)?,
        })
    })?;

    let mut results = Vec::new();
    for r in rows {
        results.push(r?);
    }
    Ok(results)
}

pub fn get_entity_members_by_name(
    conn: &Connection,
    entity_id: &str,
    member_name: &str,
) -> Result<Vec<EntityMember>> {
    let mut stmt = conn.prepare(
        "SELECT member_id, entity_id, name, member_kind, signature, return_type,
                start_line, end_line, visibility, is_async, is_static, decorators
         FROM entity_members
         WHERE entity_id = ?1 AND name = ?2
         ORDER BY start_line ASC",
    )?;

    let rows = stmt.query_map(rusqlite::params![entity_id, member_name], |row| {
        Ok(EntityMember {
            member_id: row.get(0)?,
            entity_id: row.get(1)?,
            name: row.get(2)?,
            member_kind: row.get(3)?,
            signature: row.get(4)?,
            return_type: row.get(5)?,
            start_line: row.get::<_, i64>(6)? as usize,
            end_line: row.get::<_, i64>(7)? as usize,
            visibility: row.get(8)?,
            is_async: row.get::<_, i64>(9)? != 0,
            is_static: row.get::<_, i64>(10)? != 0,
            decorators: row.get(11)?,
        })
    })?;

    let mut results = Vec::new();
    for r in rows {
        results.push(r?);
    }
    Ok(results)
}

pub fn count_entity_members(conn: &Connection, entity_id: &str) -> Result<usize> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM entity_members WHERE entity_id = ?1",
        [entity_id],
        |row| row.get(0),
    )?;
    Ok(count as usize)
}

pub fn update_entity_parse_status(
    conn: &Connection,
    entity_id: &str,
    status: ParseStatus,
) -> Result<()> {
    conn.execute(
        "UPDATE entities SET parse_status = ?1 WHERE entity_id = ?2",
        rusqlite::params![status.as_str(), entity_id],
    )?;
    Ok(())
}

pub fn get_entity_parse_status(conn: &Connection, entity_id: &str) -> Result<ParseStatus> {
    let status_str: String = conn.query_row(
        "SELECT parse_status FROM entities WHERE entity_id = ?1",
        [entity_id],
        |row| row.get(0),
    )?;
    Ok(ParseStatus::from_str(&status_str))
}

pub fn git(root: &Path, args: &[&str]) -> String {
    Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim_end().to_string())
        .unwrap_or_default()
}

/// Resolve the Git HEAD commit SHA in pure Rust without spawning `git.exe`.
/// Handles standard `.git/` directories, linked worktrees/submodules (`gitdir:` file +
/// `commondir`), loose refs, `packed-refs`, and detached SHA-1/SHA-256 HEADs.
/// Returns `None` for non-Git directories or exotic ref backends so callers can fall back.
pub fn read_git_head(root: &Path) -> Option<String> {
    let is_valid_oid =
        |s: &str| (s.len() == 40 || s.len() == 64) && s.bytes().all(|b| b.is_ascii_hexdigit());

    let dot_git = root.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else if dot_git.is_file() {
        let raw = fs::read_to_string(&dot_git).ok()?;
        let target = raw.trim().strip_prefix("gitdir:")?.trim();
        let p = Path::new(target);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            root.join(p)
        }
    } else {
        return None;
    };

    let common_dir = fs::read_to_string(git_dir.join("commondir"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|rel| {
            let p = Path::new(&rel);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                git_dir.join(p)
            }
        })
        .unwrap_or_else(|| git_dir.clone());

    let head_raw = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head_raw.trim();
    if is_valid_oid(head) {
        return Some(head.to_ascii_lowercase());
    }

    let ref_name = head.strip_prefix("ref:")?.trim();
    if ref_name.is_empty()
        || ref_name.contains('\\')
        || ref_name.contains('\0')
        || !Path::new(ref_name)
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return None;
    }

    for base in [&git_dir, &common_dir] {
        let ref_file = base.join(ref_name);
        if let Ok(oid) = fs::read_to_string(&ref_file) {
            let oid = oid.trim();
            if is_valid_oid(oid) {
                return Some(oid.to_ascii_lowercase());
            }
        }
    }

    if let Ok(packed) = fs::read_to_string(common_dir.join("packed-refs")) {
        for line in packed.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with('^') {
                continue;
            }
            if let Some((oid, name)) = line.split_once(' ')
                && name.trim() == ref_name
                && is_valid_oid(oid)
            {
                return Some(oid.to_ascii_lowercase());
            }
        }
    }

    None
}

/// Compute a deterministic revision fingerprint reusing an already-fetched changed-file list
/// so hot paths like `validate()` avoid re-spawning `git rev-parse HEAD` and `git status`.
pub fn revision_from_changed(root: &Path, changed_files: &[String]) -> String {
    let head = read_git_head(root).unwrap_or_else(|| git(root, &["rev-parse", "HEAD"]));
    let head = if head.is_empty() { "WORKTREE" } else { &head };
    if changed_files.is_empty() {
        return head.to_string();
    }
    let mut sorted: Vec<&str> = changed_files.iter().map(|s| s.as_str()).collect();
    sorted.sort_unstable();
    let mut snapshot = String::new();
    for path in sorted {
        snapshot.push_str(path);
        snapshot.push('\n');
        if let Ok(bytes) = fs::read(root.join(path)) {
            snapshot.push_str(&hash(&bytes));
        }
        snapshot.push('\n');
    }
    format!("{head}+dirty:{}", &hash(snapshot.as_bytes())[..16])
}

pub fn revision(root: &Path) -> String {
    let head = read_git_head(root).unwrap_or_else(|| git(root, &["rev-parse", "HEAD"]));
    let head = if head.is_empty() { "WORKTREE" } else { &head };
    let status = git(root, &["status", "--porcelain=v1", "-uall"]);
    if status.is_empty() {
        return head.to_string();
    }
    let mut snapshot = status.clone();
    for line in status.lines() {
        let trimmed_line = line.trim_start();
        let path = if trimmed_line.len() > 2 {
            trimmed_line[2..].trim().trim_matches('"')
        } else {
            ""
        };
        if !path.is_empty() {
            #[allow(clippy::collapsible_if)]
            if let Ok(bytes) = fs::read(root.join(path)) {
                snapshot.push_str(&hash(&bytes));
            }
        }
    }
    format!("{head}+dirty:{}", &hash(snapshot.as_bytes())[..16])
}

pub fn config_hash(root: &Path) -> String {
    let mut config = Vec::new();
    for name in [
        "engram.yaml",
        "engram.yml",
        ".engram/config.yaml",
        ".engram/config.yml",
        ".engram/constitution.yaml",
        ".engramignore",
        ".gitignore",
    ] {
        config.extend_from_slice(name.as_bytes());
        if let Ok(bytes) = fs::read(root.join(name)) {
            config.extend_from_slice(&bytes);
        }
        config.push(0);
    }
    hash(&config)
}

fn normalize_porcelain_path(raw: &[u8]) -> std::result::Result<String, crate::git::GitStateError> {
    let s = std::str::from_utf8(raw).map_err(|_| crate::git::GitStateError::InvalidUtf8)?;
    Ok(s.replace('\\', "/"))
}

fn is_filtered_git_path(path: &str) -> bool {
    let clean = path.trim_start_matches("./").trim_end_matches('/');
    clean.is_empty()
        || clean == ".engram"
        || clean.starts_with(".engram/")
        || clean == ".git"
        || clean.starts_with(".git/")
}

/// Parse NUL-delimited `git status --porcelain=v1 -z -uall` output into repository-relative paths.
///
/// Handles two-record rename (`R`) and copy (`C`) entries (where the source path follows as the
/// next NUL-delimited record without an `XY ` status prefix), preserves spaces/Unicode/short old
/// paths/quotes verbatim, rejects invalid UTF-8 and malformed/truncated records fail-closed, and
/// filters `.engram/` and `.git/` internal paths.
pub fn parse_porcelain_z_paths(
    stdout: &[u8],
) -> std::result::Result<Vec<String>, crate::git::GitStateError> {
    if stdout.is_empty() {
        return Ok(Vec::new());
    }
    if !stdout.ends_with(&[0]) {
        return Err(crate::git::GitStateError::CommandFailed(
            None,
            "Truncated porcelain -z output (missing terminating NUL)".to_string(),
        ));
    }

    let mut changed = Vec::new();
    let mut records = stdout.split(|&b| b == 0).peekable();
    while let Some(entry) = records.next() {
        if entry.is_empty() {
            if records.peek().is_none() {
                break;
            }
            return Err(crate::git::GitStateError::CommandFailed(
                None,
                "Malformed porcelain -z output (unexpected empty record)".to_string(),
            ));
        }
        if entry.len() < 4 || entry[2] != b' ' {
            return Err(crate::git::GitStateError::CommandFailed(
                None,
                format!(
                    "Malformed porcelain -z record (length {} bytes)",
                    entry.len()
                ),
            ));
        }
        let is_rename_or_copy = matches!(entry[0], b'R' | b'C') || matches!(entry[1], b'R' | b'C');

        let path = normalize_porcelain_path(&entry[3..])?;
        if !is_filtered_git_path(&path) {
            changed.push(path);
        }

        if is_rename_or_copy {
            // In porcelain v1 `-z`, rename/copy entries emit the source path as the next
            // NUL-terminated record with NO `XY ` status prefix.
            match records.next() {
                Some(old_entry) if !old_entry.is_empty() => {
                    // Reject truncation if this old_entry was the final element with no trailing NUL
                    // (already prevented above by `stdout.ends_with(&[0])`).
                    let old_path = normalize_porcelain_path(old_entry)?;
                    if !is_filtered_git_path(&old_path) {
                        changed.push(old_path);
                    }
                }
                _ => {
                    return Err(crate::git::GitStateError::CommandFailed(
                        None,
                        "Truncated porcelain -z rename/copy entry (missing old path)".to_string(),
                    ));
                }
            }
        }
    }
    Ok(changed)
}

/// Parse NUL-delimited `git diff --name-only -z` output strictly (no C-quoting, rejects invalid
/// UTF-8, mid-stream empty records, and truncated output).
pub fn parse_nul_paths(
    stdout: &[u8],
) -> std::result::Result<Vec<String>, crate::git::GitStateError> {
    if stdout.is_empty() {
        return Ok(Vec::new());
    }
    if !stdout.ends_with(&[0]) {
        return Err(crate::git::GitStateError::CommandFailed(
            None,
            "Truncated NUL-delimited git diff output (missing terminating NUL)".to_string(),
        ));
    }

    let mut paths = Vec::new();
    let mut records = stdout.split(|&b| b == 0).peekable();
    while let Some(entry) = records.next() {
        if entry.is_empty() {
            if records.peek().is_none() {
                break;
            }
            return Err(crate::git::GitStateError::CommandFailed(
                None,
                "Malformed NUL-delimited git diff output (unexpected empty record)".to_string(),
            ));
        }
        let path = normalize_porcelain_path(entry)?;
        if !path.is_empty() {
            paths.push(path);
        }
    }
    Ok(paths)
}

/// Run `git diff --name-only -z <args...>` with stable `LC_ALL=C` locale and fail closed on
/// invalid repository paths, spawn failures, non-zero exit codes, invalid UTF-8, or truncation.
pub fn try_git_diff_name_only_z(
    root: &Path,
    args: &[&str],
) -> std::result::Result<Vec<String>, crate::git::GitStateError> {
    if !root.is_dir() {
        return Err(crate::git::GitStateError::CommandFailed(
            None,
            format!("Invalid repository path: {}", root.display()),
        ));
    }
    let output = Command::new("git")
        .env("LC_ALL", "C")
        .args(["diff", "--name-only", "-z"])
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|e| crate::git::GitStateError::SpawnFailed(e.to_string()))?;

    if !output.status.success() {
        return Err(crate::git::GitStateError::CommandFailed(
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).to_string(),
        ));
    }

    parse_nul_paths(&output.stdout)
}

fn try_git_changed_with_bin(
    root: &Path,
    git_bin: &str,
) -> std::result::Result<Vec<String>, crate::git::GitStateError> {
    if !root.is_dir() {
        return Err(crate::git::GitStateError::CommandFailed(
            None,
            format!("Invalid repository path: {}", root.display()),
        ));
    }
    let output = Command::new(git_bin)
        .env("LC_ALL", "C")
        .args(["status", "--porcelain=v1", "-z", "-uall"])
        .current_dir(root)
        .output()
        .map_err(|e| crate::git::GitStateError::SpawnFailed(e.to_string()))?;

    if !output.status.success() {
        return Err(crate::git::GitStateError::CommandFailed(
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).to_string(),
        ));
    }

    parse_porcelain_z_paths(&output.stdout)
}

/// Inspect working-tree and staged changes via `git status --porcelain=v1 -z -uall`,
/// preserving spawn, invalid-path, non-zero exit, invalid UTF-8, and truncation failures as
/// explicit errors.
pub fn try_git_changed(root: &Path) -> std::result::Result<Vec<String>, crate::git::GitStateError> {
    try_git_changed_with_bin(root, "git")
}

/// Return `true` only when `err` reflects a genuinely absent Git repository (no `.git` entry —
/// including broken symlinks or inaccessible entries — in `root` or any ancestor, no
/// `GIT_DIR` / `GIT_WORK_TREE` / `GIT_COMMON_DIR` override, and Git exited 128 reporting
/// "not a git repository" under `LC_ALL=C`).
pub(crate) fn is_absent_git_repo_error(root: &Path, err: &crate::git::GitStateError) -> bool {
    if !root.is_dir()
        || env::var_os("GIT_DIR").is_some()
        || env::var_os("GIT_WORK_TREE").is_some()
        || env::var_os("GIT_COMMON_DIR").is_some()
    {
        return false;
    }
    if root
        .ancestors()
        .any(|d| match fs::symlink_metadata(d.join(".git")) {
            Ok(_) => true,
            Err(e) => e.kind() != std::io::ErrorKind::NotFound,
        })
    {
        return false;
    }
    matches!(
        err,
        crate::git::GitStateError::CommandFailed(Some(128), stderr)
            if stderr.to_ascii_lowercase().contains("not a git repository")
    )
}

#[cfg(test)]
mod git_changed_tests {
    use super::*;

    #[test]
    fn test_try_git_changed_missing_git_executable_fails_closed() {
        let dir = std::env::temp_dir().join(format!("engram_missing_git_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let res = try_git_changed_with_bin(&dir, "definitely-not-a-real-git-binary-engram-test");
        let _ = fs::remove_dir_all(&dir);
        assert!(matches!(
            res,
            Err(crate::git::GitStateError::SpawnFailed(_))
        ));
    }

    #[test]
    fn test_try_git_changed_invalid_repo_path_fails_closed() {
        let missing = std::env::temp_dir().join(format!(
            "engram_nonexistent_repo_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let err = try_git_changed(&missing).unwrap_err();
        assert!(matches!(
            err,
            crate::git::GitStateError::CommandFailed(None, _)
        ));
        assert!(!is_absent_git_repo_error(&missing, &err));
    }

    #[test]
    fn test_is_absent_git_repo_error_respects_git_env_overrides() {
        const CHILD_FLAG: &str = "ENGRAM_TEST_ENV_OVERRIDE_CHILD";
        const TEST_NAME: &str =
            "storage::git_changed_tests::test_is_absent_git_repo_error_respects_git_env_overrides";

        let dir = std::env::temp_dir().join(format!(
            "engram_env_override_test_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let fake_err = crate::git::GitStateError::CommandFailed(
            Some(128),
            "fatal: not a git repository (or any of the parent directories): .git\n".to_string(),
        );

        if let Ok(mode) = env::var(CHILD_FLAG) {
            let absent = is_absent_git_repo_error(&dir, &fake_err);
            let _ = fs::remove_dir_all(&dir);
            if mode == "NONE" {
                assert!(
                    absent,
                    "plain non-Git directory with no Git env overrides must allow absent-repo fallback"
                );
            } else {
                assert!(!absent, "{mode} override must prevent absent-repo fallback");
            }
            return;
        }

        let exe = env::current_exe().unwrap();
        let override_val = dir.join("missing");
        for mode in ["NONE", "GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR"] {
            let mut cmd = Command::new(&exe);
            cmd.args(["--exact", TEST_NAME])
                .env(CHILD_FLAG, mode)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_COMMON_DIR");
            if mode != "NONE" {
                cmd.env(mode, &override_val);
            }
            let out = cmd.output().unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            if !out.status.success()
                || !stdout.contains("1 passed; 0 failed")
                || !stdout.contains(&format!("test {TEST_NAME} ... ok"))
            {
                let _ = fs::remove_dir_all(&dir);
                panic!(
                    "child check failed for mode={mode} status={:?}\nstdout:\n{stdout}\nstderr:\n{stderr}",
                    out.status
                );
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }
}

// ---------------------------------------------------------------------------
// Trivial Task Bypass Records and Evaluation (Phase 8.2 & 8.2.1)
// ---------------------------------------------------------------------------

pub const BYPASS_SCHEMA_VERSION: u32 = 1;
pub const BYPASS_DEFAULT_TTL_SECS: i64 = 900; // 15 minutes

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BypassLifecycleState {
    Created,
    Validated,
    Consumed,
}

impl BypassLifecycleState {
    pub fn as_str(&self) -> &'static str {
        match self {
            BypassLifecycleState::Created => "Created",
            BypassLifecycleState::Validated => "Validated",
            BypassLifecycleState::Consumed => "Consumed",
        }
    }
}

/// Record of an authorized trivial task bypass.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct BypassTrivialRecord {
    pub schema_version: u32,
    pub record_id: String,
    pub task: String,
    pub task_hash: String,
    pub reason: String,
    pub target_files: Vec<String>,
    pub baseline_commit: String,
    pub repo_root_hash: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub state: BypassLifecycleState,
}

#[derive(Debug, PartialEq, Eq)]
pub enum BypassValidationResult {
    Authorized(BypassTrivialRecord),
    NoRecord,
    Rejected(String),
}

fn uuid_simple() -> String {
    let now = Utc::now().timestamp_nanos_opt().unwrap_or(0);
    let mut hasher = Sha256::new();
    hasher.update(now.to_le_bytes());
    format!("{:x}", hasher.finalize())[..16].to_string()
}

pub fn compute_repo_root_hash(root: &Path) -> String {
    let canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let path_str = canonical.to_string_lossy().replace('\\', "/");
    let mut hasher = Sha256::new();
    hasher.update(path_str.as_bytes());
    format!("{:x}", hasher.finalize())[..16].to_string()
}

pub fn compute_task_hash(task: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(task.trim().as_bytes());
    format!("{:x}", hasher.finalize())[..16].to_string()
}

pub fn get_head_commit(root: &Path) -> Result<String> {
    match crate::git::resolve_baseline(root, "HEAD") {
        Ok(Ok(sha)) => Ok(sha),
        Ok(Err(_)) => Ok("EMPTY".to_string()),
        Err(e) => Err(e),
    }
}

/// Saves a trivial task bypass marker into .engram/bypass_trivial.json.
pub fn save_bypass_trivial(
    root: &Path,
    task: &str,
    reason: &str,
    target_files: &[String],
) -> Result<BypassTrivialRecord> {
    let root = root_path(root)?;
    if target_files.len() != 1 {
        anyhow::bail!(
            "Trivial bypass authorization requires exactly one explicit target file; found {}",
            target_files.len()
        );
    }
    let target = &target_files[0];
    let norm_target = target.replace('\\', "/");
    if crate::prompt::is_security_file_path(target)
        || crate::prompt::is_manifest_file_path(target)
        || crate::prompt::is_test_file_path(target)
        || crate::constitution::is_policy_file(&norm_target)
    {
        anyhow::bail!(
            "Trivial bypass cannot authorize sensitive or protected path '{}'",
            target
        );
    }

    let engram_dir = root.join(".engram");
    if !engram_dir.exists() {
        fs::create_dir_all(&engram_dir)?;
    }

    let baseline_commit = get_head_commit(&root).unwrap_or_else(|_| "HEAD".to_string());
    let repo_root_hash = compute_repo_root_hash(&root);
    let task_hash = compute_task_hash(task);
    let now_ts = Utc::now().timestamp();
    let expires_at = now_ts + BYPASS_DEFAULT_TTL_SECS;
    let record_id = format!(
        "{:x}",
        Sha256::digest(format!("{}:{}:{}", task_hash, target, uuid_simple()).as_bytes())
    )[..16]
        .to_string();

    let record = BypassTrivialRecord {
        schema_version: BYPASS_SCHEMA_VERSION,
        record_id,
        task: task.to_string(),
        task_hash,
        reason: reason.to_string(),
        target_files: vec![crate::contract::normalize_rel_path(target)],
        baseline_commit,
        repo_root_hash,
        created_at: now_ts,
        expires_at,
        state: BypassLifecycleState::Created,
    };

    let target_file = engram_dir.join("bypass_trivial.json");
    let temp_file = engram_dir.join(format!("bypass_trivial.tmp.{}", uuid_simple()));
    let data = serde_json::to_string_pretty(&record)?;
    fs::write(&temp_file, data)?;
    if let Err(e) = fs::rename(&temp_file, &target_file) {
        // Fallback for Windows if target exists
        let _ = fs::remove_file(&target_file);
        fs::rename(&temp_file, &target_file)
            .with_context(|| format!("Failed to atomically write bypass record: {e}"))?;
    }

    Ok(record)
}

/// Loads a trivial task bypass marker from .engram/bypass_trivial.json if present.
pub fn load_bypass_trivial(root: &Path) -> Result<Option<BypassTrivialRecord>> {
    let root = root_path(root)?;
    let file = root.join(".engram").join("bypass_trivial.json");
    if !file.exists() {
        return Ok(None);
    }
    let content = fs::read_to_string(&file)
        .with_context(|| format!("Failed to read bypass record at '{}'", file.display()))?;
    let record: BypassTrivialRecord = serde_json::from_str(&content).with_context(|| {
        format!(
            "Failed to parse bypass record at '{}': malformed JSON or invalid schema",
            file.display()
        )
    })?;
    if record.schema_version != BYPASS_SCHEMA_VERSION {
        anyhow::bail!(
            "Unsupported bypass record schema_version {} (expected {})",
            record.schema_version,
            BYPASS_SCHEMA_VERSION
        );
    }
    Ok(Some(record))
}

/// Removes any trivial task bypass marker from .engram/bypass_trivial.json.
pub fn remove_bypass_trivial(root: &Path) -> Result<()> {
    let root = root_path(root)?;
    let file = root.join(".engram").join("bypass_trivial.json");
    if file.exists() {
        let _ = fs::remove_file(file);
    }
    Ok(())
}

/// Validates an on-disk trivial bypass record against staged changed files and repository context.
pub fn validate_bypass_record(
    root: &Path,
    changed_files: &[String],
) -> Result<BypassValidationResult> {
    let root = root_path(root)?;
    let record = match load_bypass_trivial(&root) {
        Ok(Some(rec)) => rec,
        Ok(None) => return Ok(BypassValidationResult::NoRecord),
        Err(e) => {
            return Ok(BypassValidationResult::Rejected(format!(
                "Malformed or unreadable bypass record: {e}"
            )));
        }
    };

    if record.state != BypassLifecycleState::Created {
        return Ok(BypassValidationResult::Rejected(format!(
            "Bypass record is already in state '{:?}' (cannot be reused)",
            record.state
        )));
    }

    let now = Utc::now().timestamp();
    if now > record.expires_at {
        return Ok(BypassValidationResult::Rejected(format!(
            "Bypass record expired at {} (current time: {})",
            record.expires_at, now
        )));
    }

    let current_repo_hash = compute_repo_root_hash(&root);
    if record.repo_root_hash != current_repo_hash {
        return Ok(BypassValidationResult::Rejected(
            "Bypass record repository binding mismatch".to_string(),
        ));
    }

    let current_head = get_head_commit(&root).unwrap_or_else(|_| "HEAD".to_string());
    if record.baseline_commit != "HEAD"
        && record.baseline_commit != "WORKTREE"
        && record.baseline_commit != "EMPTY"
        && current_head != "EMPTY"
        && record.baseline_commit != current_head
    {
        return Ok(BypassValidationResult::Rejected(format!(
            "Bypass record baseline commit '{}' does not match current HEAD '{}'",
            record.baseline_commit, current_head
        )));
    }

    if changed_files.is_empty() {
        return Ok(BypassValidationResult::Rejected(
            "No changed files to authorize".to_string(),
        ));
    }

    if changed_files.len() != 1 {
        return Ok(BypassValidationResult::Rejected(format!(
            "Bypass only authorizes a single file; found {} changed files",
            changed_files.len()
        )));
    }

    let changed = &changed_files[0];
    let norm_changed = changed.replace('\\', "/");
    if crate::prompt::is_security_file_path(changed)
        || crate::prompt::is_manifest_file_path(changed)
        || crate::prompt::is_test_file_path(changed)
        || crate::constitution::is_policy_file(&norm_changed)
    {
        return Ok(BypassValidationResult::Rejected(format!(
            "Bypass cannot authorize sensitive or protected file '{}'",
            changed
        )));
    }

    let norm_target = crate::contract::normalize_rel_path(changed);
    if !record
        .target_files
        .iter()
        .any(|tf| crate::contract::normalize_rel_path(tf) == norm_target)
    {
        return Ok(BypassValidationResult::Rejected(format!(
            "Staged change '{}' does not match authorized bypass target '{:?}'",
            norm_target, record.target_files
        )));
    }

    Ok(BypassValidationResult::Authorized(record))
}

/// Atomically validates and consumes the on-disk trivial bypass record.
///
/// If valid, the record is atomically renamed to prevent concurrent reuse or race conditions,
/// marked consumed, and removed.
pub fn validate_and_consume_bypass(
    root: &Path,
    changed_files: &[String],
) -> Result<BypassValidationResult> {
    let root = root_path(root)?;
    match validate_bypass_record(&root, changed_files)? {
        BypassValidationResult::Authorized(mut record) => {
            let engram_dir = root.join(".engram");
            let file = engram_dir.join("bypass_trivial.json");
            let consuming_file =
                engram_dir.join(format!("bypass_trivial.consuming.{}", uuid_simple()));

            if fs::rename(&file, &consuming_file).is_err() {
                // If rename failed, another process consumed it concurrently
                return Ok(BypassValidationResult::Rejected(
                    "Bypass record was already consumed concurrently".to_string(),
                ));
            }

            record.state = BypassLifecycleState::Consumed;
            let _ = fs::remove_file(&consuming_file);
            Ok(BypassValidationResult::Authorized(record))
        }
        other => Ok(other),
    }
}

/// Checks whether all staged changes consist exclusively of non-code documentation
/// or project configuration files (e.g. .md, docs/*, .txt, .gitignore, LICENSE).
pub fn is_pure_documentation_change(changed_files: &[String]) -> bool {
    if changed_files.is_empty() {
        return false;
    }

    // Negative guards: reject immediately if ANY file is sensitive, manifest, test, or sovereign policy
    for f in changed_files {
        let norm = f.replace('\\', "/");
        if crate::prompt::is_security_file_path(f)
            || crate::prompt::is_manifest_file_path(f)
            || crate::prompt::is_test_file_path(f)
            || crate::constitution::is_policy_file(&norm)
        {
            return false;
        }
    }

    changed_files.iter().all(|f| {
        let lower = f.to_lowercase();
        let path = Path::new(&lower);
        lower.ends_with(".md")
            || lower.ends_with(".txt")
            || lower.ends_with(".rst")
            || lower.ends_with(".adoc")
            || lower.starts_with("docs/")
            || lower.starts_with("docs\\")
            || lower.contains("/docs/")
            || lower.contains("\\docs\\")
            || path
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n == ".gitignore" || n == "license" || n == "readme" || n == "notice")
                .unwrap_or(false)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_member_id_deterministic() {
        let id1 = member_id(
            "entity_1",
            "setItem",
            "setItem(key: string, value: any): void",
        );
        let id2 = member_id(
            "entity_1",
            "setItem",
            "setItem(key: string, value: any): void",
        );
        let id3 = member_id("entity_1", "getItem", "getItem<T>(key: string): T | null");
        assert_eq!(id1, id2);
        assert_ne!(id1, id3);
        assert_eq!(id1.len(), 16);
    }

    #[test]
    fn test_parse_status_conversion() {
        assert_eq!(ParseStatus::Complete.as_str(), "COMPLETE");
        assert_eq!(ParseStatus::Partial.as_str(), "PARTIAL");
        assert_eq!(ParseStatus::NotAvailable.as_str(), "NOT_AVAILABLE");
        assert_eq!(ParseStatus::Error.as_str(), "ERROR");

        assert_eq!(ParseStatus::from_str("COMPLETE"), ParseStatus::Complete);
        assert_eq!(ParseStatus::from_str("PARTIAL"), ParseStatus::Partial);
        assert_eq!(
            ParseStatus::from_str("NOT_AVAILABLE"),
            ParseStatus::NotAvailable
        );
        assert_eq!(ParseStatus::from_str("ERROR"), ParseStatus::Error);
        assert_eq!(ParseStatus::from_str("UNKNOWN"), ParseStatus::Complete);
    }
}
