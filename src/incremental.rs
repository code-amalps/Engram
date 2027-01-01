//! Incremental Analysis Engine:
//! Two-tier invalidation pipeline:
//! - Tier 1 (Syntactic): Content/blob hash is authoritative (mtime/size as fast-path hint)
//!   to identify modified, added, deleted, or renamed files. Re-parse only those files.
//! - Tier 2 (Relational): Query SQLite for entities that import, call, or implement symbols
//!   defined in Tier 1 files, and re-link their graph edges.
//! - Fallback: Safe full-analysis fallback when incremental correctness cannot be established.

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::Path,
    time::Instant,
};
use uuid::Uuid;

use crate::analyzer::{language, parse_file_ast, reconcile_symbol_ids};
use crate::model;
use crate::storage::{config_hash, db, hash, now, revision, root_path};

pub const PROTOCOL_VERSION: &str = "1.1";

fn default_protocol_version() -> String {
    PROTOCOL_VERSION.to_string()
}

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone)]
pub struct IncrementalOptions {
    pub force_content_hashing: bool,
    pub fallback_on_error: bool,
}

impl Default for IncrementalOptions {
    fn default() -> Self {
        Self {
            force_content_hashing: true,
            fallback_on_error: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IncrementalAnalysisResult {
    #[serde(default = "default_protocol_version")]
    pub protocol_version: String,
    pub revision: String,
    pub total_files: usize,
    pub tier1_reparsed_files: Vec<String>,
    pub tier1_deleted_files: Vec<String>,
    #[serde(default)]
    pub tier1_renamed_files: Vec<(String, String)>,
    pub tier2_relinked_files: Vec<String>,
    pub tier2_relinked_entities: usize,
    pub unchanged_files_count: usize,
    pub fast_path_hits: usize,
    #[serde(default)]
    pub fallback_full_analysis: bool,
    #[serde(default)]
    pub diagnostics: Vec<String>,
    pub duration_ms: f64,
    pub status: String,
}

/// Initialize the file metadata cache table in SQLite.
pub fn init_meta_cache(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS file_meta_cache (
            path TEXT PRIMARY KEY,
            mtime_ns INTEGER NOT NULL,
            size_bytes INTEGER NOT NULL,
            content_hash TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_file_meta_cache_path ON file_meta_cache(path);",
    )?;
    Ok(())
}

/// Fast-path file hash hint lookup:
/// Returns `(content_hash, bytes, is_fast_path)`.
/// - If `mtime` and `size_bytes` match cached metadata and `untrusted_mtime` is false,
///   the cached content hash is returned as an optimization hint (`is_fast_path = true`, empty bytes).
/// - Otherwise, file bytes are read directly, SHA-256 computed authoritatively, and metadata cache is refreshed (`is_fast_path = false`).
///
/// NOTE: Modification time and file size are optimization hints, never proof that content is unchanged.
/// A cached hash must not be described as authoritative if the underlying bytes were not verified.
/// For authoritative freshness guarantees, actual bytes are read and hashed via SHA-256.
pub fn get_authoritative_content_hash(
    abs_path: &Path,
    rel_path: &str,
    conn: &Connection,
) -> Result<(String, Vec<u8>, bool)> {
    get_authoritative_content_hash_internal(abs_path, rel_path, conn, false)
}

pub fn get_authoritative_content_hash_internal(
    abs_path: &Path,
    rel_path: &str,
    conn: &Connection,
    untrusted_mtime: bool,
) -> Result<(String, Vec<u8>, bool)> {
    let metadata = fs::metadata(abs_path)
        .with_context(|| format!("Failed to read metadata for {}", abs_path.display()))?;

    let size_bytes = metadata.len();
    let mtime_ns = match metadata.modified() {
        Ok(t) => {
            let dur = t.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
            dur.as_nanos() as i64
        }
        Err(_) => 0,
    };

    // Fast-path hint check (only if mtime is trusted)
    if !untrusted_mtime {
        let cached: Option<String> = conn
            .query_row(
                "SELECT content_hash FROM file_meta_cache WHERE path = ?1 AND mtime_ns = ?2 AND size_bytes = ?3",
                params![rel_path, mtime_ns, size_bytes as i64],
                |r| r.get(0),
            )
            .optional()?;

        if let Some(h) = cached {
            return Ok((h, Vec::new(), true));
        }
    }

    // Fast path miss or untrusted: read bytes and compute authoritative hash
    let bytes = fs::read(abs_path)
        .with_context(|| format!("Failed to read content of {}", abs_path.display()))?;
    let content_hash = hash(&bytes);

    conn.execute(
        "INSERT INTO file_meta_cache (path, mtime_ns, size_bytes, content_hash, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(path) DO UPDATE SET
            mtime_ns = excluded.mtime_ns,
            size_bytes = excluded.size_bytes,
            content_hash = excluded.content_hash,
            updated_at = excluded.updated_at",
        params![rel_path, mtime_ns, size_bytes as i64, content_hash, now()],
    )?;

    Ok((content_hash, bytes, false))
}

/// Query SQLite for entities and files that import, call, or implement symbols defined in Tier 1 files.
pub fn find_tier2_relational_dependents(
    conn: &Connection,
    tier1_files: &[String],
    tier1_symbol_names: &[String],
) -> Result<Vec<String>> {
    if tier1_files.is_empty() && tier1_symbol_names.is_empty() {
        return Ok(Vec::new());
    }

    let tier1_set: HashSet<&str> = tier1_files.iter().map(|s| s.as_str()).collect();
    let tier1_stems: Vec<String> = tier1_files
        .iter()
        .map(|f| {
            f.rsplit_once('.')
                .map(|(prefix, _)| prefix.to_string())
                .unwrap_or_else(|| f.clone())
        })
        .collect();
    let sym_set: HashSet<&str> = tier1_symbol_names
        .iter()
        .map(|s| s.as_str())
        .filter(|s| !s.is_empty())
        .collect();
    let unique_syms: Vec<&str> = sym_set.iter().copied().collect();

    let mut dependent_files = HashSet::new();
    let mut stmt = conn.prepare_cached(
        "SELECT DISTINCT path, target FROM relationships WHERE invalidated_at_revision IS NULL",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for row in rows.flatten() {
        let (path, target) = row;
        if tier1_set.contains(path.as_str()) || dependent_files.contains(&path) {
            continue;
        }
        let target_file_hit = tier1_set.contains(target.as_str())
            || tier1_files.iter().any(|f| target.contains(f.as_str()))
            || tier1_stems.iter().any(|st| target.contains(st.as_str()));
        if target_file_hit {
            dependent_files.insert(path);
            continue;
        }
        let sym_hit = sym_set.contains(target.as_str())
            || target
                .rsplit_once("::")
                .is_some_and(|(_, tail)| sym_set.contains(tail))
            || unique_syms.iter().any(|sym| target.contains(sym));
        if sym_hit {
            dependent_files.insert(path);
        }
    }

    Ok(dependent_files.into_iter().collect())
}

/// Execute two-tier incremental analysis over a repository using default options.
pub fn incremental_analyze(root: &Path) -> Result<IncrementalAnalysisResult> {
    incremental_analyze_with_options(root, &IncrementalOptions::default())
}

/// Execute two-tier incremental analysis over a repository with explicit options.
pub fn incremental_analyze_with_options(
    root: &Path,
    options: &IncrementalOptions,
) -> Result<IncrementalAnalysisResult> {
    match incremental_analyze_internal(root, options) {
        Ok(res) => Ok(res),
        Err(e) => {
            if options.fallback_on_error {
                let mut diagnostics = vec![format!("FALLBACK_FULL_ANALYSIS: {}", e)];
                // If database itself is corrupted, quarantine it so a fresh clean analysis can rebuild it
                if let Ok(dir) = crate::storage::cache_dir(root) {
                    let db_path = dir.join("derived_symbols.db");
                    if db_path.exists() {
                        let corrupt_path = dir.join(format!(
                            "derived_symbols.db.corrupt.{}",
                            Uuid::new_v4().simple()
                        ));
                        let _ = fs::rename(&db_path, &corrupt_path);
                    }
                }
                let full_summary = crate::analyzer::analyze(root)?;
                diagnostics.push(format!(
                    "Full analysis indexed {} files, {} symbols in revision {}",
                    full_summary.indexed_files, full_summary.symbols, full_summary.revision
                ));
                if let Ok(conn) = db(root) {
                    let _ = init_meta_cache(&conn);
                }
                Ok(IncrementalAnalysisResult {
                    protocol_version: PROTOCOL_VERSION.to_string(),
                    revision: full_summary.revision,
                    total_files: full_summary.indexed_files,
                    tier1_reparsed_files: Vec::new(),
                    tier1_deleted_files: Vec::new(),
                    tier1_renamed_files: Vec::new(),
                    tier2_relinked_files: Vec::new(),
                    tier2_relinked_entities: 0,
                    unchanged_files_count: full_summary.indexed_files,
                    fast_path_hits: 0,
                    fallback_full_analysis: true,
                    diagnostics,
                    duration_ms: 0.0,
                    status: "FALLBACK_FULL_ANALYSIS_COMPLETE".to_string(),
                })
            } else {
                Err(e)
            }
        }
    }
}

fn incremental_analyze_internal(
    root: &Path,
    options: &IncrementalOptions,
) -> Result<IncrementalAnalysisResult> {
    let start_time = Instant::now();
    let started_at_utc = chrono::Utc::now();
    let root = root_path(root)?;
    let rev = revision(&root);
    let project_config_hash = config_hash(&root);
    let mut conn = db(&root)?;

    init_meta_cache(&conn)?;

    let engine = crate::discovery::DiscoveryEngine::new_shared(&root);
    let mut candidate_files = Vec::new();

    for entry in engine.build_walk() {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };
        let p = entry.path();
        if p.is_dir() {
            continue;
        }
        if engine.is_excluded(p, false) {
            continue;
        }
        if language(p).is_none() {
            continue;
        }
        let p_norm = crate::discovery::normalize_path(p);
        let Ok(rel) = p_norm
            .strip_prefix(engine.root())
            .or_else(|_| p.strip_prefix(&root))
        else {
            continue;
        };
        let rel = rel.to_string_lossy().replace('\\', "/");
        candidate_files.push((p.to_path_buf(), rel));
    }

    let total_files = candidate_files.len();
    let current_paths: HashSet<String> = candidate_files.iter().map(|(_, p)| p.clone()).collect();

    // Query Git dirty files (files modified in working tree or staged in index).
    // On Git inspection failure (including non-Git directories), fail conservatively by
    // forcing authoritative content hashing so stale cached metadata is never trusted.
    let (git_dirty, git_status_unavailable): (HashSet<String>, bool) =
        match crate::storage::try_git_changed(&root) {
            Ok(files) => (files.into_iter().collect(), false),
            Err(_) => (HashSet::new(), true),
        };

    // Check which files previously existed in database
    let mut previously_analyzed: HashMap<String, (String, String)> = HashMap::new();
    {
        let mut stmt = conn.prepare("SELECT path, content_hash, analysis_key FROM files")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?;
        for r in rows {
            let (p, data) = r?;
            previously_analyzed.insert(p, data);
        }
    }

    let mut tier1_reparsed_files = Vec::new();
    let mut tier1_symbol_names = Vec::new();
    let mut tier1_parsed_data = Vec::new();
    let mut computed_hashes: HashMap<String, String> = HashMap::new();
    let mut fast_path_hits = 0;
    let mut unchanged_count = 0;
    let mut diagnostics = Vec::new();

    // TIER 1: Syntactic invalidation
    for (abs, rel) in &candidate_files {
        let file_lang = language(abs).expect("language checked");
        let is_untrusted =
            options.force_content_hashing || git_status_unavailable || git_dirty.contains(rel);

        let (content_hash, bytes, is_fast_path) =
            get_authoritative_content_hash_internal(abs, rel, &conn, is_untrusted)?;

        computed_hashes.insert(rel.clone(), content_hash.clone());

        if is_fast_path {
            fast_path_hits += 1;
        }

        let file_analysis_key = model::analysis_key(
            &content_hash,
            VERSION,
            "tree-sitter-0.25.10",
            file_lang,
            &project_config_hash,
        );

        // Check if content hash and analysis key match database record
        if let Some((old_hash, old_key)) = previously_analyzed.get(rel)
            && old_hash == &content_hash
            && old_key == &file_analysis_key
        {
            unchanged_count += 1;
            continue;
        }

        // File modified or new: parse in Tier 1
        let bytes = if bytes.is_empty() {
            fs::read(abs).unwrap_or_default()
        } else {
            bytes
        };
        let parsed = parse_file_ast(&root, rel, &bytes, &rev)?;
        for s in &parsed.symbols {
            tier1_symbol_names.push(s.name.clone());
        }

        tier1_reparsed_files.push(rel.clone());
        tier1_parsed_data.push((
            parsed.file,
            parsed.symbols,
            parsed.relationships,
            parsed.members,
            parsed.parse_status,
            file_analysis_key,
        ));
    }

    // Detect deleted and renamed files
    let mut tier1_deleted_files = Vec::new();
    let mut tier1_renamed_files = Vec::new();

    // Candidate additions: newly computed files not in previously_analyzed
    let mut candidate_additions: HashMap<String, String> = HashMap::new();
    for (rel, content_hash) in &computed_hashes {
        if !previously_analyzed.contains_key(rel) {
            candidate_additions.insert(content_hash.clone(), rel.clone());
        }
    }

    for (prev_path, (prev_hash, _)) in &previously_analyzed {
        if !current_paths.contains(prev_path) {
            // Check if this deleted file matches the content hash of a newly added file (rename!)
            if let Some(new_path) = candidate_additions.remove(prev_hash) {
                tier1_renamed_files.push((prev_path.clone(), new_path));
            } else {
                tier1_deleted_files.push(prev_path.clone());
            }
        }
    }

    // TIER 2: Relational graph invalidation and re-linking (include changed, deleted, and renamed files/symbols)
    let mut tier1_affected_paths = tier1_reparsed_files.clone();
    tier1_affected_paths.extend(tier1_deleted_files.iter().cloned());
    let mut tier1_affected_symbols = tier1_symbol_names.clone();
    for (old_p, new_p) in &tier1_renamed_files {
        tier1_affected_paths.push(old_p.clone());
        tier1_affected_paths.push(new_p.clone());
    }
    for old_path in tier1_deleted_files
        .iter()
        .chain(tier1_renamed_files.iter().map(|(o, _)| o))
    {
        if let Ok(mut st) = conn.prepare(
            "SELECT name FROM entities WHERE path = ?1 AND invalidated_at_revision IS NULL",
        ) && let Ok(rows) = st.query_map(params![old_path], |r| r.get::<_, String>(0))
        {
            for row in rows.flatten() {
                if !tier1_affected_symbols.contains(&row) {
                    tier1_affected_symbols.push(row);
                }
            }
        }
    }

    let tier2_relinked_files =
        find_tier2_relational_dependents(&conn, &tier1_affected_paths, &tier1_affected_symbols)?;

    let mut tier2_relinked_entities = 0;

    // Apply updates in SQLite transaction
    let tx = conn.transaction()?;

    // Update revisions table
    let head = crate::storage::git(&root, &["rev-parse", "HEAD"]);
    let commit_hash = if head.is_empty() { "WORKTREE" } else { &head };
    let branch = crate::storage::git(&root, &["rev-parse", "--abbrev-ref", "HEAD"]);
    let parent = crate::storage::git(&root, &["rev-parse", "HEAD^"]);
    let dirty = i64::from(!crate::storage::git(&root, &["status", "--porcelain=v1"]).is_empty());
    let project_analysis_key = model::analysis_key(
        &rev,
        VERSION,
        "tree-sitter-0.25.10",
        "typescript,javascript,python,csharp,rust,go,java",
        &project_config_hash,
    );

    tx.execute(
        "INSERT INTO revisions(revision_id, commit_hash, branch_name, dirty, parent_hash, analysis_key, recorded_at)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(revision_id) DO UPDATE SET analysis_key = excluded.analysis_key",
        params![rev, commit_hash, branch, dirty, if parent.is_empty(){None}else{Some(parent)}, project_analysis_key, now()],
    )?;

    // Handle renames: update entities and relationships to new path
    for (old_path, new_path) in &tier1_renamed_files {
        tx.execute("DELETE FROM files WHERE path = ?1", params![old_path])?;
        tx.execute(
            "DELETE FROM file_meta_cache WHERE path = ?1",
            params![old_path],
        )?;
        tx.execute(
            "UPDATE entities SET path = ?1 WHERE path = ?2 AND invalidated_at_revision IS NULL",
            params![new_path, old_path],
        )?;
        tx.execute(
            "UPDATE entity_versions SET path = ?1 WHERE path = ?2 AND invalidated_at_revision IS NULL",
            params![new_path, old_path],
        )?;
        tx.execute(
            "UPDATE relationships SET path = ?1 WHERE path = ?2 AND invalidated_at_revision IS NULL",
            params![new_path, old_path],
        )?;
        tx.execute(
            "UPDATE relationships SET target = ?1 WHERE target = ?2 AND invalidated_at_revision IS NULL",
            params![new_path, old_path],
        )?;
        diagnostics.push(format!("RENAME_DETECTED: '{}' -> '{}'", old_path, new_path));
    }

    // Invalidate deleted files
    for del in &tier1_deleted_files {
        tx.execute("DELETE FROM files WHERE path = ?1", params![del])?;
        tx.execute("DELETE FROM file_meta_cache WHERE path = ?1", params![del])?;
        tx.execute("UPDATE entities SET invalidated_at_revision = ?1 WHERE path = ?2 AND invalidated_at_revision IS NULL", params![rev, del])?;
        tx.execute("UPDATE entity_versions SET invalidated_at_revision = ?1 WHERE path = ?2 AND invalidated_at_revision IS NULL", params![rev, del])?;
        tx.execute("UPDATE relationships SET invalidated_at_revision = ?1 WHERE path = ?2 AND invalidated_at_revision IS NULL", params![rev, del])?;
        tx.execute("DELETE FROM entity_members WHERE entity_id IN (SELECT entity_id FROM entities WHERE path = ?1)", params![del])?;
        diagnostics.push(format!("DELETED_FILE: '{}'", del));
    }

    let mut assigned_ids = HashSet::new();

    // Persist Tier 1 parsed updates
    for (rec, mut symbols, rels, mut members, parse_status, file_analysis_key) in tier1_parsed_data
    {
        let old_ids: Vec<String> = symbols.iter().map(|s| s.id.clone()).collect();
        reconcile_symbol_ids(&tx, &mut symbols, &current_paths, &mut assigned_ids)?;
        let id_map: HashMap<String, String> = old_ids
            .into_iter()
            .zip(symbols.iter().map(|s| s.id.clone()))
            .filter(|(old, new)| old != new)
            .collect();

        if !id_map.is_empty() {
            for m in &mut members {
                if let Some(new_id) = id_map.get(&m.entity_id) {
                    m.entity_id = new_id.clone();
                    m.member_id = crate::storage::member_id(&m.entity_id, &m.name, &m.signature);
                }
            }
        }

        tx.execute(
            "INSERT INTO files(path, content_hash, analysis_key, language, excerpt, revision, analyzed_at)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(path) DO UPDATE SET
                content_hash = excluded.content_hash,
                analysis_key = excluded.analysis_key,
                language = excluded.language,
                excerpt = excluded.excerpt,
                revision = excluded.revision,
                analyzed_at = excluded.analyzed_at",
            params![rec.path, rec.hash, file_analysis_key, rec.language, rec.excerpt, rev, now()],
        )?;

        tx.execute("UPDATE entities SET invalidated_at_revision = ?1 WHERE path = ?2 AND invalidated_at_revision IS NULL", params![rev, rec.path])?;
        tx.execute("UPDATE entity_versions SET invalidated_at_revision = ?1 WHERE path = ?2 AND invalidated_at_revision IS NULL", params![rev, rec.path])?;
        tx.execute("UPDATE relationships SET invalidated_at_revision = ?1 WHERE path = ?2 AND invalidated_at_revision IS NULL", params![rev, rec.path])?;
        tx.execute("DELETE FROM entity_members WHERE entity_id IN (SELECT entity_id FROM entities WHERE path = ?1)", [&rec.path])?;

        for s in symbols {
            tx.execute("INSERT OR IGNORE INTO entity_identity(entity_id, kind, created_at_revision) VALUES(?1, ?2, ?3)", params![s.id, s.kind, rev])?;
            tx.execute(
                "INSERT OR REPLACE INTO entity_versions(version_id, entity_id, path, name, kind, start_line, end_line, signature, ast_fingerprint, created_at_revision, invalidated_at_revision, status)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, 'OBSERVED')",
                params![Uuid::new_v4().to_string(), s.id, s.path, s.name, s.kind, s.line as i64, s.end_line as i64, s.signature, s.fingerprint, rev],
            )?;
            tx.execute(
                "INSERT OR REPLACE INTO entities(entity_id, path, name, kind, start_line, end_line, signature, ast_fingerprint, created_at_revision, invalidated_at_revision, status, parse_status, is_external)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, NULL, 'OBSERVED', ?10, 0)",
                params![s.id, s.path, s.name, s.kind, s.line as i64, s.end_line as i64, s.signature, s.fingerprint, rev, parse_status.as_str()],
            )?;
        }
        crate::storage::insert_entity_members(&tx, &members)?;

        for r in rels {
            let rel_id = format!(
                "rel_{}",
                &hash(format!("{}\0{}\0{}\0{}", rec.path, r.kind, r.target, r.line).as_bytes())
                    [..24]
            );
            let is_ext = if r.is_external { 1 } else { 0 };
            tx.execute(
                "INSERT INTO relationships(source_id, target, kind, evidence, confidence, path, line, created_at_revision, is_external)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![r.source, r.target, r.kind, r.evidence, r.confidence, rec.path, r.line as i64, rev, is_ext],
            )?;
            tx.execute(
                "INSERT INTO evidence(evidence_id, target_id, target_type, tier, confidence, source_type, source_path, source_line, recorded_at, details_json)
                 VALUES(?1, ?2, 'RELATIONSHIP', 'EXTRACTED', ?3, 'TREE_SITTER', ?4, ?5, ?6, ?7)",
                params![rel_id, r.confidence, rec.path, r.line as i64, now(), json!({"edge_type": &r.kind}).to_string()],
            ).ok();
        }
    }

    // Re-link Tier 2 dependent entities: re-extract relationships for affected dependants
    for t2_file in &tier2_relinked_files {
        let abs_t2 = root.join(t2_file);
        if let Ok(bytes) = fs::read(&abs_t2)
            && let Ok(parsed) = parse_file_ast(&root, t2_file, &bytes, &rev)
        {
            // Count affected entities in dependent file
            let ent_count: usize = tx.query_row(
                    "SELECT COUNT(*) FROM entities WHERE path = ?1 AND invalidated_at_revision IS NULL",
                    params![t2_file],
                    |r| r.get(0),
                ).unwrap_or(0);
            tier2_relinked_entities += ent_count;

            // Invalidate old relationships for this dependent file
            tx.execute(
                    "UPDATE relationships SET invalidated_at_revision = ?1 WHERE path = ?2 AND invalidated_at_revision IS NULL",
                    params![rev, t2_file],
                )?;

            // Re-insert fresh relationships
            for r in parsed.relationships {
                let rel_id = format!(
                    "rel_{}",
                    &hash(
                        format!("{}\0{}\0{}\0{}", parsed.file.path, r.kind, r.target, r.line)
                            .as_bytes()
                    )[..24]
                );
                let is_ext = if r.is_external { 1 } else { 0 };
                tx.execute(
                        "INSERT INTO relationships(source_id, target, kind, evidence, confidence, path, line, created_at_revision, is_external)
                         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                        params![r.source, r.target, r.kind, r.evidence, r.confidence, parsed.file.path, r.line as i64, rev, is_ext],
                    )?;
                tx.execute(
                        "INSERT INTO evidence(evidence_id, target_id, target_type, tier, confidence, source_type, source_path, source_line, recorded_at, details_json)
                         VALUES(?1, ?2, 'RELATIONSHIP', 'EXTRACTED', ?3, 'TREE_SITTER', ?4, ?5, ?6, ?7)",
                        params![rel_id, r.confidence, parsed.file.path, r.line as i64, now(), json!({"edge_type": &r.kind}).to_string()],
                    ).ok();
            }
        }
    }

    // Cross-file Go structural interface matching if Go files affected
    let has_go = tier1_reparsed_files
        .iter()
        .chain(tier2_relinked_files.iter())
        .any(|p| p.ends_with(".go"));
    if has_go {
        let mut go_file_asts = Vec::new();
        for (abs, rel) in &candidate_files {
            if rel.ends_with(".go")
                && let Ok(content) = fs::read_to_string(abs)
                && let Ok(ast) = crate::go_parser::extract_go_ast(&content)
            {
                go_file_asts.push((rel.clone(), ast));
            }
        }
        if !go_file_asts.is_empty() {
            let go_refs: Vec<(&str, &crate::go_parser::GoFileAst)> =
                go_file_asts.iter().map(|(p, a)| (p.as_str(), a)).collect();
            let cross_iface_rels = crate::go_parser::infer_cross_file_go_interfaces(&go_refs);
            for r in cross_iface_rels {
                let path = r.source.split("::").next().unwrap_or(&r.source);
                let rel_id = format!(
                    "rel_{}",
                    &hash(format!("{}\0{}\0{}\0{}", path, r.kind, r.target, r.line).as_bytes())
                        [..24]
                );
                let is_ext = if r.is_external { 1 } else { 0 };
                tx.execute(
                    "INSERT INTO relationships(source_id, target, kind, evidence, confidence, path, line, created_at_revision, is_external)
                     VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![r.source, r.target, r.kind, r.evidence, r.confidence, path, r.line as i64, rev, is_ext],
                )?;
                tx.execute(
                    "INSERT INTO evidence(evidence_id, target_id, target_type, tier, confidence, source_type, source_path, source_line, recorded_at, details_json)
                     VALUES(?1, ?2, 'RELATIONSHIP', 'EXTRACTED', ?3, 'TREE_SITTER', ?4, ?5, ?6, ?7)",
                    params![rel_id, r.confidence, path, r.line as i64, now(), json!({"edge_type": &r.kind}).to_string()],
                ).ok();
            }
        }
    }

    tx.execute(
        "INSERT INTO metadata(key, value) VALUES('config_hash', ?1)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        [&project_config_hash],
    )?;

    if !tier1_reparsed_files.is_empty()
        || !tier1_deleted_files.is_empty()
        || !tier1_renamed_files.is_empty()
        || !tier2_relinked_files.is_empty()
    {
        tx.execute(
            "INSERT INTO metadata(key, value) VALUES('index_generation', '1')
             ON CONFLICT(key) DO UPDATE SET value = CAST(CAST(value AS INTEGER) + 1 AS TEXT)",
            [],
        )?;
    }

    tx.commit()?;
    crate::compiler::clear_workspace_cache(&root);
    if let Err(e) = crate::knowledge_graph::sync_knowledge_graph(&root, false) {
        diagnostics.push(format!("KNOWLEDGE_GRAPH_SYNC_WARNING: {e}"));
    }

    let duration_ms = start_time.elapsed().as_secs_f64() * 1000.0;
    if let Some((rec, _sid, is_ephemeral)) = crate::insights::record_observable_span(
        &root,
        "engram-indexer",
        "index",
        "engram_indexer",
        Some("analyze_incremental"),
        "ok",
        None,
        started_at_utc,
        duration_ms,
        true,
        None,
        Some(serde_json::json!({
            "reparsed_files_count": tier1_reparsed_files.len(),
            "deleted_files_count": tier1_deleted_files.len(),
            "renamed_files_count": tier1_renamed_files.len(),
            "unchanged_files_count": unchanged_count,
            "incremental_fallback": false,
            "tier2_relinked_files": tier2_relinked_files.len(),
        })),
    ) && is_ephemeral
    {
        rec.finalize("completed", None);
    }

    Ok(IncrementalAnalysisResult {
        protocol_version: PROTOCOL_VERSION.to_string(),
        revision: rev,
        total_files,
        tier1_reparsed_files,
        tier1_deleted_files,
        tier1_renamed_files,
        tier2_relinked_files,
        tier2_relinked_entities,
        unchanged_files_count: unchanged_count,
        fast_path_hits,
        fallback_full_analysis: false,
        diagnostics,
        duration_ms,
        status: "INCREMENTAL_ANALYSIS_COMPLETE".to_string(),
    })
}
