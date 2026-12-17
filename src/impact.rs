//! Change Impact Intelligence Engine: Multi-Hop Impact Cone, Deterministic

//! Relationship Categories, Provenance Explanations, and Authorization Separation.

//!

//! Invariants:

//! 1. Impact predicts relevance; Change Contract authorizes change.

//! 2. Relationship distance does not equal confidence; preserve evidence tiers.

//! 3. IMPORT_DEPENDENT is an import relationship, distinct from guaranteed disruption.

//! 4. Provenance Explanation Accuracy: Produce verifiable, causal reasons for blast radius.

use anyhow::{Result, anyhow};

use rusqlite::{Connection, params};

use serde::{Deserialize, Serialize};

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use std::path::Path;

use crate::model::EvidenceTier;

use crate::storage::root_path;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]

pub enum ImpactCategory {
    Direct, // The target symbol or enclosing definition

    Test, // Test suites asserting against the target (TESTS)

    Implementation, // Struct ↔ Interface structural implementation (IMPLEMENTS)

    Caller, // Functions/methods referencing or invoking the target

    ImportDependent, // Workspace packages importing the target package (IMPORTS)

    Configuration, // Manifests, environment, or ecosystem configurations

    Historical, // Statistically mined Git co-change coupling
}

impl ImpactCategory {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Direct => "DIRECT",

            Self::Implementation => "IMPLEMENTATION",

            Self::Caller => "CALLER",

            Self::Test => "TEST",

            Self::ImportDependent => "IMPORT_DEPENDENT",

            Self::Configuration => "CONFIGURATION",

            Self::Historical => "HISTORICAL",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DependencyClassification {
    Workspace,
    External,
    Unresolved,
}

impl Default for DependencyClassification {
    fn default() -> Self {
        Self::Workspace
    }
}

impl DependencyClassification {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Workspace => "WORKSPACE",
            Self::External => "EXTERNAL",
            Self::Unresolved => "UNRESOLVED",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImpactRelationship {
    pub category: ImpactCategory,
    pub source: String,
    pub target: String,
    pub hop_distance: usize,
    pub evidence_tier: EvidenceTier,
    pub provenance: String,
    pub confidence: f64,
    #[serde(default)]
    pub is_external: bool,
    #[serde(skip)]
    pub classification: DependencyClassification,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImpactEntity {
    pub entity_id: String,
    pub path: String,
    pub symbol_name: Option<String>,
    pub category: ImpactCategory,
    pub hop_distance: usize,
    pub relationships: Vec<ImpactRelationship>,
    pub reason: String,
    #[serde(default)]
    pub is_external: bool,
    #[serde(skip)]
    pub classification: DependencyClassification,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ImpactMetrics {
    pub total_nodes: usize,
    pub first_party_nodes: usize,
    pub external_terminal_nodes: usize,
    #[serde(default)]
    pub unresolved_nodes: usize,
    pub traversed_edges: usize,
    pub pruned_edges: usize,
    pub max_traversal_depth: usize,
    pub payload_bytes: usize,
    pub estimated_tokens: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]

pub struct ImpactCone {
    pub target_symbol: String,

    pub target_file: Option<String>,

    pub total_hops: usize,

    pub direct_entities: Vec<ImpactEntity>,

    pub implementation_entities: Vec<ImpactEntity>,

    pub caller_entities: Vec<ImpactEntity>,

    pub test_entities: Vec<ImpactEntity>,

    pub import_dependent_entities: Vec<ImpactEntity>,

    pub historical_entities: Vec<ImpactEntity>,

    pub configuration_entities: Vec<ImpactEntity>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics: Option<ImpactMetrics>,
}

impl ImpactCone {
    /// Total count of all entities across categories.

    pub fn total_entities(&self) -> usize {
        self.direct_entities.len()
            + self.implementation_entities.len()
            + self.caller_entities.len()
            + self.test_entities.len()
            + self.import_dependent_entities.len()
            + self.historical_entities.len()
            + self.configuration_entities.len()
    }

    /// Retrieve all unique file paths in the impact cone.

    pub fn all_affected_paths(&self) -> Vec<String> {
        let mut paths = HashSet::new();

        for e in self.all_entities() {
            paths.insert(e.path.clone());
        }

        let mut sorted: Vec<String> = paths.into_iter().collect();

        sorted.sort();

        sorted
    }

    /// Retrieve all entities in deterministic priority order.

    pub fn all_entities(&self) -> Vec<&ImpactEntity> {
        let mut out = Vec::new();

        out.extend(&self.direct_entities);

        out.extend(&self.test_entities);

        out.extend(&self.implementation_entities);

        out.extend(&self.caller_entities);

        out.extend(&self.import_dependent_entities);

        out.extend(&self.historical_entities);

        out.extend(&self.configuration_entities);

        out
    }

    /// Retrieve all first-party entities in the impact cone.

    pub fn first_party_entities(&self) -> Vec<&ImpactEntity> {
        self.all_entities()
            .into_iter()
            .filter(|e| e.classification == DependencyClassification::Workspace)
            .collect()
    }

    /// Retrieve all external terminal entities in the impact cone.
    pub fn external_entities(&self) -> Vec<&ImpactEntity> {
        self.all_entities()
            .into_iter()
            .filter(|e| e.classification == DependencyClassification::External)
            .collect()
    }

    /// Retrieve all unresolved entities in the impact cone.
    pub fn unresolved_entities(&self) -> Vec<&ImpactEntity> {
        self.all_entities()
            .into_iter()
            .filter(|e| e.classification == DependencyClassification::Unresolved)
            .collect()
    }

    /// Retrieve all unique first-party file paths in the impact cone.
    pub fn first_party_paths(&self) -> Vec<String> {
        let mut paths = HashSet::new();
        for e in self.first_party_entities() {
            paths.insert(e.path.clone());
        }
        let mut sorted: Vec<String> = paths.into_iter().collect();
        sorted.sort();
        sorted
    }

    /// Retrieve all unique external dependency paths in the impact cone.
    pub fn external_paths(&self) -> Vec<String> {
        let mut paths = HashSet::new();
        for e in self.external_entities() {
            paths.insert(e.path.clone());
        }
        let mut sorted: Vec<String> = paths.into_iter().collect();
        sorted.sort();
        sorted
    }

    /// Retrieve all unique unresolved dependency paths in the impact cone.
    pub fn unresolved_paths(&self) -> Vec<String> {
        let mut paths = HashSet::new();
        for e in self.unresolved_entities() {
            paths.insert(e.path.clone());
        }
        let mut sorted: Vec<String> = paths.into_iter().collect();
        sorted.sort();
        sorted
    }

    /// Access traversal metrics if computed.

    pub fn metrics(&self) -> Option<&ImpactMetrics> {
        self.metrics.as_ref()
    }
}

/// Compute the multi-hop Impact Cone for a given target symbol or file.

/// Classify a dependency target into Workspace, External, or Unresolved.
pub fn classify_dependency(
    node: &str,
    rel_is_ext: bool,
    kind: &str,
    workspace_files: &HashSet<String>,
) -> DependencyClassification {
    classify_dependency_with_ctx(node, rel_is_ext, kind, workspace_files, None, None)
}

fn classify_dependency_with_ctx(
    node: &str,
    rel_is_ext: bool,
    kind: &str,
    workspace_files: &HashSet<String>,
    declared_modules: Option<&HashSet<String>>,
    manifests: Option<&crate::ast_deps::WorkspaceManifestInfo>,
) -> DependencyClassification {
    let clean = node.trim().replace('\\', "/");
    if clean.is_empty() {
        return DependencyClassification::Unresolved;
    }

    let file_part = clean.split("::").next().unwrap_or(&clean);

    // 0. Workspace-owned packages, crates, or declared internal namespaces (e.g., C#, Cargo, npm)
    if let Some(m) = manifests {
        if m.owns_specifier(&clean, "") || m.owns_specifier(file_part, "") {
            return DependencyClassification::Workspace;
        }
    }
    if let Some(mods) = declared_modules {
        let mod_prefix = format!("{file_part}.");
        if mods.contains(file_part) || mods.iter().any(|dm| dm.starts_with(&mod_prefix)) {
            return DependencyClassification::Workspace;
        }
    }

    // 1. Direct third-party or standard library specifiers on node or file_part
    if clean.starts_with('@')
        || clean.starts_with("std::")
        || clean.starts_with("core::")
        || clean.starts_with("alloc::")
        || clean.starts_with("java.")
        || clean.starts_with("javax.")
        || clean.contains("node_modules")
        || clean.contains("vendor/")
        || clean.contains("vendor\\")
        || clean.starts_with("rxjs")
        || clean.starts_with("lodash")
        || clean.starts_with("express")
        || file_part.starts_with('@')
        || file_part.starts_with("rxjs")
        || file_part.starts_with("lodash")
    {
        return DependencyClassification::External;
    }

    // 2. Exact workspace file match
    if workspace_files.contains(&clean) || workspace_files.contains(file_part) {
        return DependencyClassification::Workspace;
    }

    // Basename or relative suffix match in workspace
    if file_part.contains('.')
        && workspace_files
            .iter()
            .any(|f| f.ends_with(&format!("/{}", file_part)) || f == file_part)
    {
        return DependencyClassification::Workspace;
    }

    // Non-import relationships (IMPLEMENTS, TESTS, CALLS) within workspace default to first-party
    if !kind.starts_with("IMPORT") {
        if workspace_files.contains(&clean) || workspace_files.contains(file_part) {
            return DependencyClassification::Workspace;
        }
        if rel_is_ext
            || clean.starts_with('@')
            || clean.starts_with("std::")
            || clean.starts_with("core::")
            || clean.starts_with("java.")
            || file_part.starts_with('@')
            || crate::analyzer::is_external_target(file_part)
        {
            return DependencyClassification::External;
        }
        return DependencyClassification::Workspace;
    }

    // 3. Unresolved workspace paths: specifies a workspace relative or file path, but absent from workspace_files
    if file_part.starts_with('.')
        || file_part.starts_with('/')
        || file_part.starts_with("src/")
        || file_part.starts_with("projects/")
        || file_part.starts_with("app/")
        || file_part.starts_with("tests/")
        || file_part.ends_with(".ts")
        || file_part.ends_with(".js")
        || file_part.ends_with(".tsx")
        || file_part.ends_with(".jsx")
        || file_part.ends_with(".rs")
        || file_part.ends_with(".go")
        || file_part.ends_with(".java")
    {
        return DependencyClassification::Unresolved;
    }

    // 4. Confirmed external packages (bare package specifiers e.g. "chalk", "uuid")
    if rel_is_ext || crate::analyzer::is_external_target(file_part) {
        if !file_part.contains('/') && !file_part.contains('\\') && !file_part.contains('.') {
            return DependencyClassification::External;
        }
        if file_part.starts_with('@')
            || file_part.starts_with("std::")
            || file_part.starts_with("rxjs")
        {
            return DependencyClassification::External;
        }
    }

    DependencyClassification::Unresolved
}

pub fn is_external_node(
    node: &str,
    rel_is_ext: bool,
    kind: &str,
    workspace_files: &HashSet<String>,
) -> bool {
    classify_dependency(node, rel_is_ext, kind, workspace_files)
        == DependencyClassification::External
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ImpactBudgetOptions {
    pub max_depth: usize,
    pub max_entities_per_category: usize,
    pub max_relationships_per_entity: usize,
    pub prioritize_workspace: bool,
}

impl Default for ImpactBudgetOptions {
    fn default() -> Self {
        Self {
            max_depth: 2,
            max_entities_per_category: 10,
            max_relationships_per_entity: 5,
            prioritize_workspace: true,
        }
    }
}

/// Compute the multi-hop Impact Cone for a given target symbol or file.
pub fn compute_impact_cone(
    conn: &Connection,
    root: &Path,
    target: &str,
    max_depth: usize,
) -> Result<ImpactCone> {
    compute_impact_cone_scoped(conn, root, target, None, max_depth)
}

/// Compute the multi-hop Impact Cone constrained to an optional file scope.
pub fn compute_impact_cone_scoped(
    conn: &Connection,
    root: &Path,
    target: &str,
    file_scope: Option<&str>,
    max_depth: usize,
) -> Result<ImpactCone> {
    compute_impact_cone_with_budget_scoped(
        conn,
        root,
        target,
        file_scope,
        ImpactBudgetOptions {
            max_depth,
            max_entities_per_category: usize::MAX,
            max_relationships_per_entity: usize::MAX,
            prioritize_workspace: false,
        },
    )
    .map(|(cone, _)| cone)
}

/// Compute the multi-hop Impact Cone with deterministic budgeting and omission tracking.
pub fn compute_impact_cone_with_budget(
    conn: &Connection,
    root: &Path,
    target: &str,
    opts: ImpactBudgetOptions,
) -> Result<(ImpactCone, Vec<crate::budget::OmissionEntry>)> {
    compute_impact_cone_with_budget_scoped(conn, root, target, None, opts)
}

/// Compute the multi-hop Impact Cone with optional file scope, budgeting, and omission tracking.
pub fn compute_impact_cone_with_budget_scoped(
    conn: &Connection,
    root: &Path,
    target: &str,
    file_scope: Option<&str>,
    opts: ImpactBudgetOptions,
) -> Result<(ImpactCone, Vec<crate::budget::OmissionEntry>)> {
    let _root = root_path(root)?;
    let max_depth = if opts.max_depth == 0 {
        0
    } else {
        opts.max_depth.min(3)
    };
    let normalized_path_target = target.trim().replace('\\', "/");
    let trimmed_target = normalized_path_target.as_str();

    // Build set of all indexed first-party workspace files and symbols
    let mut workspace_files: HashSet<String> = HashSet::new();
    {
        let mut stmt = conn.prepare("SELECT path FROM files")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for r in rows.flatten() {
            workspace_files.insert(r.replace('\\', "/"));
        }
    }
    let mut workspace_symbol_paths: HashMap<String, Vec<String>> = HashMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT name, path FROM entity_versions WHERE invalidated_at_revision IS NULL ORDER BY path ASC",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for r in rows.flatten() {
            workspace_symbol_paths
                .entry(r.0)
                .or_default()
                .push(r.1.replace('\\', "/"));
        }
    }
    let mut declared_modules: HashSet<String> = HashSet::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT DISTINCT target FROM relationships WHERE kind = 'DECLARES_MODULE' AND invalidated_at_revision IS NULL",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
            for r in rows.flatten() {
                if !r.trim().is_empty() {
                    declared_modules.insert(r.trim().to_string());
                }
            }
        }
    }
    let workspace_manifests = crate::ast_deps::load_workspace_manifest_info(root);

    // 1. Locate Direct Target Entities in SQLite using unified scoped resolution
    let mut direct_entities = Vec::new();
    let mut target_file: Option<String> = None;
    let is_file_target =
        match resolve_target_resolution_scoped(conn, root, trimmed_target, file_scope)? {
            TargetResolutionOutcome::MatchedSymbols { rows } => {
                push_direct_entity_rows(rows, &mut target_file, &mut direct_entities);
                false
            }
            TargetResolutionOutcome::MatchedFile { path } => {
                target_file = Some(path.clone());
                let mut file_stmt = conn.prepare(
                    "SELECT entity_id, path, name, kind, start_line, signature
                 FROM entity_versions
                 WHERE path = ?1 AND invalidated_at_revision IS NULL
                 ORDER BY start_line ASC",
                )?;
                let file_rows: Vec<EntityLookupRow> = file_stmt
                    .query_map(params![&path], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, usize>(4)?,
                            r.get::<_, String>(5)?,
                        ))
                    })?
                    .flatten()
                    .collect();
                if !file_rows.is_empty() {
                    push_direct_entity_rows(file_rows, &mut target_file, &mut direct_entities);
                } else {
                    direct_entities.push(ImpactEntity {
                        entity_id: format!("file_{}", path),
                        path: path.clone(),
                        symbol_name: None,
                        category: ImpactCategory::Direct,
                        hop_distance: 0,
                        relationships: Vec::new(),
                        reason: format!("Direct target file {}", path),
                        is_external: false,
                        classification: DependencyClassification::Workspace,
                    });
                }
                true
            }
            TargetResolutionOutcome::Ambiguous { message, .. } => {
                return Err(anyhow!(message));
            }
            TargetResolutionOutcome::NotFound { message } => {
                return Err(anyhow!(message));
            }
        };

    // Capture exact declaration line spans for symbol-scoped hop-0 filtering
    let mut direct_symbol_spans: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
    if !is_file_target {
        if let Ok(mut span_stmt) = conn.prepare(
            "SELECT start_line, end_line FROM entity_versions WHERE entity_id = ?1 AND invalidated_at_revision IS NULL LIMIT 1",
        ) {
            for d in &direct_entities {
                if let Ok((sl, el)) = span_stmt.query_row([&d.entity_id], |r| {
                    Ok((r.get::<_, usize>(0)?, r.get::<_, usize>(1)?))
                }) {
                    direct_symbol_spans.entry(d.path.clone()).or_default().push((sl, el.max(sl)));
                }
            }
        }
    }

    let resolved_target_file = target_file
        .clone()
        .unwrap_or_else(|| trimmed_target.to_string());

    // 2. Multi-Hop Breadth-First Expansion
    let mut visited_nodes: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<(String, usize, String)> = VecDeque::new(); // (node_id_or_path, depth, current_file)
    let mut enqueued: HashSet<String> = HashSet::new();

    for d in &direct_entities {
        visited_nodes.insert(d.path.clone());
        if let Some(ref sym) = d.symbol_name {
            let sym_key = format!("{}::{}", d.path, sym);
            visited_nodes.insert(sym_key.clone());
            if enqueued.insert(sym_key.clone()) {
                queue.push_back((sym_key, 0, d.path.clone()));
            }
            if is_file_target && enqueued.insert(d.path.clone()) {
                queue.push_back((d.path.clone(), 0, d.path.clone()));
            }
        } else if enqueued.insert(d.path.clone()) {
            queue.push_back((d.path.clone(), 0, d.path.clone()));
        }
    }

    let mut collected_entities: HashMap<String, ImpactEntity> = HashMap::new();
    let mut traversed_edges = 0usize;
    let mut pruned_edges = 0usize;
    let mut max_observed_depth = 0usize;

    let mut import_check_cache: HashMap<(String, String), bool> = HashMap::new();
    let curr_workspace_files = &workspace_files;

    while let Some((curr_node, curr_depth, curr_file)) = queue.pop_front() {
        if curr_depth >= max_depth {
            continue;
        }

        let next_depth = curr_depth + 1;
        if next_depth > max_observed_depth {
            max_observed_depth = next_depth;
        }

        // A. Outgoing relationships: curr_node -> target
        if !(curr_depth > 0 && crate::ast_deps::is_test_suite_path(&curr_file)) {
            let prefix_start = format!("{}::", curr_node);
            let prefix_end = format!("{}::\u{ffff}", curr_node);
            let symbol_scoped_depth0 = curr_depth == 0 && !is_file_target && curr_node != curr_file;
            let mut stmt = if symbol_scoped_depth0 {
                conn.prepare_cached(
                    "SELECT source_id, target, kind, evidence, confidence, path, line, is_external
                     FROM relationships
                     WHERE source_id = ?1 AND kind != 'DECLARES_MODULE' AND invalidated_at_revision IS NULL
                     UNION
                     SELECT source_id, target, kind, evidence, confidence, path, line, is_external
                     FROM relationships
                     WHERE source_id >= ?2 AND source_id < ?3 AND kind != 'DECLARES_MODULE' AND invalidated_at_revision IS NULL
                     UNION
                     SELECT source_id, target, kind, evidence, confidence, path, line, is_external
                     FROM relationships
                     WHERE path = ?4 AND kind NOT IN ('DECLARES_MODULE', 'IMPORTS', 'IMPORTS_SYMBOL', 'REEXPORTS') AND invalidated_at_revision IS NULL",
                )?
            } else {
                conn.prepare_cached(
                    "SELECT source_id, target, kind, evidence, confidence, path, line, is_external
                     FROM relationships
                     WHERE source_id = ?1 AND kind != 'DECLARES_MODULE' AND invalidated_at_revision IS NULL
                     UNION
                     SELECT source_id, target, kind, evidence, confidence, path, line, is_external
                     FROM relationships
                     WHERE source_id >= ?2 AND source_id < ?3 AND kind != 'DECLARES_MODULE' AND invalidated_at_revision IS NULL
                     UNION
                     SELECT source_id, target, kind, evidence, confidence, path, line, is_external
                     FROM relationships
                     WHERE path = ?1 AND kind != 'DECLARES_MODULE' AND invalidated_at_revision IS NULL",
                )?
            };

            let map_out_row = |r: &rusqlite::Row<'_>| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, f64>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, usize>(6)?,
                    r.get::<_, i64>(7).unwrap_or(0),
                ))
            };
            let out_rows: Vec<(String, String, String, String, f64, String, usize, i64)> =
                if symbol_scoped_depth0 {
                    stmt.query_map(
                        params![&curr_node, &prefix_start, &prefix_end, &curr_file],
                        map_out_row,
                    )?
                    .flatten()
                    .collect()
                } else {
                    stmt.query_map(params![&curr_node, &prefix_start, &prefix_end], map_out_row)?
                        .flatten()
                        .collect()
                };

            for row in out_rows {
                let (
                    source_id,
                    target,
                    kind,
                    evidence,
                    confidence,
                    _rel_path,
                    line,
                    rel_is_ext_int,
                ) = row;
                if symbol_scoped_depth0 {
                    let explicitly_from_symbol =
                        source_id == curr_node || source_id.starts_with(&prefix_start);
                    let within_span = direct_symbol_spans
                        .get(&curr_file)
                        .map(|spans| spans.iter().any(|&(sl, el)| line >= sl && line <= el))
                        .unwrap_or(false);
                    if !explicitly_from_symbol && !within_span {
                        continue;
                    }
                }
                traversed_edges += 1;
                let target_clean = target.trim();
                let is_py_unres_or_shadowed = evidence == "PYTHON_UNRESOLVED_ALIAS_CALL"
                    || evidence == "PYTHON_SHADOWED_LOCAL_CALL"
                    || evidence == "PYTHON_UNRESOLVED_ALIAS_REF";
                let curr_is_test = crate::ast_deps::is_test_suite_path(&curr_file);
                let sym_paths_opt = if !is_py_unres_or_shadowed
                    && !target_clean.contains('/')
                    && !target_clean.contains('\\')
                    && !target_clean.contains("::")
                    && rel_is_ext_int == 0
                    && !kind.starts_with("IMPORT")
                {
                    workspace_symbol_paths.get(target_clean).or_else(|| {
                        target_clean
                            .rsplit_once('.')
                            .and_then(|(_, bare)| workspace_symbol_paths.get(bare))
                    })
                } else {
                    None
                };
                let resolved_sym_file = sym_paths_opt.and_then(|paths| {
                    let valid_paths: Vec<String> = paths
                        .iter()
                        .filter(|p| {
                            let p_str = p.as_str();
                            if p_str == curr_file {
                                return true;
                            }
                            let p_is_test = crate::ast_deps::is_test_suite_path(p_str);
                            if !curr_is_test && p_is_test {
                                return false;
                            }
                            has_import_or_barrel_link(
                                conn,
                                &curr_file,
                                p_str,
                                &mut import_check_cache,
                            ) || same_dir_package_match(&curr_file, p_str)
                        })
                        .cloned()
                        .collect();
                    if valid_paths.len() == 1 {
                        Some(valid_paths[0].clone())
                    } else if valid_paths.len() > 1 {
                        let curr_dir = Path::new(&curr_file)
                            .parent()
                            .and_then(|p| p.to_str())
                            .unwrap_or("");
                        valid_paths
                            .iter()
                            .find(|p| *p == &curr_file)
                            .or_else(|| {
                                if !curr_dir.is_empty() {
                                    valid_paths.iter().find(|p| {
                                        Path::new(p.as_str()).parent().and_then(|dp| dp.to_str())
                                            == Some(curr_dir)
                                    })
                                } else {
                                    None
                                }
                            })
                            .cloned()
                    } else {
                        None
                    }
                });
                let is_rejected_bare_symbol =
                    sym_paths_opt.is_some() && resolved_sym_file.is_none();

                // Skip type/symbol references back to self or the seed target file to avoid self-loop inflation
                if kind == "REFERENCES" {
                    if let Some(ref sym_f) = resolved_sym_file {
                        if sym_f == &curr_file || sym_f == &resolved_target_file {
                            continue;
                        }
                    } else if target_clean == resolved_target_file {
                        continue;
                    }
                }

                let target_file_part = resolved_sym_file
                    .as_deref()
                    .unwrap_or_else(|| target_clean.split("::").next().unwrap_or(target_clean));

                let classification = if is_py_unres_or_shadowed || is_rejected_bare_symbol {
                    DependencyClassification::Unresolved
                } else if resolved_sym_file.is_some() {
                    DependencyClassification::Workspace
                } else {
                    classify_dependency_with_ctx(
                        target_clean,
                        rel_is_ext_int != 0,
                        &kind,
                        &workspace_files,
                        Some(&declared_modules),
                        Some(&workspace_manifests),
                    )
                };
                let is_ext = classification == DependencyClassification::External;
                let is_unresolved = classification == DependencyClassification::Unresolved;

                let (cat, prov) = match kind.as_str() {
                    "IMPLEMENTS" => (
                        ImpactCategory::Implementation,
                        match classification {
                            DependencyClassification::External => {
                                format!(
                                    "IMPLEMENTS external interface {} (line {})",
                                    target_clean, line
                                )
                            }
                            DependencyClassification::Unresolved => {
                                format!(
                                    "IMPLEMENTS unresolved interface {} (line {})",
                                    target_clean, line
                                )
                            }
                            DependencyClassification::Workspace => {
                                format!("IMPLEMENTS interface {} (line {})", target_clean, line)
                            }
                        },
                    ),
                    "TESTS" => (
                        if crate::ast_deps::is_test_suite_path(target_file_part) {
                            ImpactCategory::Test
                        } else {
                            ImpactCategory::ImportDependent
                        },
                        match classification {
                            DependencyClassification::External => {
                                format!("TESTS external target {} (line {})", target_clean, line)
                            }
                            DependencyClassification::Unresolved => {
                                format!("TESTS unresolved target {} (line {})", target_clean, line)
                            }
                            DependencyClassification::Workspace => {
                                format!("TESTS assertion target {} (line {})", target_clean, line)
                            }
                        },
                    ),
                    "CALLS" => (
                        if classification == DependencyClassification::Workspace {
                            ImpactCategory::Caller
                        } else {
                            ImpactCategory::ImportDependent
                        },
                        match classification {
                            DependencyClassification::External => {
                                format!(
                                    "CALLS external invocation target {} (line {})",
                                    target_clean, line
                                )
                            }
                            DependencyClassification::Unresolved => {
                                format!(
                                    "CALLS unresolved invocation target {} (line {})",
                                    target_clean, line
                                )
                            }
                            DependencyClassification::Workspace => {
                                format!("CALLS invocation target {} (line {})", target_clean, line)
                            }
                        },
                    ),
                    "IMPORTS" => (
                        ImpactCategory::ImportDependent,
                        match classification {
                            DependencyClassification::External => {
                                format!(
                                    "IMPORTS external dependency {} (line {})",
                                    target_clean, line
                                )
                            }
                            DependencyClassification::Unresolved => {
                                format!(
                                    "IMPORTS unresolved dependency target {} (line {})",
                                    target_clean, line
                                )
                            }
                            DependencyClassification::Workspace => {
                                format!(
                                    "IMPORTS dependency target {} (line {})",
                                    target_clean, line
                                )
                            }
                        },
                    ),
                    _ => (
                        ImpactCategory::ImportDependent,
                        match classification {
                            DependencyClassification::External => {
                                format!(
                                    "{} external relationship to {} (line {})",
                                    kind, target_clean, line
                                )
                            }
                            DependencyClassification::Unresolved => {
                                format!(
                                    "{} unresolved relationship to {} (line {})",
                                    kind, target_clean, line
                                )
                            }
                            DependencyClassification::Workspace => {
                                format!("{} relationship to {} (line {})", kind, target_clean, line)
                            }
                        },
                    ),
                };

                let rel = ImpactRelationship {
                    category: cat,
                    source: source_id,
                    target: target_clean.to_string(),
                    hop_distance: next_depth,
                    evidence_tier: parse_evidence_tier(&evidence),
                    provenance: prov.clone(),
                    confidence,
                    is_external: is_ext,
                    classification,
                };

                record_or_merge_entity(
                    &mut collected_entities,
                    target_file_part,
                    target_clean,
                    cat,
                    next_depth,
                    rel,
                    prov,
                    is_ext,
                    classification,
                    opts.max_relationships_per_entity,
                );

                if is_ext {
                    pruned_edges += 1;
                    visited_nodes.insert(target_clean.to_string());
                    visited_nodes.insert(target_file_part.to_string());
                    // Terminal leaf: NEVER push external nodes to the queue!
                    continue;
                }

                if is_unresolved {
                    visited_nodes.insert(target_clean.to_string());
                    visited_nodes.insert(target_file_part.to_string());
                    // Terminal leaf: NEVER push unresolved nodes to the queue!
                    continue;
                }

                if !visited_nodes.contains(target_clean) {
                    visited_nodes.insert(target_clean.to_string());
                    let is_new_file = visited_nodes.insert(target_file_part.to_string());
                    if next_depth < max_depth && (resolved_sym_file.is_none() || is_new_file) {
                        let q_node = resolved_sym_file
                            .clone()
                            .unwrap_or_else(|| target_clean.to_string());
                        queue.push_back((q_node, next_depth, target_file_part.to_string()));
                    }
                }
            }
        }

        // B. Incoming relationships: source -> curr_node (reverse dependency query)
        {
            let incoming_rows = collect_incoming_edges_for_node(
                conn,
                &curr_node,
                &curr_file,
                curr_workspace_files,
                &mut import_check_cache,
            )?;

            for row in incoming_rows {
                let (
                    source_id,
                    target,
                    kind,
                    evidence,
                    confidence,
                    _rel_path,
                    line,
                    rel_is_ext_int,
                ) = row;
                traversed_edges += 1;
                let source_clean = source_id.trim();
                let source_file_part = source_clean.split("::").next().unwrap_or(source_clean);

                let classification = classify_dependency_with_ctx(
                    source_clean,
                    rel_is_ext_int != 0,
                    &kind,
                    &workspace_files,
                    Some(&declared_modules),
                    Some(&workspace_manifests),
                );
                let is_ext = classification == DependencyClassification::External;
                let is_unresolved = classification == DependencyClassification::Unresolved;

                let (cat, prov) = match kind.as_str() {
                    "IMPLEMENTS" => (
                        ImpactCategory::Implementation,
                        match classification {
                            DependencyClassification::External => {
                                format!(
                                    "Implemented by external struct {} (line {})",
                                    source_clean, line
                                )
                            }
                            DependencyClassification::Unresolved => {
                                format!(
                                    "Implemented by unresolved struct {} (line {})",
                                    source_clean, line
                                )
                            }
                            DependencyClassification::Workspace => {
                                format!("Implemented by struct {} (line {})", source_clean, line)
                            }
                        },
                    ),
                    "TESTS" => (
                        if crate::ast_deps::is_test_suite_path(source_file_part) {
                            ImpactCategory::Test
                        } else if source_clean.contains("::") {
                            ImpactCategory::Caller
                        } else {
                            ImpactCategory::ImportDependent
                        },
                        match classification {
                            DependencyClassification::External => {
                                format!(
                                    "Asserted by external test file {} (line {})",
                                    source_clean, line
                                )
                            }
                            DependencyClassification::Unresolved => {
                                format!(
                                    "Asserted by unresolved test file {} (line {})",
                                    source_clean, line
                                )
                            }
                            DependencyClassification::Workspace => {
                                format!("Asserted by test file {} (line {})", source_clean, line)
                            }
                        },
                    ),
                    "CALLS" => (
                        if matches!(
                            crate::ast_deps::classify_test_role(source_file_part),
                            crate::ast_deps::TestFileRole::TestSuite
                        ) {
                            ImpactCategory::Test
                        } else {
                            ImpactCategory::Caller
                        },
                        match classification {
                            DependencyClassification::External => {
                                format!(
                                    "Invoked by external caller {} (line {})",
                                    source_clean, line
                                )
                            }
                            DependencyClassification::Unresolved => {
                                format!(
                                    "Invoked by unresolved caller {} (line {})",
                                    source_clean, line
                                )
                            }
                            DependencyClassification::Workspace => {
                                format!("Invoked by caller {} (line {})", source_clean, line)
                            }
                        },
                    ),
                    "IMPORTS" => (
                        ImpactCategory::ImportDependent,
                        match classification {
                            DependencyClassification::External => {
                                format!(
                                    "Imported by external dependent package {} (line {})",
                                    source_clean, line
                                )
                            }
                            DependencyClassification::Unresolved => {
                                format!(
                                    "Imported by unresolved dependent package {} (line {})",
                                    source_clean, line
                                )
                            }
                            DependencyClassification::Workspace => {
                                format!(
                                    "Imported by dependent package {} (line {})",
                                    source_clean, line
                                )
                            }
                        },
                    ),
                    _ => (
                        ImpactCategory::ImportDependent,
                        match classification {
                            DependencyClassification::External => {
                                format!("Referenced by external {} (line {})", source_clean, line)
                            }
                            DependencyClassification::Unresolved => {
                                format!("Referenced by unresolved {} (line {})", source_clean, line)
                            }
                            DependencyClassification::Workspace => {
                                format!("Referenced by {} (line {})", source_clean, line)
                            }
                        },
                    ),
                };

                let rel = ImpactRelationship {
                    category: cat,
                    source: source_clean.to_string(),
                    target: target.clone(),
                    hop_distance: next_depth,
                    evidence_tier: parse_evidence_tier(&evidence),
                    provenance: prov.clone(),
                    confidence,
                    is_external: is_ext,
                    classification,
                };

                record_or_merge_entity(
                    &mut collected_entities,
                    source_file_part,
                    source_clean,
                    cat,
                    next_depth,
                    rel,
                    prov,
                    is_ext,
                    classification,
                    opts.max_relationships_per_entity,
                );

                if is_ext {
                    pruned_edges += 1;
                    visited_nodes.insert(source_clean.to_string());
                    visited_nodes.insert(source_file_part.to_string());
                    // Terminal leaf: NEVER push external nodes to the queue!
                    continue;
                }

                if is_unresolved {
                    visited_nodes.insert(source_clean.to_string());
                    visited_nodes.insert(source_file_part.to_string());
                    // Terminal leaf: NEVER push unresolved nodes to the queue!
                    continue;
                }

                if !visited_nodes.contains(source_clean) {
                    visited_nodes.insert(source_clean.to_string());
                    visited_nodes.insert(source_file_part.to_string());
                    if next_depth < max_depth {
                        queue.push_back((
                            source_clean.to_string(),
                            next_depth,
                            source_file_part.to_string(),
                        ));
                    }
                }
            }
        }

        // C. Statistical Git Co-Change Signals (Historical Evidence)
        if let Ok(cochanges) =
            crate::git_history::get_cochanges_for_file_conn(conn, &curr_file, 0.25)
        {
            for cochange in cochanges {
                let partner = cochange.target_file.replace('\\', "/");
                if visited_nodes.contains(&partner) {
                    continue;
                }
                // Verify partner is in workspace_files
                if !workspace_files.is_empty() && !workspace_files.contains(&partner) {
                    continue;
                }

                traversed_edges += 1;

                let prov = format!(
                    "Historically co-changes in {} commits (P={:.2}, Lift={:.2})",
                    cochange.support, cochange.conditional_probability, cochange.lift
                );

                let rel = ImpactRelationship {
                    category: ImpactCategory::Historical,
                    source: curr_file.clone(),
                    target: partner.clone(),
                    hop_distance: next_depth,
                    evidence_tier: EvidenceTier::Historical,
                    provenance: prov.clone(),
                    confidence: cochange.conditional_probability,
                    is_external: false,
                    classification: DependencyClassification::Workspace,
                };

                record_or_merge_entity(
                    &mut collected_entities,
                    &partner,
                    &partner,
                    ImpactCategory::Historical,
                    next_depth,
                    rel,
                    prov,
                    false,
                    DependencyClassification::Workspace,
                    opts.max_relationships_per_entity,
                );

                visited_nodes.insert(partner.clone());
            }
        }
    }

    // 3. Bucket and group into ImpactCone
    let mut implementation_entities = Vec::new();
    let mut caller_entities = Vec::new();
    let mut test_entities = Vec::new();
    let mut import_dependent_entities = Vec::new();
    let mut historical_entities = Vec::new();
    let mut configuration_entities = Vec::new();

    for (_, entity) in collected_entities {
        // Exclude direct target entities from secondary buckets
        if direct_entities.iter().any(|d| d.path == entity.path) {
            continue;
        }

        match entity.category {
            ImpactCategory::Implementation => implementation_entities.push(entity),
            ImpactCategory::Caller => caller_entities.push(entity),
            ImpactCategory::Test => test_entities.push(entity),
            ImpactCategory::ImportDependent => import_dependent_entities.push(entity),
            ImpactCategory::Historical => historical_entities.push(entity),
            ImpactCategory::Configuration => configuration_entities.push(entity),
            ImpactCategory::Direct => {}
        }
    }

    // Sort entities within each category by hop distance, then path, then symbol name for deterministic outputs
    let sort_fn = |a: &ImpactEntity, b: &ImpactEntity| {
        let cls_cmp = if opts.prioritize_workspace {
            (a.classification != DependencyClassification::Workspace)
                .cmp(&(b.classification != DependencyClassification::Workspace))
                .then_with(|| a.is_external.cmp(&b.is_external))
        } else {
            std::cmp::Ordering::Equal
        };
        cls_cmp
            .then_with(|| a.hop_distance.cmp(&b.hop_distance))
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.symbol_name.cmp(&b.symbol_name))
    };

    direct_entities.sort_by(sort_fn);
    implementation_entities.sort_by(sort_fn);
    caller_entities.sort_by(sort_fn);
    test_entities.sort_by(sort_fn);
    import_dependent_entities.sort_by(sort_fn);
    historical_entities.sort_by(sort_fn);
    configuration_entities.sort_by(sort_fn);

    // Prune categories to budget and record omissions
    let mut omissions = Vec::new();
    if opts.max_entities_per_category < usize::MAX {
        let mut prune_category =
            |entities: &mut Vec<ImpactEntity>, cat_name: &str, priority: usize| {
                if entities.len() > opts.max_entities_per_category {
                    let dropped = entities.split_off(opts.max_entities_per_category);
                    for item in dropped {
                        omissions.push(crate::budget::OmissionEntry {
                            context_item_id: item.entity_id.clone(),
                            symbol: item.symbol_name.clone(),
                            file: item.path.clone(),
                            context_type: cat_name.to_string(),
                            priority_tier: priority,
                            original_token_count: 50,
                            included_token_count: 0,
                            omitted_token_count: 50,
                            omission_reason: format!(
                                "Exceeded max_entities_per_category limit ({})",
                                opts.max_entities_per_category
                            ),
                            omission_status: "CAPACITY_PRUNED".to_string(),
                            retrievable_via_targeted_request: true,
                        });
                    }
                }
            };

        prune_category(&mut import_dependent_entities, "IMPORT_DEPENDENT", 3);
        prune_category(&mut caller_entities, "CALLER", 3);
        prune_category(&mut implementation_entities, "IMPLEMENTATION", 2);
        prune_category(&mut test_entities, "TEST", 5);
        prune_category(&mut historical_entities, "HISTORICAL", 5);
        prune_category(&mut configuration_entities, "CONFIGURATION", 3);
    }

    // Also sort relationships within each entity deterministically
    let sort_rel = |a: &ImpactRelationship, b: &ImpactRelationship| {
        a.hop_distance
            .cmp(&b.hop_distance)
            .then_with(|| a.category.cmp(&b.category))
            .then_with(|| a.source.cmp(&b.source))
            .then_with(|| a.target.cmp(&b.target))
    };
    for e in &mut direct_entities {
        e.relationships.sort_by(sort_rel);
    }
    for e in &mut implementation_entities {
        e.relationships.sort_by(sort_rel);
    }
    for e in &mut caller_entities {
        e.relationships.sort_by(sort_rel);
    }
    for e in &mut test_entities {
        e.relationships.sort_by(sort_rel);
    }
    for e in &mut import_dependent_entities {
        e.relationships.sort_by(sort_rel);
    }
    for e in &mut historical_entities {
        e.relationships.sort_by(sort_rel);
    }
    for e in &mut configuration_entities {
        e.relationships.sort_by(sort_rel);
    }

    // 4. Compute traversal metrics
    let mut total_nodes = 0usize;
    let mut first_party_nodes = 0usize;
    let mut external_terminal_nodes = 0usize;
    let mut unresolved_nodes = 0usize;

    for e in direct_entities
        .iter()
        .chain(implementation_entities.iter())
        .chain(caller_entities.iter())
        .chain(test_entities.iter())
        .chain(import_dependent_entities.iter())
        .chain(historical_entities.iter())
        .chain(configuration_entities.iter())
    {
        total_nodes += 1;
        match e.classification {
            DependencyClassification::External => external_terminal_nodes += 1,
            DependencyClassification::Workspace => first_party_nodes += 1,
            DependencyClassification::Unresolved => unresolved_nodes += 1,
        }
    }

    let mut cone = ImpactCone {
        target_symbol: trimmed_target.to_string(),
        target_file: Some(resolved_target_file),
        total_hops: max_depth,
        direct_entities,
        implementation_entities,
        caller_entities,
        test_entities,
        import_dependent_entities,
        historical_entities,
        configuration_entities,
        metrics: None,
    };

    let payload_bytes = serde_json::to_string(&cone).map(|s| s.len()).unwrap_or(0);
    let estimated_tokens = (payload_bytes + 3) / 4;

    let metrics = ImpactMetrics {
        total_nodes,
        first_party_nodes,
        external_terminal_nodes,
        unresolved_nodes,
        traversed_edges,
        pruned_edges,
        max_traversal_depth: max_observed_depth,
        payload_bytes,
        estimated_tokens,
    };

    cone.metrics = Some(metrics);

    Ok((cone, omissions))
}

fn record_or_merge_entity(
    entities: &mut HashMap<String, ImpactEntity>,
    file_path: &str,
    symbol_or_path: &str,
    category: ImpactCategory,
    hop_distance: usize,
    rel: ImpactRelationship,
    reason: String,
    is_external: bool,
    classification: DependencyClassification,
    max_relationships_per_entity: usize,
) {
    let key = file_path.to_string();
    let entry = entities.entry(key).or_insert_with(|| ImpactEntity {
        entity_id: format!("imp_{}", file_path.replace(['/', '.', '\\', ':'], "_")),
        path: file_path.to_string(),
        symbol_name: if symbol_or_path.contains("::") {
            symbol_or_path.split("::").nth(1).map(String::from)
        } else {
            None
        },
        category,
        hop_distance,
        relationships: Vec::new(),
        reason,
        is_external,
        classification,
    });

    if category < entry.category {
        entry.category = category;
        entry.reason = rel.provenance.clone();
    }
    entry.hop_distance = entry.hop_distance.min(hop_distance);
    // Classification precedence: Workspace > External > Unresolved
    if entry.classification == DependencyClassification::Unresolved
        && classification != DependencyClassification::Unresolved
    {
        entry.classification = classification;
    } else if entry.classification == DependencyClassification::External
        && classification == DependencyClassification::Workspace
    {
        entry.classification = classification;
    }
    entry.is_external = entry.classification == DependencyClassification::External;

    // Deduplicate and cap relationships
    if !entry.relationships.iter().any(|r| {
        r.source == rel.source
            && r.target == rel.target
            && r.category == rel.category
            && r.provenance == rel.provenance
    }) {
        if entry.relationships.len() < max_relationships_per_entity {
            entry.relationships.push(rel);
        }
    }
}

fn parse_evidence_tier(tier: &str) -> EvidenceTier {
    match tier {
        "EXPLICIT" => EvidenceTier::Explicit,
        "VERIFIED" => EvidenceTier::Verified,
        "HISTORICAL" => EvidenceTier::Historical,
        "INFERRED" => EvidenceTier::Inferred,
        "PROVISIONAL" => EvidenceTier::Provisional,
        _ => EvidenceTier::Extracted,
    }
}

/// Format the impact cone into human-readable inspect output.
pub fn format_impact_explanation(cone: &ImpactCone) -> String {
    let mut out = String::new();

    out.push_str("🎯 TARGET\n");
    out.push_str(&format!("  {}\n", cone.target_symbol));
    if let Some(ref f) = cone.target_file {
        out.push_str(&format!("  Path: {}\n", f));
    }
    out.push('\n');

    out.push_str("💥 IMPACT BLAST RADIUS\n");

    if !cone.direct_entities.is_empty() {
        out.push_str("  DIRECT:\n");
        for e in &cone.direct_entities {
            out.push_str(&format!("    • {} (hop {})\n", e.path, e.hop_distance));
        }
    }

    if !cone.implementation_entities.is_empty() {
        out.push_str("  IMPLEMENTATION:\n");
        for e in &cone.implementation_entities {
            out.push_str(&format!("    • {} (hop {})\n", e.path, e.hop_distance));
        }
    }

    if !cone.caller_entities.is_empty() {
        out.push_str("  CALLER:\n");
        for e in &cone.caller_entities {
            out.push_str(&format!("    • {} (hop {})\n", e.path, e.hop_distance));
        }
    }

    if !cone.test_entities.is_empty() {
        out.push_str("  TEST:\n");
        for e in &cone.test_entities {
            out.push_str(&format!("    • {} (hop {})\n", e.path, e.hop_distance));
        }
    }

    if !cone.import_dependent_entities.is_empty() {
        out.push_str("  IMPORT_DEPENDENT:\n");
        for e in &cone.import_dependent_entities {
            let ext_tag = match e.classification {
                DependencyClassification::External => " [EXTERNAL TERMINAL]",
                DependencyClassification::Unresolved => " [UNRESOLVED]",
                DependencyClassification::Workspace => "",
            };
            out.push_str(&format!(
                "    • {}{} (hop {})\n",
                e.path, ext_tag, e.hop_distance
            ));
        }
    }

    if !cone.historical_entities.is_empty() {
        out.push_str("  HISTORICAL:\n");
        for e in &cone.historical_entities {
            out.push_str(&format!("    • {} (hop {})\n", e.path, e.hop_distance));
        }
    }

    if !cone.configuration_entities.is_empty() {
        out.push_str("  CONFIGURATION:\n");
        for e in &cone.configuration_entities {
            out.push_str(&format!("    • {} (hop {})\n", e.path, e.hop_distance));
        }
    }

    let has_dependents = !cone.implementation_entities.is_empty()
        || !cone.caller_entities.is_empty()
        || !cone.test_entities.is_empty()
        || !cone.import_dependent_entities.is_empty()
        || !cone.historical_entities.is_empty()
        || !cone.configuration_entities.is_empty();

    if !has_dependents {
        out.push_str("  (No downstream dependents, tests, or callers detected in index)\n");
    }

    if let Some(ref m) = cone.metrics {
        out.push_str("\n📊 TRAVERSAL METRICS\n");
        out.push_str(&format!("  Total Nodes: {}\n", m.total_nodes));
        out.push_str(&format!("  First-Party Nodes: {}\n", m.first_party_nodes));
        out.push_str(&format!(
            "  External Terminal Nodes: {}\n",
            m.external_terminal_nodes
        ));
        out.push_str(&format!("  Unresolved Nodes: {}\n", m.unresolved_nodes));
        out.push_str(&format!("  Traversed Edges: {}\n", m.traversed_edges));
        out.push_str(&format!("  Pruned Edges: {}\n", m.pruned_edges));
        out.push_str(&format!(
            "  Max Traversal Depth: {}\n",
            m.max_traversal_depth
        ));
        out.push_str(&format!("  Payload Size: {} bytes\n", m.payload_bytes));
        out.push_str(&format!("  Estimated Tokens: ~{}\n", m.estimated_tokens));
    }

    out.push_str("\n🔍 PROVENANCE (WHY)\n");
    for e in cone.all_entities() {
        out.push_str(&format!("  {}\n", e.path));
        out.push_str(&format!("    └─ Category: {}\n", e.category.as_str()));
        for r in &e.relationships {
            out.push_str(&format!(
                "       └─ {} ({:?}, confidence: {:.2})\n",
                r.provenance, r.evidence_tier, r.confidence
            ));
        }
    }

    out
}

type EntityLookupRow = (String, String, String, String, usize, String);

fn escape_sqlite_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn push_direct_entity_rows(
    rows: impl IntoIterator<Item = EntityLookupRow>,
    target_file: &mut Option<String>,
    direct_entities: &mut Vec<ImpactEntity>,
) {
    for row in rows {
        if target_file.is_none() {
            *target_file = Some(row.1.clone());
        }
        direct_entities.push(ImpactEntity {
            entity_id: row.0,
            path: row.1.clone(),
            symbol_name: Some(row.2.clone()),
            category: ImpactCategory::Direct,
            hop_distance: 0,
            relationships: Vec::new(),
            reason: format!("Target entity {} ({}) at line {}", row.2, row.3, row.4),
            is_external: false,
            classification: DependencyClassification::Workspace,
        });
    }
}

pub(crate) enum TargetResolutionOutcome {
    MatchedSymbols {
        rows: Vec<EntityLookupRow>,
    },
    MatchedFile {
        path: String,
    },
    Ambiguous {
        candidates: Vec<String>,
        message: String,
    },
    NotFound {
        message: String,
    },
}

fn strip_script_ext(p: &str) -> &str {
    p.strip_suffix(".ts")
        .or_else(|| p.strip_suffix(".tsx"))
        .or_else(|| p.strip_suffix(".js"))
        .or_else(|| p.strip_suffix(".jsx"))
        .or_else(|| p.strip_suffix(".mjs"))
        .or_else(|| p.strip_suffix(".cjs"))
        .or_else(|| p.strip_suffix(".mts"))
        .or_else(|| p.strip_suffix(".cts"))
        .unwrap_or(p)
}

fn looks_like_file_path(s: &str) -> bool {
    if s.contains('/') || s.contains('\\') {
        return true;
    }
    matches!(
        Path::new(s)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some(
            "rs" | "py"
                | "ts"
                | "tsx"
                | "js"
                | "jsx"
                | "mjs"
                | "cjs"
                | "go"
                | "java"
                | "cs"
                | "kt"
                | "kts"
                | "rb"
                | "php"
                | "swift"
                | "c"
                | "cc"
                | "cpp"
                | "h"
                | "hpp"
        )
    )
}

fn same_dir_package_match(a: &str, b: &str) -> bool {
    let ext_a = Path::new(a)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let ext_b = Path::new(b)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_pkg_lang = matches!(ext_a.as_str(), "go" | "cs" | "java" | "kt") && ext_a == ext_b;
    if !is_pkg_lang {
        return false;
    }
    let dir_a = Path::new(a).parent().and_then(|p| p.to_str()).unwrap_or("");
    let dir_b = Path::new(b).parent().and_then(|p| p.to_str()).unwrap_or("");
    !dir_a.is_empty() && dir_a == dir_b
}

fn is_implicit_dir_package_pair(imp_target: &str, candidate_file: &str) -> bool {
    let ext = Path::new(candidate_file)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext != "go" {
        return false;
    }
    let Some(parent) = Path::new(candidate_file).parent().and_then(|p| p.to_str()) else {
        return false;
    };
    let parent_norm = parent.replace('\\', "/");
    if parent_norm.is_empty() {
        return false;
    }
    imp_target == parent_norm || imp_target.ends_with(&format!("/{}", parent_norm))
}

fn is_barrel_filename(path: &str) -> bool {
    let norm = path.replace('\\', "/");
    let fname = Path::new(&norm)
        .file_name()
        .and_then(|f| f.to_str())
        .unwrap_or("");
    let stem = fname.rsplit_once('.').map(|(s, _)| s).unwrap_or(fname);
    matches!(stem, "index" | "__init__" | "mod" | "lib")
}

pub(crate) fn has_import_or_barrel_link(
    conn: &Connection,
    src_file: &str,
    target_file: &str,
    cache: &mut HashMap<(String, String), bool>,
) -> bool {
    let src_norm = src_file.trim().replace('\\', "/");
    let target_norm = target_file.trim().replace('\\', "/");
    if src_norm.is_empty() || target_norm.is_empty() {
        return false;
    }
    if src_norm == target_norm {
        return true;
    }
    let cache_key = (src_norm.clone(), target_norm.clone());
    if let Some(&cached) = cache.get(&cache_key) {
        return cached;
    }

    let target_wo_ext = strip_script_ext(&target_norm);
    let mut declared_target_mods: HashSet<String> = HashSet::new();
    if let Ok(mut mod_stmt) = conn.prepare_cached(
        "SELECT DISTINCT target FROM relationships WHERE path = ?1 AND kind = 'DECLARES_MODULE' AND invalidated_at_revision IS NULL",
    ) {
        if let Ok(rows) = mod_stmt.query_map(params![&target_norm], |r| r.get::<_, String>(0)) {
            for m in rows.flatten() {
                let mt = m.trim();
                if !mt.is_empty() {
                    declared_target_mods.insert(mt.to_string());
                }
            }
        }
    }

    let mut matched = false;
    let mut visited: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<(String, usize)> = VecDeque::new();
    visited.insert(src_norm.clone());
    queue.push_back((src_norm, 0));

    while let Some((cur_file, depth)) = queue.pop_front() {
        if let Ok(mut stmt) = conn.prepare_cached(
            "SELECT target, kind, evidence
             FROM relationships
             WHERE path = ?1
               AND kind IN ('IMPORTS', 'IMPORTS_SYMBOL', 'REEXPORTS')
               AND invalidated_at_revision IS NULL",
        ) {
            if let Ok(rows) = stmt.query_map(params![&cur_file], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            }) {
                for (imp_raw, imp_kind, imp_ev) in rows.flatten() {
                    if depth > 0
                        && !imp_ev.starts_with("TREE_SITTER_REEXPORT")
                        && imp_kind != "REEXPORTS"
                        && !is_barrel_filename(&cur_file)
                    {
                        continue;
                    }
                    let imp_trimmed = imp_raw.trim().replace('\\', "/");
                    let imp_file = imp_trimmed
                        .split("::")
                        .next()
                        .unwrap_or(&imp_trimmed)
                        .trim();
                    if imp_file.is_empty() {
                        continue;
                    }
                    if imp_file == target_norm
                        || strip_script_ext(imp_file) == target_wo_ext
                        || is_implicit_dir_package_pair(imp_file, &target_norm)
                        || declared_target_mods.contains(imp_file)
                        || declared_target_mods.contains(&imp_trimmed)
                        || declared_target_mods.iter().any(|dm| {
                            let prefix = format!("{dm}.");
                            imp_file.starts_with(&prefix) || imp_trimmed.starts_with(&prefix)
                        })
                    {
                        matched = true;
                        break;
                    }
                    if depth < 3
                        && !imp_file.starts_with('@')
                        && (imp_ev.starts_with("TREE_SITTER_REEXPORT")
                            || imp_kind == "REEXPORTS"
                            || is_barrel_filename(imp_file))
                        && visited.insert(imp_file.to_string())
                    {
                        queue.push_back((imp_file.to_string(), depth + 1));
                    }
                }
            }
        }
        if matched {
            break;
        }
    }

    cache.insert(cache_key, matched);
    matched
}

pub(crate) type IncomingRelRow = (String, String, String, String, f64, String, usize, i64);

pub(crate) fn collect_incoming_edges_for_node(
    conn: &Connection,
    curr_node: &str,
    curr_file: &str,
    workspace_files: &HashSet<String>,
    import_check_cache: &mut HashMap<(String, String), bool>,
) -> Result<Vec<IncomingRelRow>> {
    let curr_trimmed = curr_node.trim();
    let curr_without_ext = strip_script_ext(curr_trimmed);
    let file_trimmed = curr_file.trim();
    let file_without_ext = strip_script_ext(file_trimmed);

    let file_name = Path::new(file_trimmed)
        .file_name()
        .and_then(|f| f.to_str())
        .unwrap_or(file_trimmed);
    let file_name_without_ext = Path::new(file_without_ext)
        .file_name()
        .and_then(|f| f.to_str())
        .unwrap_or(file_without_ext);

    let prefix_start = format!("{}::", curr_trimmed);
    let prefix_end = format!("{}::\u{ffff}", curr_trimmed);
    let wo_prefix_start = format!("{}::", curr_without_ext);
    let wo_prefix_end = format!("{}::\u{ffff}", curr_without_ext);
    let (curr_sym_file_opt, curr_sym_only) = match curr_trimmed.split_once("::") {
        Some((sf, sn)) if !sn.is_empty() => (Some(sf.to_string()), sn.to_string()),
        _ => (None, String::new()),
    };

    let map_rel_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<IncomingRelRow> {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, f64>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, usize>(6)?,
            r.get::<_, i64>(7).unwrap_or(0),
        ))
    };

    let mut raw_rows: Vec<IncomingRelRow> = Vec::new();
    let mut seen_rel_keys: HashSet<(String, String, String, usize)> = HashSet::new();
    let mut push_dedup = |row: IncomingRelRow| {
        if seen_rel_keys.insert((row.0.clone(), row.1.clone(), row.2.clone(), row.6)) {
            raw_rows.push(row);
        }
    };

    if curr_sym_file_opt.is_some() {
        let mut stmt_in = conn.prepare_cached(
            "SELECT source_id, target, kind, evidence, confidence, path, line, is_external
             FROM relationships
             WHERE target IN (?1, ?2, ?3, ?4)
               AND kind != 'DECLARES_MODULE'
               AND invalidated_at_revision IS NULL",
        )?;
        for row in stmt_in
            .query_map(
                params![
                    curr_trimmed,
                    file_trimmed,
                    curr_without_ext,
                    file_without_ext
                ],
                map_rel_row,
            )?
            .flatten()
        {
            push_dedup(row);
        }
    } else {
        let mut stmt_in = conn.prepare_cached(
            "SELECT source_id, target, kind, evidence, confidence, path, line, is_external
             FROM relationships
             WHERE target IN (?1, ?2, ?3, ?4, ?5, ?6)
               AND kind != 'DECLARES_MODULE'
               AND invalidated_at_revision IS NULL",
        )?;
        for row in stmt_in
            .query_map(
                params![
                    curr_trimmed,
                    file_trimmed,
                    curr_without_ext,
                    file_without_ext,
                    file_name,
                    file_name_without_ext,
                ],
                map_rel_row,
            )?
            .flatten()
        {
            push_dedup(row);
        }
    }

    {
        let mut stmt_rng = conn.prepare_cached(
            "SELECT source_id, target, kind, evidence, confidence, path, line, is_external
             FROM relationships
             WHERE target >= ?1 AND target < ?2
               AND kind != 'DECLARES_MODULE'
               AND invalidated_at_revision IS NULL",
        )?;
        for row in stmt_rng
            .query_map(params![&prefix_start, &prefix_end], map_rel_row)?
            .flatten()
        {
            push_dedup(row);
        }
        if wo_prefix_start != prefix_start {
            for row in stmt_rng
                .query_map(params![&wo_prefix_start, &wo_prefix_end], map_rel_row)?
                .flatten()
            {
                push_dedup(row);
            }
        }
    }

    let curr_is_constant: bool = if !curr_sym_only.is_empty() {
        conn.query_row(
            "SELECT kind FROM entity_versions WHERE path = ?1 AND name = ?2 AND invalidated_at_revision IS NULL LIMIT 1",
            params![curr_sym_file_opt.as_deref().unwrap_or(file_trimmed), &curr_sym_only],
            |r| r.get::<_, String>(0),
        )
        .map(|k| k.eq_ignore_ascii_case("CONSTANT"))
        .unwrap_or(false)
    } else {
        false
    };

    if !curr_sym_only.is_empty() {
        let mut stmt_sym = conn.prepare_cached(
            "SELECT source_id, target, kind, evidence, confidence, path, line, is_external
             FROM relationships
             WHERE target = ?1
               AND (kind = 'CALLS' OR (kind = 'REFERENCES' AND (evidence = 'PYTHON_CONSTANT_REFERENCE' OR (?2 AND evidence = 'TS_CONSTANT_REFERENCE'))))
               AND invalidated_at_revision IS NULL",
        )?;
        for row in stmt_sym
            .query_map(params![&curr_sym_only, curr_is_constant], map_rel_row)?
            .flatten()
        {
            push_dedup(row);
        }
    }

    let target_file_ref = curr_sym_file_opt.as_deref().unwrap_or(file_trimmed);
    let unique_basename = file_name != file_trimmed
        && workspace_files
            .iter()
            .filter(|f| {
                Path::new(f.as_str()).file_name().and_then(|n| n.to_str()) == Some(file_name)
            })
            .count()
            <= 1;

    let mut filtered = Vec::with_capacity(raw_rows.len());
    for row in raw_rows {
        let (ref source_id, ref target, ref kind, ref evidence, _, ref rel_path, _, _) = row;
        if matches!(
            evidence.as_str(),
            "PYTHON_UNRESOLVED_ALIAS_CALL"
                | "PYTHON_SHADOWED_LOCAL_CALL"
                | "PYTHON_UNRESOLVED_ALIAS_REF"
        ) {
            continue;
        }
        let t_clean = target.trim();
        let src_file_from_id = source_id.split("::").next().unwrap_or(source_id.as_str());
        let src_file = if source_id.contains("::")
            || workspace_files.contains(src_file_from_id)
            || rel_path.trim().is_empty()
        {
            src_file_from_id
        } else {
            rel_path.trim()
        };

        let is_import_edge = kind == "IMPORTS" || kind == "IMPORTS_SYMBOL" || kind == "REEXPORTS";

        if !curr_sym_only.is_empty() {
            if (t_clean == file_trimmed || t_clean == file_without_ext)
                && !is_import_edge
                && kind != "TESTS"
            {
                continue;
            }
            let is_bare_sym = !t_clean.contains('/')
                && !t_clean.contains('\\')
                && !t_clean.contains("::")
                && t_clean == curr_sym_only;
            if is_bare_sym
                && src_file != target_file_ref
                && !same_dir_package_match(src_file, target_file_ref)
                && !has_import_or_barrel_link(conn, src_file, target_file_ref, import_check_cache)
            {
                continue;
            }
        } else {
            let is_bare_filename_hit = t_clean != file_trimmed
                && t_clean != file_without_ext
                && !t_clean.contains('/')
                && !t_clean.contains('\\')
                && !t_clean.contains("::")
                && (t_clean == file_name || t_clean == file_name_without_ext);
            if is_bare_filename_hit && src_file != target_file_ref {
                if is_import_edge {
                    let allowed = same_dir_package_match(src_file, target_file_ref)
                        || has_import_or_barrel_link(
                            conn,
                            src_file,
                            target_file_ref,
                            import_check_cache,
                        )
                        || unique_basename;
                    if !allowed {
                        continue;
                    }
                } else {
                    let allowed = same_dir_package_match(src_file, target_file_ref)
                        || has_import_or_barrel_link(
                            conn,
                            src_file,
                            target_file_ref,
                            import_check_cache,
                        );
                    if !allowed {
                        continue;
                    }
                }
            }
        }

        filtered.push(row);
    }

    Ok(filtered)
}

pub(crate) fn collect_direct_reverse_dependencies(
    conn: &Connection,
    resolved_target: &str,
    workspace_files: &HashSet<String>,
) -> Result<Vec<(String, String, EvidenceTier, f64, usize)>> {
    let curr_file = resolved_target
        .split("::")
        .next()
        .unwrap_or(resolved_target);
    let mut cache: HashMap<(String, String), bool> = HashMap::new();
    let rows = collect_incoming_edges_for_node(
        conn,
        resolved_target,
        curr_file,
        workspace_files,
        &mut cache,
    )?;
    let mut seen: HashSet<(String, String, usize)> = HashSet::new();
    let mut out = Vec::new();
    for (source_id, _target, kind, evidence, confidence, _path, line, _) in rows {
        let src_clean = source_id.trim().to_string();
        if seen.insert((src_clean.clone(), kind.clone(), line)) {
            out.push((
                src_clean,
                kind,
                parse_evidence_tier(&evidence),
                confidence,
                line,
            ));
        }
    }
    out.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.4.cmp(&b.4))
    });
    Ok(out)
}

fn resolve_canonical_file_scoped(conn: &Connection, file_query: &str) -> Result<Vec<String>> {
    let clean = file_query.trim().replace('\\', "/");
    let clean = clean.trim_start_matches("./");
    if clean.is_empty() {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare("SELECT path FROM files ORDER BY path ASC")?;
    let all_files: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .flatten()
        .map(|p| p.replace('\\', "/"))
        .collect();

    if let Some(exact) = all_files.iter().find(|p| p.as_str() == clean) {
        return Ok(vec![exact.clone()]);
    }
    let suffix = format!("/{}", clean);
    let mut matches: Vec<String> = all_files
        .into_iter()
        .filter(|p| p.ends_with(&suffix))
        .collect();
    matches.sort();
    matches.dedup();
    Ok(matches)
}

fn resolve_kg_fallback_entities_for_file(
    root: &Path,
    target: &str,
    resolved_file: &str,
    norm_target: &str,
    norm_java: &str,
) -> Result<Vec<EntityLookupRow>> {
    let Ok(kg_path) = crate::knowledge_graph::graph_db_path(root) else {
        return Ok(Vec::new());
    };
    if !kg_path.exists() {
        return Ok(Vec::new());
    }
    let Ok(kg_conn) = crate::knowledge_graph::open_graph_db(root) else {
        return Ok(Vec::new());
    };
    let mut stmt = kg_conn.prepare(
        "SELECT id, relative_path, label, category, COALESCE(start_line, 1), COALESCE(signature, label)
         FROM kg_nodes
         WHERE relative_path = ?1
           AND category NOT IN ('FILE', 'DIRECTORY', 'REPOSITORY')
           AND id NOT LIKE 'ext:%'
           AND id NOT LIKE 'unresolved:%'
           AND (label = ?2 OR label = ?3 OR label = ?4)
         ORDER BY start_line ASC",
    )?;
    let exact: Vec<EntityLookupRow> = stmt
        .query_map(
            params![resolved_file, target, norm_target, norm_java],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, usize>(4)?,
                    r.get::<_, String>(5)?,
                ))
            },
        )?
        .flatten()
        .collect();
    if !exact.is_empty() {
        return Ok(exact);
    }
    if let Some((ns_part, sym_part)) = target.rsplit_once('.') {
        if !ns_part.is_empty()
            && !sym_part.is_empty()
            && path_matches_namespace(resolved_file, ns_part)
        {
            let rows: Vec<EntityLookupRow> = stmt
                .query_map(params![resolved_file, sym_part, sym_part, sym_part], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, usize>(4)?,
                        r.get::<_, String>(5)?,
                    ))
                })?
                .flatten()
                .collect();
            if !rows.is_empty() {
                return Ok(rows);
            }
        }
    }
    if !target.contains('/') && !target.contains('\\') && !target.contains('.') {
        let like_arg = escape_sqlite_like(target);
        let dot_suffix = format!(".{}", target);
        let colon_suffix = format!("::{}", target);
        let mut sfx_stmt = kg_conn.prepare(
            "SELECT id, relative_path, label, category, COALESCE(start_line, 1), COALESCE(signature, label)
             FROM kg_nodes
             WHERE relative_path = ?1
               AND category NOT IN ('FILE', 'DIRECTORY', 'REPOSITORY')
               AND id NOT LIKE 'ext:%'
               AND id NOT LIKE 'unresolved:%'
               AND (label LIKE '%.' || ?2 ESCAPE '\\' OR label LIKE '%::' || ?2 ESCAPE '\\')
             ORDER BY start_line ASC",
        )?;
        let rows: Vec<EntityLookupRow> = sfx_stmt
            .query_map(params![resolved_file, like_arg], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, usize>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })?
            .flatten()
            .filter(|r| r.2.ends_with(&dot_suffix) || r.2.ends_with(&colon_suffix))
            .collect();
        return Ok(rows);
    }
    Ok(Vec::new())
}

fn resolve_entities_in_file(
    conn: &Connection,
    root: &Path,
    sym_query: &str,
    resolved_file: &str,
) -> Result<Vec<EntityLookupRow>> {
    let trimmed = sym_query.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let norm_target = crate::go_parser::normalize_go_symbol_name(trimmed);
    let norm_java = crate::java_parser::normalize_java_symbol_name(trimmed);

    let mut exact_stmt = conn.prepare(
        "SELECT entity_id, path, name, kind, start_line, signature
         FROM entity_versions
         WHERE path = ?1
           AND (name = ?2 OR name = ?3 OR name = ?4)
           AND invalidated_at_revision IS NULL
         ORDER BY start_line ASC",
    )?;
    let exact: Vec<EntityLookupRow> = exact_stmt
        .query_map(
            params![resolved_file, trimmed, norm_target, norm_java],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, usize>(4)?,
                    r.get::<_, String>(5)?,
                ))
            },
        )?
        .flatten()
        .collect();
    if !exact.is_empty() {
        return Ok(exact);
    }

    if let Some((ns_part, sym_part)) = trimmed.rsplit_once('.') {
        if !ns_part.is_empty() && !sym_part.is_empty() {
            if path_matches_namespace(resolved_file, ns_part) {
                let ns_rows: Vec<EntityLookupRow> = exact_stmt
                    .query_map(params![resolved_file, sym_part, sym_part, sym_part], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, usize>(4)?,
                            r.get::<_, String>(5)?,
                        ))
                    })?
                    .flatten()
                    .collect();
                if !ns_rows.is_empty() {
                    return Ok(ns_rows);
                }
            }
            let like_arg = escape_sqlite_like(sym_part);
            let dot_suffix = format!(".{}", sym_part);
            let mut m_stmt = conn.prepare(
                "SELECT entity_id, path, name, kind, start_line, signature
                 FROM entity_versions
                 WHERE path = ?1
                   AND name LIKE '%.' || ?2 ESCAPE '\\'
                   AND invalidated_at_revision IS NULL
                 ORDER BY start_line ASC",
            )?;
            let m_rows: Vec<EntityLookupRow> = m_stmt
                .query_map(params![resolved_file, like_arg], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, usize>(4)?,
                        r.get::<_, String>(5)?,
                    ))
                })?
                .flatten()
                .filter(|r| {
                    r.2.ends_with(&dot_suffix) && path_matches_namespace(resolved_file, ns_part)
                })
                .collect();
            if !m_rows.is_empty() {
                return Ok(m_rows);
            }
        }
    } else if !trimmed.contains('/') && !trimmed.contains('\\') {
        let like_arg = escape_sqlite_like(trimmed);
        let dot_suffix = format!(".{}", trimmed);
        let colon_suffix = format!("::{}", trimmed);
        let mut sfx_stmt = conn.prepare(
            "SELECT entity_id, path, name, kind, start_line, signature
             FROM entity_versions
             WHERE path = ?1
               AND (name LIKE '%.' || ?2 ESCAPE '\\' OR name LIKE '%::' || ?2 ESCAPE '\\')
               AND invalidated_at_revision IS NULL
             ORDER BY start_line ASC",
        )?;
        let sfx_rows: Vec<EntityLookupRow> = sfx_stmt
            .query_map(params![resolved_file, like_arg], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, usize>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })?
            .flatten()
            .filter(|r| r.2.ends_with(&dot_suffix) || r.2.ends_with(&colon_suffix))
            .collect();
        if !sfx_rows.is_empty() {
            return Ok(sfx_rows);
        }
    }

    resolve_kg_fallback_entities_for_file(root, trimmed, resolved_file, &norm_target, &norm_java)
}

pub(crate) fn resolve_target_resolution_scoped(
    conn: &Connection,
    root: &Path,
    target: &str,
    file_scope: Option<&str>,
) -> Result<TargetResolutionOutcome> {
    let normalized = target.trim().replace('\\', "/");
    let trimmed = normalized.as_str();
    if trimmed.is_empty() {
        return Ok(TargetResolutionOutcome::NotFound {
            message: "Target symbol or file must not be empty".to_string(),
        });
    }
    let norm_target = crate::go_parser::normalize_go_symbol_name(trimmed);
    let norm_java = crate::java_parser::normalize_java_symbol_name(trimmed);

    let scope_norm = file_scope
        .map(|s| s.trim().replace('\\', "/"))
        .filter(|s| !s.is_empty());

    if let Some(ref scope) = scope_norm {
        let scope_matches = resolve_canonical_file_scoped(conn, scope)?;
        if scope_matches.len() > 1 {
            return Ok(TargetResolutionOutcome::Ambiguous {
                message: format!(
                    "Scoped file '{}' is ambiguous across multiple files: {:?}. Specify a canonical path.",
                    scope, scope_matches
                ),
                candidates: scope_matches,
            });
        }
        let Some(resolved_file) = scope_matches.into_iter().next() else {
            return Ok(TargetResolutionOutcome::NotFound {
                message: format!("Scoped file '{}' not found in workspace", scope),
            });
        };

        let sym_query = if let Some((lhs, rhs)) = trimmed.split_once("::") {
            let lhs_matches = resolve_canonical_file_scoped(conn, lhs)?;
            if !lhs_matches.is_empty() && !lhs_matches.iter().any(|p| p == &resolved_file) {
                return Ok(TargetResolutionOutcome::NotFound {
                    message: format!(
                        "Target '{}' does not belong to scoped file '{}'",
                        trimmed, resolved_file
                    ),
                });
            }
            if lhs_matches.is_empty() && looks_like_file_path(lhs) {
                return Ok(TargetResolutionOutcome::NotFound {
                    message: format!(
                        "Target '{}' does not belong to scoped file '{}'",
                        trimmed, resolved_file
                    ),
                });
            }
            rhs.trim()
        } else {
            trimmed
        };

        if !trimmed.contains("::")
            && (resolved_file == trimmed || resolved_file.ends_with(&format!("/{}", trimmed)))
        {
            let sym_rows = resolve_entities_in_file(conn, root, sym_query, &resolved_file)?;
            if !sym_rows.is_empty() {
                return check_qualified_name_ambiguity_outcome(trimmed, sym_rows);
            }
            return Ok(TargetResolutionOutcome::MatchedFile {
                path: resolved_file,
            });
        }

        let rows = resolve_entities_in_file(conn, root, sym_query, &resolved_file)?;
        if !rows.is_empty() {
            return check_qualified_name_ambiguity_outcome(trimmed, rows);
        }
        return Ok(TargetResolutionOutcome::NotFound {
            message: format!(
                "Symbol '{}' not found in scoped file '{}'",
                sym_query, resolved_file
            ),
        });
    }

    // No explicit file scope: check `file::Symbol` first so nonexistent symbols NEVER degrade to file fallback.
    if let Some((lhs, rhs)) = trimmed.split_once("::") {
        let lhs_matches = resolve_canonical_file_scoped(conn, lhs)?;
        if lhs_matches.len() > 1 {
            return Ok(TargetResolutionOutcome::Ambiguous {
                message: format!(
                    "File qualifier '{}' in '{}' is ambiguous across multiple files: {:?}. Specify the canonical path.",
                    lhs, trimmed, lhs_matches
                ),
                candidates: lhs_matches,
            });
        }
        if let Some(resolved_file) = lhs_matches.into_iter().next() {
            let rows = resolve_entities_in_file(conn, root, rhs, &resolved_file)?;
            if !rows.is_empty() {
                return check_qualified_name_ambiguity_outcome(trimmed, rows);
            }
            return Ok(TargetResolutionOutcome::NotFound {
                message: format!("Symbol '{}' not found in file '{}'", rhs, resolved_file),
            });
        }
        if looks_like_file_path(lhs) {
            return Ok(TargetResolutionOutcome::NotFound {
                message: format!(
                    "File '{}' for target '{}' not found in workspace",
                    lhs, trimmed
                ),
            });
        }
    }

    // Step 1: Exact symbol match across entity_versions
    {
        let mut stmt = conn.prepare(
            "SELECT entity_id, path, name, kind, start_line, signature
             FROM entity_versions
             WHERE (name = ?1 OR name = ?2 OR name = ?3 OR path || '::' || name = ?1)
               AND invalidated_at_revision IS NULL
             ORDER BY path ASC, start_line ASC",
        )?;
        let rows: Vec<EntityLookupRow> = stmt
            .query_map(params![trimmed, norm_target, norm_java], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, usize>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })?
            .flatten()
            .collect();
        if !rows.is_empty() {
            return check_qualified_name_ambiguity_outcome(trimmed, rows);
        }
    }

    // Step 2: Canonical or suffix file path match
    if !trimmed.contains("::") {
        let file_matches = resolve_canonical_file_scoped(conn, trimmed)?;
        if file_matches.len() > 1 {
            return Ok(TargetResolutionOutcome::Ambiguous {
                message: format!(
                    "Target '{}' is ambiguous across multiple files: {:?}. Specify the exact canonical path.",
                    trimmed, file_matches
                ),
                candidates: file_matches,
            });
        }
        if let Some(matched_file) = file_matches.into_iter().next() {
            return Ok(TargetResolutionOutcome::MatchedFile { path: matched_file });
        }
    }

    // Step 3: Dotted namespace (`variant/module.Symbol` or `ns.Symbol`)
    if !trimmed.contains("::") && trimmed.contains('.') {
        match resolve_dotted_namespace_entities(conn, trimmed) {
            Ok(rows) if !rows.is_empty() => {
                return Ok(TargetResolutionOutcome::MatchedSymbols { rows });
            }
            Err(e) => {
                let msg = e.to_string();
                let mut ns_rows_stmt = conn.prepare(
                    "SELECT entity_id, path, name, kind, start_line, signature
                     FROM entity_versions WHERE invalidated_at_revision IS NULL",
                )?;
                if let Some((ns_part, sym_part)) = trimmed.rsplit_once('.') {
                    let dot_suffix = format!(".{}", sym_part);
                    let candidates: BTreeSet<String> = ns_rows_stmt
                        .query_map([], |r| Ok((r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?
                        .flatten()
                        .filter(|(p, n)| {
                            (n == sym_part || n.ends_with(&dot_suffix))
                                && path_matches_namespace(p, ns_part)
                        })
                        .map(|(p, n)| format!("{}::{}", p, n))
                        .collect();
                    if candidates.len() > 1 {
                        return Ok(TargetResolutionOutcome::Ambiguous {
                            candidates: candidates.into_iter().collect(),
                            message: msg,
                        });
                    }
                }
                return Err(e);
            }
            _ => {}
        }
    }

    // Step 4: Suffix method match (bare method without dots/slashes)
    if !trimmed.contains('/') && !trimmed.contains('\\') && !trimmed.contains('.') {
        match resolve_suffix_method_entities(conn, trimmed) {
            Ok(rows) if !rows.is_empty() => {
                return Ok(TargetResolutionOutcome::MatchedSymbols { rows });
            }
            Err(e) => {
                let msg = e.to_string();
                let like_arg = escape_sqlite_like(trimmed);
                let dot_suffix = format!(".{}", trimmed);
                let colon_suffix = format!("::{}", trimmed);
                let mut stmt = conn.prepare(
                    "SELECT entity_id, path, name, kind, start_line, signature
                     FROM entity_versions
                     WHERE (name LIKE '%.' || ?1 ESCAPE '\\' OR name LIKE '%::' || ?1 ESCAPE '\\')
                       AND invalidated_at_revision IS NULL
                     ORDER BY path ASC, start_line ASC",
                )?;
                let raw_sfx: Vec<EntityLookupRow> = stmt
                    .query_map(params![like_arg], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, usize>(4)?,
                            r.get::<_, String>(5)?,
                        ))
                    })?
                    .flatten()
                    .filter(|r| r.2.ends_with(&dot_suffix) || r.2.ends_with(&colon_suffix))
                    .collect();
                if let TargetResolutionOutcome::Ambiguous { candidates, .. } =
                    check_qualified_name_ambiguity_outcome(trimmed, raw_sfx)?
                {
                    return Ok(TargetResolutionOutcome::Ambiguous {
                        candidates,
                        message: msg,
                    });
                }
                return Err(e);
            }
            _ => {}
        }
    }

    // Step 5: KG fallback
    let kg_outcome = resolve_kg_fallback_entities(root, trimmed, &norm_target, &norm_java)?;
    if !matches!(kg_outcome, TargetResolutionOutcome::NotFound { .. }) {
        return Ok(kg_outcome);
    }

    // Step 6: Partial file fallback ONLY when target explicitly looks like a file path (no bare symbol guessing!)
    let has_known_ext_or_slash =
        trimmed.contains('/') || trimmed.contains('\\') || looks_like_file_path(trimmed);
    if !trimmed.contains("::") && has_known_ext_or_slash {
        let escaped = escape_sqlite_like(trimmed);
        let pattern = format!("%{}%", escaped);
        let mut fallback_stmt = conn
            .prepare("SELECT path FROM files WHERE path LIKE ?1 ESCAPE '\\' ORDER BY path ASC")?;
        let matches: Vec<String> = fallback_stmt
            .query_map(params![pattern], |r| r.get::<_, String>(0))?
            .flatten()
            .map(|p| p.replace('\\', "/"))
            .collect();
        if matches.len() > 1 {
            return Ok(TargetResolutionOutcome::Ambiguous {
                message: format!(
                    "Target '{}' is ambiguous across multiple files: {:?}. Specify the exact canonical path.",
                    trimmed, matches
                ),
                candidates: matches,
            });
        }
        if let Some(matched_file) = matches.into_iter().next() {
            return Ok(TargetResolutionOutcome::MatchedFile { path: matched_file });
        }
    }

    Ok(TargetResolutionOutcome::NotFound {
        message: format!("Target '{}' not found in SQLite", trimmed),
    })
}

fn check_qualified_name_ambiguity_outcome(
    raw_target: &str,
    mut matches: Vec<EntityLookupRow>,
) -> Result<TargetResolutionOutcome> {
    if matches.is_empty() {
        return Ok(TargetResolutionOutcome::NotFound {
            message: format!("Target '{}' not found", raw_target),
        });
    }
    // Prefer production files and non-IMPL defs before flagging ambiguity.
    let prod_only: Vec<EntityLookupRow> = matches
        .iter()
        .filter(|m| {
            !crate::knowledge_graph::is_demo_or_bench_rel(&m.1)
                && matches!(
                    crate::ast_deps::classify_test_role(&m.1),
                    crate::ast_deps::TestFileRole::Production
                )
        })
        .cloned()
        .collect();
    if !prod_only.is_empty() {
        matches = prod_only;
    }
    let non_impl: Vec<EntityLookupRow> = matches
        .iter()
        .filter(|m| !m.3.eq_ignore_ascii_case("IMPL"))
        .cloned()
        .collect();
    if !non_impl.is_empty() {
        matches = non_impl;
    }
    if !raw_target.contains('.') {
        let non_method: Vec<EntityLookupRow> = matches
            .iter()
            .filter(|m| !m.3.eq_ignore_ascii_case("METHOD") && !m.0.contains("::METHOD::"))
            .cloned()
            .collect();
        if !non_method.is_empty() {
            matches = non_method;
        }
    }

    let mut distinct_names: Vec<String> = Vec::new();
    let mut distinct_files: Vec<String> = Vec::new();
    let mut formatted_candidates: BTreeSet<String> = BTreeSet::new();
    for m in &matches {
        if !distinct_names.contains(&m.2) {
            distinct_names.push(m.2.clone());
        }
        if !distinct_files.contains(&m.1) {
            distinct_files.push(m.1.clone());
        }
        formatted_candidates.insert(format!("{}::{}", m.1, m.2));
    }
    if distinct_names.len() > 1 || distinct_files.len() > 1 {
        let candidates: Vec<String> = formatted_candidates.into_iter().collect();
        let message = format!(
            "Target symbol '{}' is ambiguous across multiple modules/symbols: {:?}. Specify a qualified name (e.g., path::Symbol or variant/module.Symbol) or pass `file`.",
            raw_target, candidates
        );
        return Ok(TargetResolutionOutcome::Ambiguous {
            candidates,
            message,
        });
    }
    Ok(TargetResolutionOutcome::MatchedSymbols { rows: matches })
}

fn check_qualified_name_ambiguity(
    raw_target: &str,
    matches: Vec<EntityLookupRow>,
) -> Result<Vec<EntityLookupRow>> {
    if matches.is_empty() {
        return Ok(matches);
    }
    match check_qualified_name_ambiguity_outcome(raw_target, matches)? {
        TargetResolutionOutcome::MatchedSymbols { rows } => Ok(rows),
        TargetResolutionOutcome::Ambiguous { message, .. } => Err(anyhow!(message)),
        TargetResolutionOutcome::MatchedFile { .. } | TargetResolutionOutcome::NotFound { .. } => {
            Ok(Vec::new())
        }
    }
}

fn path_matches_namespace(rel_path: &str, ns: &str) -> bool {
    let norm = rel_path.replace('\\', "/");
    let ns_norm = ns.replace('\\', "/");
    if ns_norm.contains('/') {
        let p_low = norm.to_ascii_lowercase();
        let n_low = ns_norm.to_ascii_lowercase();
        let p_wo_ext = p_low.rsplit_once('.').map(|(s, _)| s).unwrap_or(&p_low);
        return p_wo_ext == n_low || p_wo_ext.ends_with(&format!("/{n_low}"));
    }
    let parts: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        return false;
    }
    let ns_parts: Vec<&str> = ns.split('.').filter(|s| !s.is_empty()).collect();
    if ns_parts.is_empty() {
        return false;
    }
    let last_file = parts[parts.len() - 1];
    let file_stem = last_file
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(last_file);
    let mut mod_parts: Vec<&str> = parts[..parts.len() - 1].to_vec();
    if !matches!(file_stem, "index" | "__init__" | "mod") {
        mod_parts.push(file_stem);
    }
    if mod_parts.len() >= ns_parts.len()
        && mod_parts[mod_parts.len() - ns_parts.len()..] == ns_parts[..]
    {
        return true;
    }
    parts.len() >= ns_parts.len()
        && ns_parts.len() == 1
        && (file_stem == ns_parts[0] || mod_parts.last().copied() == Some(ns_parts[0]))
}

fn resolve_suffix_method_entities(conn: &Connection, sym: &str) -> Result<Vec<EntityLookupRow>> {
    let like_arg = escape_sqlite_like(sym);
    let mut stmt = conn.prepare(
        "SELECT entity_id, path, name, kind, start_line, signature
         FROM entity_versions
         WHERE (name LIKE '%.' || ?1 ESCAPE '\\' OR name LIKE '%::' || ?1 ESCAPE '\\')
           AND invalidated_at_revision IS NULL
         ORDER BY path ASC, start_line ASC",
    )?;
    let dot_suffix = format!(".{}", sym);
    let colon_suffix = format!("::{}", sym);
    let rows: Vec<EntityLookupRow> = stmt
        .query_map(params![like_arg], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, usize>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?
        .flatten()
        .filter(|r| r.2.ends_with(&dot_suffix) || r.2.ends_with(&colon_suffix))
        .collect();
    check_qualified_name_ambiguity(sym, rows)
}

fn resolve_dotted_namespace_entities(
    conn: &Connection,
    dotted: &str,
) -> Result<Vec<EntityLookupRow>> {
    let Some((ns_part, sym_part)) = dotted.rsplit_once('.') else {
        return Ok(Vec::new());
    };
    if ns_part.is_empty() || sym_part.is_empty() {
        return Ok(Vec::new());
    }
    let like_arg = escape_sqlite_like(sym_part);
    let dot_suffix = format!(".{}", sym_part);
    let mut stmt = conn.prepare(
        "SELECT entity_id, path, name, kind, start_line, signature
         FROM entity_versions
         WHERE (name = ?1 OR name LIKE '%.' || ?2 ESCAPE '\\')
           AND invalidated_at_revision IS NULL
         ORDER BY path ASC, start_line ASC",
    )?;
    let rows: Vec<EntityLookupRow> = stmt
        .query_map(params![sym_part, like_arg], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, usize>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?
        .flatten()
        .filter(|r| {
            (r.2 == sym_part || r.2.ends_with(&dot_suffix)) && path_matches_namespace(&r.1, ns_part)
        })
        .collect();
    check_qualified_name_ambiguity(dotted, rows)
}

fn resolve_kg_fallback_entities(
    root: &Path,
    trimmed: &str,
    norm_target: &str,
    norm_java: &str,
) -> Result<TargetResolutionOutcome> {
    let Ok(kg_path) = crate::knowledge_graph::graph_db_path(root) else {
        return Ok(TargetResolutionOutcome::NotFound {
            message: format!("Target '{}' not found", trimmed),
        });
    };
    if !kg_path.exists() {
        return Ok(TargetResolutionOutcome::NotFound {
            message: format!("Target '{}' not found", trimmed),
        });
    }
    let Ok(kg_conn) = crate::knowledge_graph::open_graph_db(root) else {
        return Ok(TargetResolutionOutcome::NotFound {
            message: format!("Target '{}' not found", trimmed),
        });
    };
    let mut stmt = kg_conn.prepare(
        "SELECT id, relative_path, label, category, COALESCE(start_line, 1), COALESCE(signature, label)
         FROM kg_nodes
         WHERE relative_path != ''
           AND category NOT IN ('FILE', 'DIRECTORY', 'REPOSITORY')
           AND id NOT LIKE 'ext:%'
           AND id NOT LIKE 'unresolved:%'
           AND (label = ?1 OR label = ?2 OR label = ?3 OR relative_path || '::' || label = ?1)
         ORDER BY relative_path ASC, start_line ASC",
    )?;
    let exact: Vec<EntityLookupRow> = stmt
        .query_map(params![trimmed, norm_target, norm_java], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, usize>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?
        .flatten()
        .collect();
    if !exact.is_empty() {
        return check_qualified_name_ambiguity_outcome(trimmed, exact);
    }
    if !trimmed.contains('/') && !trimmed.contains('\\') && !trimmed.contains("::") {
        if let Some((ns_part, sym_part)) = trimmed.rsplit_once('.') {
            if !ns_part.is_empty() && !sym_part.is_empty() {
                let mut ns_stmt = kg_conn.prepare(
                    "SELECT id, relative_path, label, category, COALESCE(start_line, 1), COALESCE(signature, label)
                     FROM kg_nodes
                     WHERE relative_path != ''
                       AND category NOT IN ('FILE', 'DIRECTORY', 'REPOSITORY')
                       AND id NOT LIKE 'ext:%'
                       AND id NOT LIKE 'unresolved:%'
                       AND label = ?1
                     ORDER BY relative_path ASC, start_line ASC",
                )?;
                let ns_rows: Vec<EntityLookupRow> = ns_stmt
                    .query_map(params![sym_part], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, usize>(4)?,
                            r.get::<_, String>(5)?,
                        ))
                    })?
                    .flatten()
                    .filter(|r| path_matches_namespace(&r.1, ns_part))
                    .collect();
                if !ns_rows.is_empty() {
                    return check_qualified_name_ambiguity_outcome(trimmed, ns_rows);
                }
            }
        } else {
            let like_arg = escape_sqlite_like(trimmed);
            let dot_suffix = format!(".{}", trimmed);
            let colon_suffix = format!("::{}", trimmed);
            let mut sfx_stmt = kg_conn.prepare(
                "SELECT id, relative_path, label, category, COALESCE(start_line, 1), COALESCE(signature, label)
                 FROM kg_nodes
                 WHERE relative_path != ''
                   AND category NOT IN ('FILE', 'DIRECTORY', 'REPOSITORY')
                   AND id NOT LIKE 'ext:%'
                   AND id NOT LIKE 'unresolved:%'
                   AND (label LIKE '%.' || ?1 ESCAPE '\\' OR label LIKE '%::' || ?1 ESCAPE '\\')
                 ORDER BY relative_path ASC, start_line ASC",
            )?;
            let sfx_rows: Vec<EntityLookupRow> = sfx_stmt
                .query_map(params![like_arg], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, usize>(4)?,
                        r.get::<_, String>(5)?,
                    ))
                })?
                .flatten()
                .filter(|r| r.2.ends_with(&dot_suffix) || r.2.ends_with(&colon_suffix))
                .collect();
            return check_qualified_name_ambiguity_outcome(trimmed, sfx_rows);
        }
    }
    Ok(TargetResolutionOutcome::NotFound {
        message: format!("Target '{}' not found", trimmed),
    })
}

#[cfg(test)]

mod tests {

    use super::*;

    #[test]

    fn test_impact_category_ordering_precedence() {
        assert!(ImpactCategory::Direct < ImpactCategory::Test);

        assert!(ImpactCategory::Test < ImpactCategory::Implementation);

        assert!(ImpactCategory::Implementation < ImpactCategory::Caller);

        assert!(ImpactCategory::Caller < ImpactCategory::ImportDependent);

        assert!(ImpactCategory::ImportDependent < ImpactCategory::Historical);
    }
}
