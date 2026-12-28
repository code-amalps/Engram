pub mod analyzer;
pub mod archaeology;
pub mod ast_deps;
pub mod bench;
pub mod budget;
pub mod ci_guard;
pub mod compiler;
pub mod constitution;
pub mod contract;
pub mod discovery;
pub mod doctor;
pub mod drift;
pub mod empirical;
pub mod empirical_live;
pub mod engage;
pub mod feature_trace;
pub mod flywheel;
pub mod frameworks;
pub mod gc;
pub mod git;
pub mod git_history;
pub mod go_parser;
pub mod graph;
pub mod guard;
pub mod hook;
pub mod impact;
pub mod incremental;
pub mod insights;
pub mod instructions;
pub mod java_parser;
pub mod knowledge_graph;
pub mod manifest;
pub mod mcp;
pub mod memory;
pub mod memory_graph;
pub mod model;
pub mod printer;
pub mod prompt;
pub mod recovery;
pub mod setup;
pub mod storage;
pub mod telemetry;

use anyhow::{Result, anyhow};
use clap::{Parser, Subcommand};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use analyzer::analyze;
use compiler::context_scoped;
use guard::{analyze_task, impact, make_contract, record_decision, update_memory, validate};
use manifest::detect_ecosystem;
use mcp::mcp;
use storage::{cache_dir, project_id, root_path};

#[derive(Parser)]
#[command(
    name = "engram",
    version = engram::build_info::VERSION_FULL,
    about = "Local engineering memory and change intelligence for AI coding agents"
)]
struct Cli {
    #[arg(short = 'C', long, global = true, default_value = ".")]
    root: PathBuf,

    /// Force machine-readable JSON output
    #[arg(long, global = true)]
    json: bool,

    /// Output format (e.g. 'json')
    #[arg(long, global = true)]
    format: Option<String>,

    /// Display full deterministic build and provenance identity
    #[arg(long)]
    build_info: bool,

    #[command(subcommand)]
    command: Option<CommandLine>,
}

#[derive(Subcommand)]
enum CommandLine {
    /// Initialize .engram configuration and rules in repository
    Init {
        /// Inspect repository and report planned initialization files without mutating the workspace
        #[arg(long)]
        read_only: bool,
        /// Do not create .engramignore (only initialize files under .engram/)
        #[arg(long)]
        no_engramignore: bool,
    },
    /// Analyze repository structure, symbols, and dependencies
    #[command(alias = ".")]
    Analyze {
        /// Use two-tier incremental invalidation engine
        #[arg(long)]
        incremental: bool,
    },
    /// Compile minimum sufficient context for a given task
    Context {
        task: String,
        #[arg(long, default_value_t = 1200)]
        token_budget: usize,
        #[arg(long)]
        explain: bool,
        /// Restrict context retrieval to a specific repository subpath (e.g. 'src/' or 'benchmarks/')
        #[arg(long)]
        subpath: Option<String>,
        /// Restrict context retrieval to a specific programming language (e.g. 'rust' or 'python')
        #[arg(long)]
        language: Option<String>,
    },
    /// Ground a task, detect gaps, and generate task record
    AnalyzeTask {
        task: String,
        #[arg(long, default_value_t = 1200)]
        token_budget: usize,
    },
    /// Manage elastic Change Contracts
    Contract {
        #[command(subcommand)]
        action: Option<ContractAction>,
        /// Task ID or goal (shortcut)
        task_id: Option<String>,
    },
    /// Manage durable engineering memory (.engram/memory.yaml)
    Memory {
        #[command(subcommand)]
        action: MemoryAction,
    },
    /// Mine and query Git historical co-change patterns
    History {
        #[command(subcommand)]
        action: HistoryAction,
    },
    /// Calculate change impact or query reverse dependencies for a symbol
    Impact { target: String },
    /// Deeply inspect symbol change impact, causal provenance, active contract status, and memories
    Inspect {
        target: String,
        #[arg(long, default_value_t = 2)]
        depth: usize,
    },
    /// Validate working-tree changes against architectural rules
    Validate { task_id: String },
    /// Record a developer decision or rule override with rationale
    Decision {
        task_id: String,
        decision: String,
        reason: String,
        #[arg(long)]
        rule_id: Option<String>,
        #[arg(long)]
        violation_id: Option<String>,
    },
    /// Promote accepted task knowledge into local engineering memory
    UpdateMemory { task_id: String },
    /// Inspect declared and resolved ecosystem packages and scripts
    Ecosystem,
    /// Configure and inspect editor and MCP integrations (Cursor, VS Code, Claude, Windsurf, Factory AI)
    Setup {
        client: Option<String>,
        #[arg(long)]
        list: bool,
        #[arg(long)]
        check: bool,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        status: bool,
        #[arg(long, alias = "disable")]
        remove: bool,
    },
    /// Prepare task-aware context, lock preflight contract to baseline commit, and emit Turn-0 prompt
    Prepare {
        /// Task description and optional planned files (can be passed via --task or as positional argument)
        #[arg(long, short = 't')]
        task: Option<String>,
        #[arg(value_name = "TASK")]
        task_pos: Option<String>,
        #[arg(long, default_value_t = 1200)]
        token_budget: usize,
        #[arg(long, default_value = "markdown")]
        format: String,
        /// Force machine-readable JSON output
        #[arg(long)]
        json: bool,
        #[arg(long)]
        stdout: bool,
        #[arg(long)]
        no_clipboard: bool,
        /// Also write task context packet to .engram/active_task.md
        #[arg(long)]
        write_file: bool,
        /// Force the full Engram workflow even if the task is classified as trivial
        #[arg(long)]
        no_bypass: bool,
        /// Inject Turn-0 task context and directives into workspace instruction files
        #[arg(long)]
        inject: bool,
        /// Explicit target instruction file path for injection
        #[arg(long)]
        inject_target: Option<PathBuf>,
        /// Client identifier for injection (vscode, cursor, claude, windsurf, droid, all)
        #[arg(long)]
        inject_client: Option<String>,
        /// Dry run: show planned preparation and injection without modifying files or clipboard
        #[arg(long)]
        dry_run: bool,
    },
    /// Inject task-aware Turn-0 context and contract directives into workspace instruction files
    Inject {
        /// Task description and optional planned files
        task: Option<String>,
        /// AST context token budget
        #[arg(long, default_value_t = 1200)]
        token_budget: usize,
        /// Explicit target instruction file path (defaults to detected workspace instruction files)
        #[arg(long)]
        target: Option<PathBuf>,
        /// Client identifier (vscode, cursor, claude, windsurf, droid, all)
        #[arg(long)]
        client: Option<String>,
        /// Dry run: show planned injection without writing files
        #[arg(long)]
        dry_run: bool,
        /// Revert task-specific injection back to standard Engram instructions
        #[arg(long)]
        clear: bool,
        /// Strip the Engram managed block entirely from instruction files
        #[arg(long)]
        strip: bool,
        /// Force full workflow even if the task is classified as trivial
        #[arg(long)]
        no_bypass: bool,
        /// Force machine-readable JSON output
        #[arg(long)]
        json: bool,
    },
    /// Generate structured prompt context with AST symbols, boundaries, and completeness tracking
    Prompt {
        task: String,
        #[arg(long, default_value_t = 1200)]
        token_budget: usize,
        #[arg(long, default_value = "markdown")]
        format: String,
        #[arg(long)]
        stdout: bool,
        #[arg(long)]
        no_clipboard: bool,
        /// Lock preflight Change Contract to baseline commit and inject directives
        #[arg(long)]
        lock_contract: bool,
        /// Restrict context retrieval to a specific repository subpath (e.g. 'src/' or 'benchmarks/')
        #[arg(long)]
        subpath: Option<String>,
        /// Restrict context retrieval to a specific programming language (e.g. 'rust' or 'python')
        #[arg(long)]
        language: Option<String>,
    },
    /// Start the Model Context Protocol (MCP) server over stdio
    Mcp {
        /// Expose all 17 tools instead of the lean default 5-tool surface
        #[arg(long)]
        all_tools: bool,
    },
    /// Run scientific empirical benchmarks evaluating discovery, grounding, contracts, and memory lift
    Bench {
        #[arg(long, short = 'v')]
        verbose: bool,
        #[arg(long)]
        external: Option<std::path::PathBuf>,
    },
    /// Answer why code was designed this way, with active policy, historical evolution, and provenance
    Why { target: String },
    /// Inspect memory liveness, scope resolution, and knowledge health without mutating state
    Doctor,
    /// Controlled garbage collection with dry-run inspection and explicit operational flags
    Gc {
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        candidates: bool,
        #[arg(long)]
        archive: bool,
        #[arg(long)]
        vacuum: bool,
    },
    /// Orchestrated Pre-Flight Handshake: compile context, predict blast radius, discover decisions, lock contract
    Preflight {
        task: String,
        #[arg(long, default_value_t = 1200)]
        token_budget: usize,
        #[arg(long)]
        forbidden: Option<Vec<String>>,
    },
    /// Orchestrated Post-Flight Guard: evaluate mutation against contract and constitution, generate candidates
    Postflight {
        #[arg(long)]
        contract_id: Option<String>,
        #[arg(long)]
        strict: bool,
        #[arg(long)]
        staged: bool,
        #[arg(long)]
        base: Option<String>,
        #[arg(long)]
        ci: bool,
    },
    /// Local deterministic postflight validation: inspects diff vs contract, scope, staleness, and test evidence
    ValidateLocal {
        #[arg(long)]
        contract_id: Option<String>,
        #[arg(long)]
        strict: bool,
        #[arg(long)]
        staged: bool,
        #[arg(long)]
        test_passed: Option<bool>,
        #[arg(long)]
        build_passed: Option<bool>,
    },
    /// Formulate structured recovery repair plan for a contract violation
    Recover {
        /// Change Contract ID to recover (defaults to active contract if omitted)
        contract_id: Option<String>,
    },
    /// Analyze architectural decision drift, boundary erosion, and scoped staleness
    Drift {
        /// Filter drift analysis to a specific module
        #[arg(long)]
        module: Option<String>,
        /// Filter drift analysis to a specific decision ID
        #[arg(long)]
        decision: Option<String>,
        /// Commit hash to calculate drift since
        #[arg(long)]
        since: Option<String>,
        /// Configured mutation threshold for STALE_REVIEW (default 5)
        #[arg(long, default_value_t = drift::DEFAULT_STALENESS_THRESHOLD, alias = "threshold")]
        staleness_threshold: usize,
        /// Output format (text or json)
        #[arg(long, default_value = "text")]
        format: String,
    },
    /// Policy-driven Change Guard for local Git and CI pull-request workflows
    Guard {
        #[command(subcommand)]
        action: Option<GuardAction>,
        /// Path to custom policy configuration file (.toml)
        #[arg(long)]
        policy: Option<PathBuf>,
        /// Base commit or ref to compare against (e.g. origin/main)
        #[arg(long)]
        base: Option<String>,
        /// Explicit Change Contract JSON file path
        #[arg(long)]
        file: Option<String>,
        /// Check staged index changes only (pre-commit mode)
        #[arg(long)]
        staged: bool,
        /// Enforce strict policy (treat unexpected expansions as blocking)
        #[arg(long)]
        strict: bool,
        /// Output format (text or json)
        #[arg(long, default_value = "text")]
        format: String,
        /// Detailed diagnostic mode explaining checks executed and skipped
        #[arg(long, alias = "explain")]
        diagnostic: bool,
        /// Install opt-in Git pre-commit hook
        #[arg(long)]
        install_hook: bool,
        /// Uninstall opt-in Git pre-commit hook
        #[arg(long)]
        uninstall_hook: bool,
        /// Dry run for hook operations
        #[arg(long)]
        dry_run: bool,
    },
    /// Manage Git pre-commit hooks for automated change contract validation
    Hook {
        #[command(subcommand)]
        action: HookAction,
    },
    /// Native Micro-Knowledge Graph and repository intelligence queries
    Graph {
        #[command(subcommand)]
        action: GraphAction,
    },
    /// Inspect local Efficiency Insights measurements, comparisons, explanations, and exports
    Stats {
        #[command(subcommand)]
        action: Option<StatsAction>,
        /// Filter summary metrics to sessions started at or after this RFC-3339 timestamp
        #[arg(long)]
        since: Option<String>,
    },
    /// Configure local opt-in Efficiency Insights tracking and isolated storage cleanup
    Insights {
        #[command(subcommand)]
        action: InsightsAction,
    },
}

#[derive(Subcommand, Debug, Clone)]
pub enum StatsAction {
    /// Inspect detailed metrics for a single session (or list sessions with --list)
    Session {
        /// Optional session ID (defaults to most recent session unless --list is set)
        session_id: Option<String>,
        /// List sessions with bounded pagination
        #[arg(long)]
        list: bool,
        /// Filter listed sessions by status (all, completed, partial, incomplete, active, cancelled, infrastructure_failure)
        #[arg(long)]
        status: Option<String>,
        /// Filter sessions started at or after this RFC-3339 timestamp
        #[arg(long)]
        since: Option<String>,
        /// Pagination offset when listing sessions
        #[arg(long, default_value_t = 0)]
        offset: usize,
        /// Maximum sessions (with --list) or spans (for session detail) to display
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Compare two persisted sessions, a stored pair_id, or a CounterfactualPair JSON file
    Compare {
        /// Control session ID or stored pair_id (optional if --pair-file is provided)
        control_or_pair: Option<String>,
        /// Treatment session ID (required when comparing two persisted sessions directly)
        treatment: Option<String>,
        /// Path to a CounterfactualPair JSON file
        #[arg(long)]
        pair_file: Option<PathBuf>,
    },
    /// Explain metric definitions, evidence levels, formulas, and billing limitations
    Explain {
        /// Optional single metric name to explain
        metric: Option<String>,
    },
    /// Inspect AI coding-agent telemetry reconciled with Engram MCP activity (read-only)
    Agent {
        /// Optional agent session ID filter
        #[arg(long)]
        session: Option<String>,
        /// Include full sessions that have at least one agent event at or after this RFC-3339 timestamp
        #[arg(long)]
        since: Option<String>,
    },
    /// Inspect overall observed workflow efficiency and optional baseline-vs-treatment deltas (read-only)
    Efficiency {
        /// Optional treatment/target agent session ID filter
        #[arg(long)]
        session: Option<String>,
        /// Include full sessions that have at least one agent event at or after this RFC-3339 timestamp
        #[arg(long)]
        since: Option<String>,
        /// Optional baseline session ID to compare against `--session`
        #[arg(long)]
        baseline_session: Option<String>,
        /// Optional CounterfactualPair JSON file for paired benchmark comparison
        #[arg(long)]
        pair_file: Option<PathBuf>,
    },
    /// Export local Efficiency Insights data in stable JSON or CSV format (read-only on DB)
    Export {
        /// Output file path (refuses `.engram/`, `.git/`, symlinks, and existing files without --force; format via global `--format json|csv`, default `json`)
        #[arg(long, short = 'o')]
        output: PathBuf,
        /// Allow overwriting an existing regular file atomically
        #[arg(long)]
        force: bool,
        /// Export canonical agent telemetry events CSV schema instead of session summary CSV
        #[arg(long)]
        agent: bool,
        /// Filter exported sessions (and embedded/CSV agent events) by exact session ID
        #[arg(long)]
        session: Option<String>,
        /// Filter exported sessions by status
        #[arg(long)]
        status: Option<String>,
        /// Filter exported sessions (and embedded/CSV agent events) to sessions with started_at >= this RFC-3339 timestamp (differs from `stats agent --since`, which matches any event >= timestamp)
        #[arg(long)]
        since: Option<String>,
        /// Pagination offset
        #[arg(long, default_value_t = 0)]
        offset: usize,
        /// Maximum sessions to export (1..=1000)
        #[arg(long, default_value_t = 500)]
        limit: usize,
    },
}

#[derive(Subcommand, Debug, Clone)]
pub enum AdapterAction {
    /// Show opt-in status, health, capability limits, and ingest counters for adapters
    Status {
        /// Optional single adapter identifier (e.g. claude-code, canonical)
        adapter: Option<String>,
    },
    /// Enable an implemented local agent telemetry adapter in `.engram/config.yaml`
    Enable {
        /// Implemented adapter identifier (claude-code, canonical)
        adapter: String,
    },
    /// Disable an agent telemetry adapter while preserving historical events
    Disable {
        /// Adapter identifier
        adapter: String,
    },
    /// Ingest locally captured JSONL events for an enabled adapter (`-` reads stdin)
    Ingest {
        /// Adapter identifier (claude-code, canonical)
        adapter: String,
        /// Local JSONL file path or `-` for stdin
        #[arg(long)]
        input: String,
    },
    /// Delete only agent telemetry events and ingest audit rows (requires --confirm)
    Purge {
        /// Explicit confirmation required for destructive removal of agent telemetry
        #[arg(long)]
        confirm: bool,
    },
}

#[derive(Subcommand, Debug, Clone)]
pub enum InsightsAction {
    /// Enable opt-in local Efficiency Insights tracking in `.engram/config.yaml`
    Enable {
        /// Retention window in days (1..=3650)
        #[arg(long)]
        retention_days: Option<u32>,
    },
    /// Disable local Efficiency Insights tracking (preserves existing historical data)
    Disable,
    /// Show effective tracking configuration, source, and local database presence
    Status,
    /// List known coding-agent telemetry adapters, support classifications, and opt-in state
    Adapters,
    /// Manage opt-in local coding-agent telemetry adapters
    Adapter {
        #[command(subcommand)]
        action: AdapterAction,
    },
    /// Delete only `.engram/insights.db` and its WAL/SHM sidecars (requires --confirm)
    Purge {
        /// Explicit confirmation required for destructive removal of insights history
        #[arg(long)]
        confirm: bool,
    },
}

#[derive(Subcommand, Debug, Clone)]
pub enum GraphAction {
    /// Inspect knowledge graph status, node/edge counts, and index health
    Status,
    /// Query neighborhood around a file or symbol
    Query {
        target: String,
        #[arg(long)]
        file: Option<String>,
        #[arg(long, default_value_t = 2)]
        depth: usize,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Query change impact, callers, dependent files, tests, and governing contracts
    Impact {
        target: String,
        #[arg(long)]
        file: Option<String>,
        #[arg(long, default_value_t = 2)]
        depth: usize,
    },
    /// Query shortest call path between two symbols
    CallPath {
        source: String,
        target: String,
        #[arg(long, default_value_t = 4)]
        max_depth: usize,
    },
    /// Trace vertical cross-layer architectural feature flows
    Trace {
        query: String,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long, default_value_t = 5)]
        max_depth: usize,
        #[arg(long, default_value_t = 3)]
        max_paths: usize,
        #[arg(long)]
        confidence: Option<String>,
    },
    /// Inspect architectural subsystems and cross-module relationships
    Subsystems,
    /// Query forward dependencies of a file, module, or symbol
    Dependencies {
        target: String,
        #[arg(long, default_value_t = 2)]
        depth: usize,
    },
    /// Query reverse dependencies (who imports, calls, implements, inherits, or tests target)
    #[command(alias = "rdeps")]
    ReverseDependencies {
        target: String,
        #[arg(long, default_value_t = 2)]
        depth: usize,
    },
    /// Explain graph connections, resolution status, and provenance for a target
    Explain {
        target: String,
        #[arg(long, default_value_t = 2)]
        depth: usize,
    },
    /// Force a full re-index of the native micro-knowledge graph
    Reindex,
}

#[derive(Subcommand, Debug, Clone)]
pub enum GuardAction {
    /// Install pre-commit hook into Git hooks directory (.git/hooks/pre-commit or core.hooksPath)
    Install {
        /// Dry run: show what would be installed without modifying files
        #[arg(long)]
        dry_run: bool,
    },
    /// Uninstall pre-commit hook from Git hooks directory
    Uninstall {
        /// Dry run: show what would be uninstalled without modifying files
        #[arg(long)]
        dry_run: bool,
    },
    /// Execute Git pre-commit validation of staged changes
    #[command(name = "check", alias = "run")]
    Check {
        /// Path to custom policy configuration file (.toml)
        #[arg(long)]
        policy: Option<PathBuf>,
        /// Base commit or ref to compare against (e.g. origin/main)
        #[arg(long)]
        base: Option<String>,
        /// Explicit Change Contract JSON file path
        #[arg(long)]
        file: Option<String>,
        /// Check staged index changes only (pre-commit mode)
        #[arg(long)]
        staged: bool,
        /// Enforce strict policy (treat unexpected expansions as blocking)
        #[arg(long)]
        strict: bool,
        /// Output format (text or json)
        #[arg(long, default_value = "text")]
        format: String,
        /// Detailed diagnostic mode explaining checks executed and skipped
        #[arg(long, alias = "explain")]
        diagnostic: bool,
    },
}

#[derive(Subcommand)]
pub enum HookAction {
    /// Execute Git pre-commit validation of staged changes
    #[command(name = "pre-commit", alias = "run")]
    PreCommit {
        /// Enforce strict policy (treat unexpected expansions as blocking)
        #[arg(long)]
        strict: bool,
        /// Explicitly require an active Change Contract (fail if none exists)
        #[arg(long)]
        enforce_contract: bool,
        /// Path to custom policy configuration file (.toml)
        #[arg(long)]
        policy: Option<PathBuf>,
        /// Explicit Change Contract JSON file path
        #[arg(long)]
        file: Option<String>,
        /// Force machine-readable JSON output
        #[arg(long)]
        json: bool,
    },
    /// Install pre-commit hook into Git hooks directory (.git/hooks/pre-commit or core.hooksPath)
    Install {
        /// Dry run: show what would be installed without modifying files
        #[arg(long)]
        dry_run: bool,
    },
    /// Uninstall pre-commit hook from Git hooks directory
    Uninstall {
        /// Dry run: show what would be uninstalled without modifying files
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum ContractAction {
    /// Create an elastic Change Contract
    Create {
        task: String,
        #[arg(long)]
        modules: Option<Vec<String>>,
        #[arg(long)]
        files: Option<Vec<String>>,
        #[arg(long)]
        forbidden: Option<Vec<String>>,
    },
    /// Check working tree, staged index, or PR diff against active Change Contract
    Check {
        contract_id: Option<String>,
        #[arg(long)]
        file: Option<String>,
        #[arg(long)]
        strict: bool,
        #[arg(long)]
        staged: bool,
        #[arg(long)]
        base: Option<String>,
        #[arg(long)]
        check_provenance: bool,
        #[arg(long)]
        allow_no_contract: bool,
    },
    /// Ratify a Change Contract boundary expansion with human authorization
    Ratify {
        contract_id: String,
        #[arg(long, default_value = "developer")]
        by: String,
        #[arg(long, default_value = "Human ratified boundary expansion")]
        reason: String,
    },
    /// Reconcile contract with human approval/additions
    Reconcile {
        contract_id: String,
        reason: String,
        #[arg(long)]
        actor: Option<String>,
        #[arg(long)]
        add_files: Vec<String>,
        #[arg(long)]
        add_modules: Vec<String>,
    },
    /// Install pre-commit hook into .git/hooks/pre-commit
    InstallHook {
        #[arg(long)]
        dry_run: bool,
    },
    /// Uninstall pre-commit hook from .git/hooks/pre-commit
    UninstallHook {
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum MemoryAction {
    /// List all durable engineering memories
    List,
    /// Record an architectural decision and rationale into durable memory
    Record {
        title: String,
        statement: String,
        reason: String,
        #[arg(long)]
        modules: Vec<String>,
        #[arg(long)]
        files: Vec<String>,
        #[arg(long)]
        accepted_by: Option<String>,
    },
    /// List pending memory candidates awaiting review
    Candidates,
    /// Promote a candidate to durable memory after review
    Promote {
        candidate_id: String,
        #[arg(long)]
        accepted_by: Option<String>,
        #[arg(long)]
        reason: Option<String>,
    },
    /// Reject a candidate or provisional decision proposal, preventing promotion
    Reject {
        candidate_id: String,
        #[arg(long, default_value = "Rejected by reviewer")]
        reason: String,
        #[arg(long)]
        rejected_by: Option<String>,
    },
    /// Explicitly ratify an architectural decision with human reviewer authorization
    Ratify {
        decision_id: String,
        #[arg(long, default_value = "developer")]
        by: String,
        #[arg(long, default_value = "Human ratified architectural decision")]
        reason: String,
        #[arg(long)]
        commit: Option<String>,
    },
    /// Re-ratify an architectural decision with current or specified commit and reviewer name
    #[command(name = "re-ratify")]
    ReRatify {
        decision_id: String,
        #[arg(long)]
        commit: Option<String>,
        #[arg(long, default_value = "developer")]
        by: String,
    },
}

#[derive(Subcommand)]
enum HistoryAction {
    /// Query co-change signals for a file
    Cochanges {
        file: String,
        #[arg(long, default_value_t = 0.25)]
        min_probability: f64,
    },
    /// Mine and cache Git co-changes
    Mine {
        #[arg(long, default_value_t = 200)]
        window: usize,
    },
}

fn print_json(v: impl Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(&v)?);
    Ok(())
}

#[derive(Debug, Default)]
struct RepoInitProfile {
    languages: Vec<String>,
    framework: Option<&'static str>,
    evidence: Vec<String>,
}

fn scan_repo_languages(root: &Path) -> (BTreeSet<&'static str>, bool) {
    let mut langs = BTreeSet::new();
    let mut has_tsconfig = root.join("tsconfig.json").is_file();
    let mut visited = 0usize;
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];

    while let Some((dir, depth)) = stack.pop() {
        if depth > 5 || visited >= 1500 {
            break;
        }
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|x| x.path())).collect();
        entries.sort();
        for p in entries {
            if visited >= 1500 {
                break;
            }
            visited += 1;
            let name = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if p.is_dir() {
                if !matches!(
                    name.as_str(),
                    ".git"
                        | ".engram"
                        | "node_modules"
                        | "target"
                        | "dist"
                        | "build"
                        | "__pycache__"
                        | ".venv"
                        | "venv"
                        | "vendor"
                        | "bin"
                        | "obj"
                ) && !name.starts_with('.')
                {
                    stack.push((p, depth + 1));
                }
                continue;
            }
            if name == "tsconfig.json" {
                has_tsconfig = true;
                langs.insert("typescript");
            } else if name == "cargo.toml" {
                langs.insert("rust");
            } else if name == "go.mod" {
                langs.insert("go");
            } else if name == "pom.xml" || name == "build.gradle" || name == "build.gradle.kts" {
                langs.insert("java");
            } else if name == "pyproject.toml"
                || name == "requirements.txt"
                || name == "setup.py"
                || name == "setup.cfg"
            {
                langs.insert("python");
            } else if name.ends_with(".csproj") || name.ends_with(".sln") {
                langs.insert("csharp");
            } else if name.ends_with(".py") {
                langs.insert("python");
            } else if name.ends_with(".ts") || name.ends_with(".tsx") {
                langs.insert("typescript");
            } else if name.ends_with(".js")
                || name.ends_with(".jsx")
                || name.ends_with(".mjs")
                || name.ends_with(".cjs")
            {
                langs.insert("javascript");
            } else if name.ends_with(".rs") {
                langs.insert("rust");
            } else if name.ends_with(".go") {
                langs.insert("go");
            } else if name.ends_with(".java") {
                langs.insert("java");
            } else if name.ends_with(".cs") {
                langs.insert("csharp");
            }
        }
    }
    (langs, has_tsconfig)
}

fn collect_npm_dependencies(root: &Path) -> (BTreeSet<String>, bool) {
    let pkg_path = root.join("package.json");
    let mut deps = BTreeSet::new();
    if !pkg_path.is_file() {
        return (deps, false);
    }
    let Ok(content) = fs::read_to_string(&pkg_path) else {
        return (deps, true);
    };
    let Ok(val) = serde_json::from_str::<Value>(&content) else {
        return (deps, true);
    };
    let Some(obj) = val.as_object() else {
        return (deps, true);
    };
    for section in ["dependencies", "devDependencies", "peerDependencies"] {
        if let Some(map) = obj.get(section).and_then(|v| v.as_object()) {
            for k in map.keys() {
                deps.insert(k.to_ascii_lowercase());
            }
        }
    }
    (deps, false)
}

fn normalize_py_dep_token(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches(|c| c == '"' || c == '\'');
    let head = trimmed
        .split(['=', '<', '>', '!', '~', ';', '[', ' ', '\t'])
        .next()
        .unwrap_or("")
        .trim();
    head.to_ascii_lowercase().replace('_', "-")
}

fn collect_python_dependencies(root: &Path) -> BTreeSet<String> {
    let mut deps = BTreeSet::new();
    for req_file in ["requirements.txt", "requirements-dev.txt"] {
        let p = root.join(req_file);
        if let Ok(content) = fs::read_to_string(&p) {
            for line in content.lines() {
                let before_comment = line.split('#').next().unwrap_or("").trim();
                if before_comment.is_empty() || before_comment.starts_with('-') {
                    continue;
                }
                let tok = normalize_py_dep_token(before_comment);
                if !tok.is_empty() {
                    deps.insert(tok);
                }
            }
        }
    }

    let pyproject = root.join("pyproject.toml");
    if let Ok(content) = fs::read_to_string(&pyproject) {
        let mut in_dep_section = false;
        let mut in_bracket_list = false;
        for line in content.lines() {
            let clean = line.split('#').next().unwrap_or("").trim();
            if clean.is_empty() {
                continue;
            }
            if clean.starts_with('[') {
                in_bracket_list = false;
                let low = clean.to_ascii_lowercase();
                in_dep_section = low.contains("dependencies");
                continue;
            }
            let low = clean.to_ascii_lowercase();
            if low.starts_with("dependencies")
                || low.starts_with("optional-dependencies")
                || low.starts_with("dev-dependencies")
            {
                in_bracket_list = clean.contains('[') && !clean.contains(']');
                extract_quoted_py_deps(clean, &mut deps);
                continue;
            }
            if in_bracket_list {
                extract_quoted_py_deps(clean, &mut deps);
                if clean.contains(']') {
                    in_bracket_list = false;
                }
            } else if in_dep_section && let Some((k, _)) = clean.split_once('=') {
                let norm = normalize_py_dep_token(k);
                if !norm.is_empty() && norm != "python" {
                    deps.insert(norm);
                }
            }
        }
    }

    for setup_file in ["setup.py", "setup.cfg"] {
        let p = root.join(setup_file);
        if let Ok(content) = fs::read_to_string(&p) {
            let mut in_install_req = false;
            for line in content.lines() {
                let clean = line.split('#').next().unwrap_or("").trim();
                let low = clean.to_ascii_lowercase();
                if low.contains("install_requires") {
                    in_install_req = true;
                    extract_quoted_py_deps(clean, &mut deps);
                    if setup_file == "setup.py" && clean.contains(']') {
                        in_install_req = false;
                    }
                    continue;
                }
                if in_install_req {
                    if setup_file == "setup.py" {
                        extract_quoted_py_deps(clean, &mut deps);
                        if clean.contains(']') {
                            in_install_req = false;
                        }
                    } else if clean.contains('=') || clean.starts_with('[') || clean.is_empty() {
                        in_install_req = false;
                    } else {
                        let tok = normalize_py_dep_token(clean);
                        if !tok.is_empty() {
                            deps.insert(tok);
                        }
                    }
                }
            }
        }
    }

    deps
}

fn extract_quoted_py_deps(line: &str, out: &mut BTreeSet<String>) {
    for quote in ['"', '\''] {
        let mut rest = line;
        while let Some(start) = rest.find(quote) {
            let after = &rest[start + 1..];
            if let Some(end) = after.find(quote) {
                let inner = &after[..end];
                let tok = normalize_py_dep_token(inner);
                if !tok.is_empty() && !tok.contains('/') {
                    out.insert(tok);
                }
                rest = &after[end + 1..];
            } else {
                break;
            }
        }
    }
}

fn detect_repo_init_profile(root: &Path) -> RepoInitProfile {
    let (langs, has_tsconfig) = scan_repo_languages(root);
    let (npm_deps, pkg_invalid) = collect_npm_dependencies(root);
    let py_deps = collect_python_dependencies(root);

    let has_ts_or_js = langs.contains("typescript") || langs.contains("javascript") || has_tsconfig;
    let has_py = langs.contains("python");

    let mut candidates: Vec<(&'static str, String)> = Vec::new();
    let mut conflicting = pkg_invalid;

    let angular_json_path = root.join("angular.json");
    let angular_json_valid = angular_json_path.is_file()
        && fs::read_to_string(&angular_json_path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .map(|v| v.is_object())
            .unwrap_or(false);
    if angular_json_path.is_file() && (!angular_json_valid || !has_ts_or_js) {
        conflicting = true;
    }

    if !pkg_invalid && has_ts_or_js {
        if angular_json_valid || npm_deps.contains("@angular/core") {
            let ev = if angular_json_valid {
                "angular.json".to_string()
            } else {
                "package.json:@angular/core".to_string()
            };
            candidates.push(("angular", ev));
        }
        if npm_deps.contains("react") || npm_deps.contains("react-dom") {
            candidates.push(("react", "package.json:react".to_string()));
        }
        if npm_deps.contains("express") {
            candidates.push(("express", "package.json:express".to_string()));
        }
    } else if !npm_deps.is_empty() && !has_ts_or_js {
        conflicting = true;
    }

    if has_py {
        if py_deps.contains("flask") {
            candidates.push(("flask", "python_manifest:flask".to_string()));
        }
        let manage_py_django = root
            .join("manage.py")
            .is_file()
            .then(|| fs::read_to_string(root.join("manage.py")).ok())
            .flatten()
            .map(|s| {
                s.contains("DJANGO_SETTINGS_MODULE") || s.contains("execute_from_command_line")
            })
            .unwrap_or(false);
        if py_deps.contains("django") || manage_py_django {
            let ev = if py_deps.contains("django") {
                "python_manifest:django".to_string()
            } else {
                "manage.py".to_string()
            };
            candidates.push(("django", ev));
        }
    }

    let (framework, evidence) = if !conflicting && candidates.len() == 1 {
        let (fw, ev) = candidates.into_iter().next().unwrap();
        (Some(fw), vec![ev])
    } else {
        (None, Vec::new())
    };

    RepoInitProfile {
        languages: langs.into_iter().map(str::to_string).collect(),
        framework,
        evidence,
    }
}

fn format_constitution_yaml(profile: &RepoInitProfile) -> String {
    let fw_comment = match profile.framework {
        Some("react") => {
            "# Framework guidance (react): keep side effects in hooks/services and avoid direct DOM mutation.\n"
        }
        Some("angular") => {
            "# Framework guidance (angular): keep components focused on presentation state and delegate I/O to services.\n"
        }
        Some("express") => {
            "# Framework guidance (express): keep route handlers thin and validate inputs consistently in middleware.\n"
        }
        Some("flask") => {
            "# Framework guidance (flask): keep route handlers modular, validate payloads, and avoid hardcoded secrets.\n"
        }
        Some("django") => {
            "# Framework guidance (django): keep views concise, separate domain/ORM logic, and guard migrations.\n"
        }
        _ => "",
    };
    format!(
        "# Engram Project Constitution (language-neutral defaults)\n\
# Define optional repository-specific PATTERN, DEPENDENCY, or ARCHITECTURE rules below.\n\
# General guidance: keep edits scoped, preserve public interfaces, and run targeted tests.\n\
{fw_comment}\
schema_version: 1\n\
architecture:\n\
  pattern: neutral\n\
rules: []\n"
    )
}

fn format_config_yaml(profile: &RepoInitProfile) -> String {
    let langs = if profile.languages.is_empty() {
        "typescript, javascript, python, csharp, rust, go, java".to_string()
    } else {
        profile.languages.join(", ")
    };
    let mut out = format!(
        "schema_version: 1\nanalyzer_version: engram-{}\nlanguages: [{}]\ndefault_token_budget: 1200\nhistorical_half_life_commits: 200\n",
        env!("CARGO_PKG_VERSION"),
        langs
    );
    if let Some(fw) = profile.framework {
        out.push_str(&format!(
            "detected_framework: {fw}\nframework_confidence: high\n"
        ));
        if !profile.evidence.is_empty() {
            out.push_str(&format!(
                "framework_evidence: [{}]\n",
                profile.evidence.join(", ")
            ));
        }
    }
    out
}

fn format_engramignore(profile: &RepoInitProfile) -> String {
    let mut lines: Vec<&'static str> = vec![
        "# Categorized ignore patterns",
        "SECRET:.env",
        "SECRET:.env.*",
        "SECRET:*.pem",
        "SECRET:*.key",
    ];
    let has = |l: &str| profile.languages.iter().any(|x| x == l);
    let empty = profile.languages.is_empty();
    let mut push_unique = |item: &'static str| {
        if !lines.contains(&item) {
            lines.push(item);
        }
    };

    if empty || has("typescript") || has("javascript") {
        push_unique("VENDORED:node_modules/");
        push_unique("BUILD:dist/");
        push_unique("BUILD:build/");
        push_unique("BUILD:coverage/");
        push_unique("GENERATED:*.min.js");
    }
    if has("python") {
        push_unique("BUILD:__pycache__/");
        push_unique("BUILD:.pytest_cache/");
        push_unique("VENDORED:.venv/");
        push_unique("VENDORED:venv/");
        push_unique("BUILD:dist/");
        push_unique("BUILD:build/");
    }
    if has("rust") {
        push_unique("BUILD:target/");
    }
    if has("go") {
        push_unique("VENDORED:vendor/");
        push_unique("BUILD:bin/");
    }
    if has("java") {
        push_unique("BUILD:target/");
        push_unique("BUILD:build/");
        push_unique("BUILD:.gradle/");
    }
    if has("csharp") {
        push_unique("BUILD:bin/");
        push_unique("BUILD:obj/");
    }

    lines.join("\n") + "\n"
}

fn init_with_options(root: &Path, read_only: bool, create_engramignore: bool) -> Result<Value> {
    let root = root_path(root)?;
    let dir = root.join(".engram");
    let profile = detect_repo_init_profile(&root);

    let constitution_path = dir.join("constitution.yaml");
    let constitution_yml_path = dir.join("constitution.yml");
    let has_user_constitution = constitution_path.exists() || constitution_yml_path.exists();
    let cfg_path = dir.join("config.yaml");
    let ig_path = root.join(".engramignore");

    let mut authorized_files: Vec<&'static str> =
        vec![".engram/constitution.yaml", ".engram/config.yaml"];
    if create_engramignore {
        authorized_files.push(".engramignore");
    }

    let mut planned_files: Vec<&'static str> = Vec::new();
    let mut preserved_files: Vec<&'static str> = Vec::new();
    let mut created_files: Vec<&'static str> = Vec::new();

    if has_user_constitution {
        if constitution_path.exists() {
            preserved_files.push(".engram/constitution.yaml");
        } else {
            preserved_files.push(".engram/constitution.yml");
        }
    } else {
        planned_files.push(".engram/constitution.yaml");
    }
    if cfg_path.exists() {
        preserved_files.push(".engram/config.yaml");
    } else {
        planned_files.push(".engram/config.yaml");
    }
    if create_engramignore {
        if ig_path.exists() {
            preserved_files.push(".engramignore");
        } else {
            planned_files.push(".engramignore");
        }
    } else if ig_path.exists() {
        preserved_files.push(".engramignore");
    }

    if !read_only {
        if !dir.exists() {
            fs::create_dir_all(&dir)?;
        }
        if !has_user_constitution {
            fs::write(&constitution_path, format_constitution_yaml(&profile))?;
            created_files.push(".engram/constitution.yaml");
        }
        if !cfg_path.exists() {
            fs::write(&cfg_path, format_config_yaml(&profile))?;
            created_files.push(".engram/config.yaml");
        }
        if create_engramignore && !ig_path.exists() {
            fs::write(&ig_path, format_engramignore(&profile))?;
            created_files.push(".engramignore");
        }
    }

    let mutated = !created_files.is_empty();
    Ok(json!({
        "root": root,
        "project_id": project_id(&root),
        "cache": cache_dir(&root)?,
        "initialized": !read_only,
        "mode": if read_only { "read_only" } else { "authorized" },
        "mutated": mutated,
        "authorized_files": authorized_files,
        "planned_files": planned_files,
        "created_files": created_files,
        "preserved_files": preserved_files,
        "detected_languages": profile.languages,
        "detected_framework": profile.framework,
    }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InsightsStdoutFormat {
    Text,
    Json,
}

fn resolve_insights_stdout_format(
    cli_json: bool,
    cli_format: Option<&str>,
) -> Result<InsightsStdoutFormat> {
    match cli_format.map(|f| f.trim().to_ascii_lowercase()).as_deref() {
        None => Ok(if cli_json {
            InsightsStdoutFormat::Json
        } else {
            InsightsStdoutFormat::Text
        }),
        Some("json") => Ok(InsightsStdoutFormat::Json),
        Some("text") if !cli_json => Ok(InsightsStdoutFormat::Text),
        Some("text") => Err(anyhow!(
            "Conflicting flags: --json cannot be combined with --format text"
        )),
        Some(other) => Err(anyhow!(
            "Unsupported --format '{other}' for this command; supported formats: text, json"
        )),
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let root = &cli.root;
    let force_json = cli.json
        || cli
            .format
            .as_deref()
            .map(|f| f.eq_ignore_ascii_case("json"))
            .unwrap_or(false);

    if cli.build_info {
        if force_json {
            println!("{}", engram::build_info::build_info_json());
        } else {
            println!("{}", engram::build_info::VERSION_FULL);
        }
        return Ok(());
    }

    match cli.command {
        None => {
            let res = analyze(root)?;
            if force_json {
                print_json(res)?;
            } else {
                printer::print_analysis_summary(&res);
            }
        }
        Some(CommandLine::Analyze { incremental }) => {
            if incremental {
                let res = incremental::incremental_analyze(root)?;
                if force_json {
                    print_json(&res)?;
                } else {
                    printer::print_incremental_summary(&res);
                }
            } else {
                let res = analyze(root)?;
                if force_json {
                    print_json(res)?;
                } else {
                    printer::print_analysis_summary(&res);
                }
            }
        }
        Some(CommandLine::Init {
            read_only,
            no_engramignore,
        }) => print_json(init_with_options(root, read_only, !no_engramignore)?)?,
        Some(CommandLine::Context {
            task,
            token_budget,
            explain,
            subpath,
            language,
        }) => {
            let res = context_scoped(
                root,
                &task,
                token_budget,
                subpath.as_deref(),
                language.as_deref(),
            )?;
            if force_json {
                print_json(res)?;
            } else {
                printer::print_context_result(&res, explain);
            }
        }
        Some(CommandLine::AnalyzeTask { task, token_budget }) => {
            let (id, ctx) = analyze_task(root, &task, token_budget)?;
            print_json(json!({ "task_id": id, "context": ctx }))?;
        }
        Some(CommandLine::Contract { action, task_id }) => match action {
            Some(ContractAction::Create {
                task,
                modules,
                files,
                forbidden,
            }) => {
                let c = contract::create_contract(root, &task, modules, files, forbidden)?;
                print_json(c)?;
            }
            Some(ContractAction::Check {
                contract_id,
                file,
                strict,
                staged,
                base,
                check_provenance,
                allow_no_contract,
            }) => {
                let options = contract::CheckOptions {
                    contract_id,
                    file,
                    strict,
                    staged,
                    base_commit: base,
                    check_provenance,
                    allow_no_contract,
                };
                let result = contract::check_contract(root, &options);
                if force_json {
                    print_json(&result)?;
                } else {
                    let is_github_ci =
                        std::env::var("GITHUB_ACTIONS").is_ok() || std::env::var("CI").is_ok();
                    print!("{}", contract::format_check_report(&result, is_github_ci));
                }
                if let Ok(summary_file) = std::env::var("GITHUB_STEP_SUMMARY")
                    && !summary_file.is_empty()
                {
                    use std::io::Write;
                    if let Ok(mut f) = fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&summary_file)
                    {
                        let _ = writeln!(f, "{}", contract::format_check_markdown_summary(&result));
                    }
                }
                if result.exit_code != 0 {
                    std::process::exit(result.exit_code);
                }
            }
            Some(ContractAction::Ratify {
                contract_id,
                by,
                reason,
            }) => {
                let c = contract::ratify_contract(root, &contract_id, &by, &reason)?;
                if force_json {
                    print_json(&c)?;
                } else {
                    println!("✓ Ratified Change Contract '{}' by {}", c.contract_id, by);
                }
            }
            Some(ContractAction::Reconcile {
                contract_id,
                reason,
                actor,
                add_files,
                add_modules,
            }) => {
                let act = actor.as_deref().unwrap_or("developer");
                let c = contract::reconcile_contract(
                    root,
                    &contract_id,
                    &reason,
                    act,
                    add_files,
                    add_modules,
                )?;
                print_json(c)?;
            }
            Some(ContractAction::InstallHook { dry_run }) => {
                let msg = contract::install_pre_commit_hook(root, dry_run)?;
                println!("{msg}");
            }
            Some(ContractAction::UninstallHook { dry_run }) => {
                let msg = contract::uninstall_pre_commit_hook(root, dry_run)?;
                println!("{msg}");
            }
            None => {
                if let Some(id) = task_id {
                    print_json(make_contract(root, &id)?)?;
                } else if let Ok(Some(active)) = contract::get_active_contract(root) {
                    print_json(active)?;
                } else {
                    println!(
                        "No active contract found. Create one with: engram contract create \"<goal>\""
                    );
                }
            }
        },
        Some(CommandLine::Memory { action }) => match action {
            MemoryAction::List => {
                let doc = memory::load_durable_memories(root)?;
                if force_json {
                    print_json(doc)?;
                } else {
                    println!("🧠 Durable Engineering Memory (.engram/memory.yaml)");
                    println!("──────────────────────────────────────────");
                    if doc.memories.is_empty() {
                        println!("  No durable memories recorded yet.");
                    }
                    for m in doc.memories {
                        println!("  ✓ [{}] {}", m.id, m.title);
                        println!("    Statement: {}", m.statement);
                        println!("    Reason:    {}", m.reason);
                        println!(
                            "    Accepted:  {} by {}",
                            m.accepted_at.format("%Y-%m-%d"),
                            m.accepted_by
                        );
                        println!();
                    }
                }
            }
            MemoryAction::Record {
                title,
                statement,
                reason,
                modules,
                files,
                accepted_by,
            } => {
                let act = accepted_by.as_deref().unwrap_or("developer");
                let m = memory::record_decision(
                    root, &title, &statement, &reason, modules, files, None, act,
                )?;
                print_json(m)?;
            }
            MemoryAction::Candidates => {
                let cands = memory::list_candidates(root)?;
                print_json(cands)?;
            }
            MemoryAction::Promote {
                candidate_id,
                accepted_by,
                reason,
            } => {
                let act = accepted_by.as_deref().unwrap_or("developer");
                let m = memory::promote_candidate(root, &candidate_id, act, reason.as_deref())?;
                print_json(m)?;
            }
            MemoryAction::Reject {
                candidate_id,
                reason,
                rejected_by,
            } => {
                let act = rejected_by.as_deref().unwrap_or("developer");
                match memory::reject_candidate(root, &candidate_id, act, &reason) {
                    Ok(()) => {
                        print_json(json!({"rejected": true, "candidate_id": candidate_id}))?;
                    }
                    Err(_) => {
                        let mem = memory::reject_decision(root, &candidate_id, act, &reason)?;
                        if force_json {
                            print_json(&mem)?;
                        } else {
                            println!("✓ Rejected architectural decision '{}' by {}.", mem.id, act);
                        }
                    }
                }
            }
            MemoryAction::Ratify {
                decision_id,
                by,
                reason,
                commit,
            } => {
                let mem =
                    memory::ratify_decision(root, &decision_id, &by, &reason, commit.as_deref())?;
                if force_json {
                    print_json(&mem)?;
                } else {
                    println!("✓ Ratified architectural decision '{}' by {}.", mem.id, by);
                    println!("  Title:           {}", mem.title);
                    println!("  State:           {:?}", mem.lifecycle_state);
                    if let Some(ref c) = mem.ratified_at_commit {
                        println!("  Ratified Commit: {c}");
                    }
                }
            }
            MemoryAction::ReRatify {
                decision_id,
                commit,
                by,
            } => {
                let mem = memory::re_ratify_decision(root, &decision_id, commit.as_deref(), &by)?;
                if force_json {
                    print_json(&mem)?;
                } else {
                    println!("✓ Decision '{}' successfully re-ratified.", mem.id);
                    println!(
                        "  Ratified at commit: {}",
                        mem.ratified_at_commit.as_deref().unwrap_or("WORKTREE")
                    );
                    println!(
                        "  Ratified by:        {}",
                        mem.ratified_by.as_deref().unwrap_or(&by)
                    );
                    println!("  Lifecycle State:    {:?}", mem.lifecycle_state);
                }
            }
        },
        Some(CommandLine::History { action }) => match action {
            HistoryAction::Cochanges {
                file,
                min_probability,
            } => {
                let sigs = git_history::get_cochanges_for_file(root, &file, min_probability)?;
                if force_json {
                    print_json(sigs)?;
                } else {
                    println!("⚡ Historical Co-Change Signals for: {file}");
                    println!("──────────────────────────────────────────");
                    if sigs.is_empty() {
                        println!(
                            "  No significant co-changes detected in historical commit window."
                        );
                    }
                    for s in sigs {
                        println!("  • {}", s.advisory_message);
                    }
                }
            }
            HistoryAction::Mine { window } => {
                let count = git_history::mine_and_persist_cochanges(root, window)?;
                if force_json {
                    print_json(json!({"cochange_edges_mined": count, "window": window}))?;
                } else {
                    println!(
                        "✓ Mined and cached {} co-change relationships from the last {} commits.",
                        count, window
                    );
                }
            }
        },
        Some(CommandLine::Impact { target }) => {
            let res = impact(root, &target)?;
            if force_json {
                print_json(res)?;
            } else {
                printer::print_impact(&res);
            }
        }
        Some(CommandLine::Inspect { target, depth }) => {
            analyzer::ensure_fresh(root)?;
            let conn = storage::db(root)?;
            let cone = impact::compute_impact_cone(&conn, root, &target, depth)?;
            let active_contract = contract::get_active_contract(root).ok().flatten();
            let authorization = active_contract
                .as_ref()
                .map(|c| contract::evaluate_impact_against_contract(c, &cone));
            let affected_paths = cone.all_affected_paths();
            let audit_memories = memory::query_scoped_memories(
                root,
                &target,
                &affected_paths,
                std::slice::from_ref(&target),
                true,
            )
            .unwrap_or_default();
            let memory_conflicts = memory::detect_memory_conflicts(&audit_memories);

            if force_json {
                print_json(json!({
                    "target": cone.target_symbol,
                    "target_file": cone.target_file,
                    "impact_cone": cone,
                    "active_contract": active_contract,
                    "authorization": authorization,
                    "memories": audit_memories,
                    "memory_conflicts": memory_conflicts,
                }))?;
            } else {
                print!("{}", impact::format_impact_explanation(&cone));
                if let Some(ref c) = active_contract {
                    println!("\n📜 CONTRACT STATUS");
                    println!(
                        "  Active Contract: {} (v{}, Status: {:?})",
                        c.contract_id, c.version, c.status
                    );
                    if let Some(ref auth) = authorization {
                        if !auth.authorized_targets.is_empty() {
                            println!("  Authorized Targets (Expected):");
                            for t in &auth.authorized_targets {
                                println!("    ✓ {}", t);
                            }
                        }
                        if !auth.authorized_expansions.is_empty() {
                            println!("  Authorized Expansions (Allowed Modules):");
                            for e in &auth.authorized_expansions {
                                println!("    ✓ {}", e);
                            }
                        }
                        if !auth.unauthorized_relevant.is_empty() {
                            println!(
                                "  ⚠️ UNAUTHORIZED RELEVANT (Predicted in cone, but outside contract):"
                            );
                            for u in &auth.unauthorized_relevant {
                                println!("    • {}", u);
                            }
                        }
                        if !auth.forbidden_impacts.is_empty() {
                            println!("  🚫 FORBIDDEN BOUNDARY VIOLATIONS:");
                            for f in &auth.forbidden_impacts {
                                println!("    ❌ {}", f);
                            }
                        }
                    }
                } else {
                    println!("\n📜 CONTRACT STATUS");
                    println!("  No active Change Contract found.");
                }

                if !audit_memories.is_empty() {
                    println!("\n🧠 MEMORY");
                    for (idx, m) in audit_memories.iter().enumerate() {
                        let is_last = idx == audit_memories.len() - 1;
                        let branch = if is_last { "└──" } else { "├──" };
                        let pipe = if is_last { "    " } else { "│   " };
                        let target_desc =
                            m.scope.target.as_deref().unwrap_or(match m.scope.level {
                                memory::ScopeLevel::Global => "Global",
                                memory::ScopeLevel::Repository => "Repo",
                                _ => "Project",
                            });
                        println!("  {} {} ({})", branch, m.id, target_desc);
                        println!("  {}  Scope:     {:?}", pipe, m.scope.level);
                        match m.lifecycle_state {
                            memory::MemoryLifecycleState::Superseded => {
                                let superseding =
                                    m.superseded_by.as_deref().unwrap_or("newer policy");
                                println!("  {}  Status:    SUPERSEDED (by {})", pipe, superseding);
                            }
                            memory::MemoryLifecycleState::Durable => {
                                if let Some(ref old) = m.supersedes {
                                    println!("  {}  Status:    DURABLE (supersedes {})", pipe, old);
                                } else {
                                    println!("  {}  Status:    DURABLE", pipe);
                                }
                            }
                            memory::MemoryLifecycleState::StaleReview => {
                                println!(
                                    "  {}  Status:    STALE_REVIEW (re-ratification required)",
                                    pipe
                                );
                            }
                            _ => {
                                println!("  {}  Status:    {:?}", pipe, m.lifecycle_state);
                            }
                        }
                        println!("  {}  Statement: {}", pipe, m.statement);
                        println!("  {}  Reason:    {}", pipe, m.reason);
                        if !is_last {
                            println!("  │");
                        }
                    }
                }

                if !memory_conflicts.is_empty() {
                    println!("\n⚠️ MEMORY CONFLICTS / SHADOWING");
                    for c in &memory_conflicts {
                        println!("  • [{:?}] {}", c.conflict_type, c.explanation);
                        println!("    Resolution: {}", c.resolution);
                    }
                }
            }
        }
        Some(CommandLine::Validate { task_id }) => {
            let res = validate(root, &task_id)?;
            if force_json {
                print_json(res)?;
            } else {
                printer::print_validation(&res);
            }
        }
        Some(CommandLine::Decision {
            task_id,
            decision: choice,
            reason,
            rule_id,
            violation_id,
        }) => {
            print_json(record_decision(
                root,
                &task_id,
                &choice,
                &reason,
                rule_id.as_deref(),
                violation_id.as_deref(),
            )?)?;
        }
        Some(CommandLine::UpdateMemory { task_id }) => {
            print_json(update_memory(root, &task_id)?)?;
        }
        Some(CommandLine::Ecosystem) => {
            let report = detect_ecosystem(root)?;
            if force_json {
                print_json(report)?;
            } else {
                printer::print_ecosystem(&report);
            }
        }
        Some(CommandLine::Setup {
            client,
            list,
            check,
            dry_run,
            apply,
            force,
            status,
            remove,
        }) => {
            if list {
                if force_json {
                    print_json(json!({
                        "supported": [
                            "cursor (Cursor IDE: .cursor/mcp.json + .cursorrules)",
                            "vscode (VS Code: .vscode/mcp.json + .github/copilot-instructions.md)",
                            "claude (Claude Desktop: claude_desktop_config.json + CLAUDE.md)",
                            "windsurf (Windsurf IDE: mcp_config.json + .windsurfrules)",
                            "droid / factory (Factory AI: .factory/mcp.json + AGENTS.md)"
                        ]
                    }))?;
                } else {
                    println!("🧠 Engram Supported Integrations:");
                    println!("  ✓ Cursor:   .cursor/mcp.json               | .cursorrules");
                    println!(
                        "  ✓ VS Code:  .vscode/mcp.json               | .github/copilot-instructions.md"
                    );
                    println!("  ✓ Claude:   claude_desktop_config.json     | CLAUDE.md");
                    println!("  ✓ Windsurf: mcp_config.json                | .windsurfrules");
                    println!("  ✓ Factory:  .factory/mcp.json              | AGENTS.md");
                    println!("\nCommands:");
                    println!(
                        "  engram setup                   # Read-only auto-detection and dry-run plan"
                    );
                    println!(
                        "  engram setup --check           # Verify health of configured integrations"
                    );
                    println!("  engram setup --apply           # Apply proposed changes safely");
                    println!("  engram setup <target> --apply  # Configure specific editor");
                    println!(
                        "  engram setup --remove          # Dry-run preview of removing Engram from editors"
                    );
                    println!(
                        "  engram setup --remove --apply  # Safely disconnect Engram and strip managed blocks"
                    );
                }
            } else {
                let is_dry_run = dry_run || (!apply && !check && !status);
                let opts = setup::SetupOptions {
                    client,
                    check,
                    dry_run: is_dry_run,
                    apply,
                    force,
                    status,
                    remove,
                };
                let report = setup::orchestrate_setup(root, opts)?;
                if force_json || status {
                    print_json(&report)?;
                } else {
                    println!("🧠 Engram Integration Setup ({})", report.mode);
                    println!("──────────────────────────────────────────────────────────");
                    if report.integrations.is_empty() {
                        if remove {
                            println!("  No active Engram editor configurations found to remove.");
                        } else {
                            println!("  No matching or detected editor configurations found.");
                            println!("  Run `engram setup --list` to view all supported targets.");
                        }
                    }
                    for item in &report.integrations {
                        let icon = match item.config_status.as_str() {
                            "CONFIGURED_HEALTHY" => "✓",
                            "CONFLICT_DETECTED" => "⚠️",
                            s if s.contains("Will remove") => "🗑️",
                            _ => "○",
                        };
                        println!("  {} {} ({:?})", icon, item.display_name, item.detection);
                        println!(
                            "     Config:      {} [{}]",
                            item.config_path, item.config_status
                        );
                        if let Some(ref ip) = item.instruction_path {
                            let istat = item.instruction_status.as_deref().unwrap_or("none");
                            println!("     Instruction: {} [{}]", ip, istat);
                        }
                        if let Some(ref conflict) = item.conflict_details {
                            println!("     Conflict:    {}", conflict);
                        }
                    }
                    println!("──────────────────────────────────────────────────────────");
                    if is_dry_run && !apply {
                        if remove {
                            println!("  ℹ️ DRY-RUN REMOVAL. No files were modified.");
                            println!(
                                "  Run `engram setup --remove --apply` to execute this removal plan."
                            );
                        } else {
                            println!("  ℹ️ DRY-RUN ONLY. No files were modified.");
                            println!(
                                "  Run `engram setup --apply` to execute this integration plan."
                            );
                        }
                    } else if apply {
                        if remove {
                            println!(
                                "  ✓ Safely removed {} integration changes (0 data loss).",
                                report.changes_applied
                            );
                        } else {
                            println!(
                                "  ✓ Applied {} integration changes (0 data loss).",
                                report.changes_applied
                            );
                        }
                    }
                }
            }
        }
        Some(CommandLine::Prepare {
            task,
            task_pos,
            token_budget,
            format,
            json,
            stdout,
            no_clipboard,
            write_file,
            no_bypass,
            inject,
            inject_target,
            inject_client,
            dry_run,
        }) => {
            let task_str = task.or(task_pos).ok_or_else(|| {
                anyhow!("Task description required. Provide --task \"<goal>\" or pass task as an argument.")
            })?;
            let fmt = match format.to_lowercase().as_str() {
                "text" => prompt::PromptFormat::Text,
                _ => prompt::PromptFormat::Markdown,
            };
            let copy_clip = !no_clipboard && !stdout && !dry_run;
            let write_f = write_file && !dry_run;
            let mut res = prompt::prepare_task_context_adaptive(
                root,
                &task_str,
                token_budget,
                fmt,
                copy_clip,
                write_f,
                no_bypass,
            )?;
            if inject {
                let reports = instructions::inject_task_instructions(
                    root,
                    &res,
                    inject_target.as_deref(),
                    inject_client.as_deref(),
                    dry_run,
                )?;
                res.injected_files = reports
                    .into_iter()
                    .map(|r| r.file.to_string_lossy().to_string())
                    .collect();
            }
            if force_json || json {
                print_json(&res)?;
            } else {
                if stdout || !res.clipboard_copied {
                    println!("{}", res.content);
                }
                if dry_run {
                    eprintln!("ℹ️ DRY-RUN ONLY. No files or clipboard were modified.");
                }
                if res.bypass_active {
                    eprintln!("⚡ Adaptive Bypass Active: Trivial task detected.");
                    if let Some(ref sig) = res.classification_signals {
                        eprintln!("  Reason: {}", sig.reason);
                    }
                    eprintln!(
                        "  Bypassed Change Contract and preflight round trips. Proceed directly to editing."
                    );
                } else if res.clipboard_copied {
                    eprintln!(
                        "✓ Locked Change Contract '{}' and copied ~{} tokens of Turn-0 context to clipboard.",
                        res.contract_id, res.estimated_tokens
                    );
                    eprintln!("  Status: {}", res.completeness_status);
                    eprintln!(
                        "  Paste directly into your AI chat box (Copilot, Cursor, Windsurf, Droid)."
                    );
                    eprintln!(
                        "  Agent will skip get_context/preflight and start implementation directly."
                    );
                } else {
                    eprintln!(
                        "✓ Locked Change Contract '{}' (~{} tokens).",
                        res.contract_id, res.estimated_tokens
                    );
                    eprintln!("  Status: {}", res.completeness_status);
                }
                if let Some(ref path) = res.active_file_path {
                    eprintln!("✓ Saved task packet to: {}", path);
                }
                for f in &res.injected_files {
                    eprintln!("✓ Injected Turn-0 task directives into: {}", f);
                }
            }
        }
        Some(CommandLine::Inject {
            task,
            token_budget,
            target,
            client,
            dry_run,
            clear,
            strip,
            no_bypass,
            json,
        }) => {
            if clear {
                let reports = instructions::clear_task_instructions(
                    root,
                    target.as_deref(),
                    client.as_deref(),
                    dry_run,
                )?;
                if force_json || json {
                    print_json(&reports)?;
                } else {
                    println!("🔄 Engram Instruction Reset");
                    println!("──────────────────────────────────────────────────────────");
                    for r in &reports {
                        println!(
                            "  ✓ Reset {} to default architectural principles ({:?})",
                            r.file.display(),
                            r.action
                        );
                    }
                    if dry_run {
                        println!("  ℹ️ DRY-RUN ONLY. No files were modified.");
                    }
                }
            } else if strip {
                let reports = instructions::strip_task_instructions(
                    root,
                    target.as_deref(),
                    client.as_deref(),
                    dry_run,
                )?;
                if force_json || json {
                    print_json(&reports)?;
                } else {
                    println!("🗑️ Engram Instruction Strip");
                    println!("──────────────────────────────────────────────────────────");
                    for r in &reports {
                        println!(
                            "  ✓ Stripped managed block from {} ({:?})",
                            r.file.display(),
                            r.action
                        );
                    }
                    if dry_run {
                        println!("  ℹ️ DRY-RUN ONLY. No files were modified.");
                    }
                }
            } else {
                let task_str = task.ok_or_else(|| {
                    anyhow!("Task description required for injection. Provide a task string or use --clear / --strip.")
                })?;
                let mut res = prompt::prepare_task_context_adaptive(
                    root,
                    &task_str,
                    token_budget,
                    prompt::PromptFormat::Markdown,
                    false,
                    false,
                    no_bypass,
                )?;
                let reports = instructions::inject_task_instructions(
                    root,
                    &res,
                    target.as_deref(),
                    client.as_deref(),
                    dry_run,
                )?;
                res.injected_files = reports
                    .iter()
                    .map(|r| r.file.to_string_lossy().to_string())
                    .collect();

                if force_json || json {
                    let out = json!({
                        "task": res.task,
                        "contract_id": res.contract_id,
                        "contract_version": res.contract_version,
                        "baseline_commit": res.baseline_commit,
                        "status": res.status,
                        "bypass_active": res.bypass_active,
                        "estimated_tokens": res.estimated_tokens,
                        "reports": reports,
                        "dry_run": dry_run,
                    });
                    print_json(&out)?;
                } else {
                    println!("💉 Engram Turn-0 Instruction Injection");
                    println!("──────────────────────────────────────────────────────────");
                    if res.bypass_active {
                        println!("  ⚡ Adaptive Bypass Active (Trivial task detected)");
                        if let Some(ref sig) = res.classification_signals {
                            println!("     Reason: {}", sig.reason);
                        }
                        println!("     Directive: 0 MCP tool calls. Edit file directly.");
                    } else {
                        println!("  ✓ Locked Change Contract: {}", res.contract_id);
                        println!("     Baseline:            {}", res.baseline_commit);
                        println!("     AST Context Tokens:  ~{}", res.estimated_tokens);
                        println!("     Completeness:        {}", res.completeness_status);
                    }
                    println!("──────────────────────────────────────────────────────────");
                    for r in &reports {
                        let action_str = match r.action {
                            instructions::ManagedBlockAction::Created => "Created",
                            instructions::ManagedBlockAction::UpdatedInPlace => "Updated in-place",
                            instructions::ManagedBlockAction::AppendedPreserved => {
                                "Appended (preserved user content)"
                            }
                            instructions::ManagedBlockAction::Unchanged => "Unchanged",
                            instructions::ManagedBlockAction::RemovedPreserved => {
                                "Removed block (preserved user content)"
                            }
                            instructions::ManagedBlockAction::DeletedEmptyFile => {
                                "Deleted empty file"
                            }
                            instructions::ManagedBlockAction::NotFound => "Not found",
                        };
                        println!("  ✓ {} -> {}", r.file.display(), action_str);
                    }
                    if dry_run {
                        println!("  ℹ️ DRY-RUN ONLY. No files were written to disk.");
                    } else {
                        println!(
                            "  🚀 Turn-0 context ready. Agent will execute directly without get_context or preflight tool turns."
                        );
                    }
                }
            }
        }
        Some(CommandLine::Hook { action }) => match action {
            HookAction::PreCommit {
                strict,
                enforce_contract,
                policy,
                file,
                json,
            } => {
                let code = hook::run_hook(
                    root,
                    strict,
                    enforce_contract,
                    policy.as_deref(),
                    file.as_deref(),
                    force_json || json,
                )?;
                if code != 0 {
                    std::process::exit(code);
                }
            }
            HookAction::Install { dry_run } => {
                let msg = hook::install_hook(root, dry_run)?;
                println!("{msg}");
            }
            HookAction::Uninstall { dry_run } => {
                let msg = hook::uninstall_hook(root, dry_run)?;
                println!("{msg}");
            }
        },
        Some(CommandLine::Prompt {
            task,
            token_budget,
            format,
            stdout,
            no_clipboard,
            lock_contract,
            subpath,
            language,
        }) => {
            let fmt = match format.to_lowercase().as_str() {
                "text" => prompt::PromptFormat::Text,
                _ => prompt::PromptFormat::Markdown,
            };
            let copy_clip = !no_clipboard && !stdout;
            if lock_contract {
                let res = prompt::prepare_task_context_scoped(
                    root,
                    &task,
                    token_budget,
                    fmt,
                    copy_clip,
                    false,
                    subpath.as_deref(),
                    language.as_deref(),
                )?;
                if force_json {
                    print_json(&res)?;
                } else {
                    if stdout || !res.clipboard_copied {
                        println!("{}", res.content);
                    }
                    if res.clipboard_copied {
                        eprintln!(
                            "✓ Locked Change Contract '{}' and copied ~{} tokens of Turn-0 context to clipboard.",
                            res.contract_id, res.estimated_tokens
                        );
                        eprintln!("  Status: {}", res.completeness_status);
                        eprintln!(
                            "  Paste directly into your AI chat box (Copilot, Cursor, Windsurf, Droid)."
                        );
                    }
                }
            } else {
                let res = prompt::generate_prompt_scoped(
                    root,
                    &task,
                    token_budget,
                    fmt,
                    copy_clip,
                    subpath.as_deref(),
                    language.as_deref(),
                )?;
                if force_json {
                    print_json(&res)?;
                } else {
                    if stdout || !res.clipboard_copied {
                        println!("{}", res.content);
                    }
                    if res.clipboard_copied {
                        eprintln!(
                            "✓ Copied ~{} tokens of structured AST context to clipboard.",
                            res.estimated_tokens
                        );
                        eprintln!("  Status: {}", res.completeness_status);
                        eprintln!(
                            "  Paste directly into your AI chat box (Cursor, Copilot, Visual Studio, ChatGPT)."
                        );
                    }
                }
            }
        }
        Some(CommandLine::Mcp { all_tools }) => {
            if all_tools {
                unsafe {
                    std::env::set_var("ENGRAM_SPECIALIST_TOOLS", "1");
                }
            }
            mcp(root)?;
        }
        Some(CommandLine::Bench { verbose, external }) => {
            if let Some(ext_path) = external {
                let results = bench::run_external_benchmark(&ext_path)?;
                if force_json {
                    print_json(results)?;
                } else {
                    print!("{}", bench::format_external_benchmark_report(&results));
                }
            } else {
                let rev = storage::revision(root);
                let results = bench::run_benchmark_suite(&rev)?;
                if force_json {
                    print_json(results)?;
                } else {
                    print!(
                        "{}",
                        bench::format_human_benchmark_report(&results, verbose)
                    );
                }
            }
        }
        Some(CommandLine::Why { target }) => {
            analyzer::ensure_fresh(root)?;
            let expl = archaeology::explain_why(root, &target)?;
            if force_json {
                print_json(expl)?;
            } else {
                print!("{}", archaeology::format_archaeology_explanation(&expl));
            }
        }
        Some(CommandLine::Doctor) => {
            let report = doctor::diagnose_memory_health(root)?;
            if force_json {
                print_json(report)?;
            } else {
                print!("{}", doctor::format_doctor_report(&report));
            }
        }
        Some(CommandLine::Gc {
            dry_run,
            candidates,
            archive,
            vacuum,
        }) => {
            let options = gc::GcOptions {
                dry_run,
                prune_candidates: candidates || (!archive && !vacuum),
                archive_superseded: archive || (!candidates && !vacuum),
                vacuum: vacuum || (!candidates && !archive),
            };
            let result = gc::execute_gc(root, &options)?;
            if force_json {
                print_json(result)?;
            } else {
                print!("{}", gc::format_gc_plan(&result));
            }
        }
        Some(CommandLine::Preflight {
            task,
            token_budget,
            forbidden,
        }) => {
            let opts = flywheel::PreflightOptions {
                task,
                token_budget,
                forbidden_boundaries: forbidden,
                planned_files: None,
            };
            let res = flywheel::preflight_task(root, &opts)?;
            if force_json {
                print_json(res)?;
            } else {
                print!("{}", flywheel::format_preflight_report(&res));
            }
        }
        Some(CommandLine::Postflight {
            contract_id,
            strict,
            staged,
            base,
            ci,
        }) => {
            let opts = flywheel::PostflightOptions {
                contract_id,
                strict,
                staged,
                base_commit: base,
                ci_mode: ci,
            };
            let res = flywheel::postflight_check(root, &opts)?;
            if force_json {
                print_json(&res)?;
            } else {
                print!("{}", flywheel::format_postflight_report(&res, ci));
            }
            if res.exit_code != 0 {
                std::process::exit(res.exit_code);
            }
        }
        Some(CommandLine::ValidateLocal {
            contract_id,
            strict,
            staged,
            test_passed,
            build_passed,
        }) => {
            let opts = flywheel::LocalPostflightOptions {
                contract_id,
                staged,
                strict,
                test_evidence: test_passed,
                build_evidence: build_passed,
            };
            let res = flywheel::validate_local_postflight(root, &opts)?;
            if force_json {
                print_json(&res)?;
            } else {
                print!("{}", flywheel::format_local_postflight_report(&res));
            }
            if res.exit_code != 0 {
                std::process::exit(res.exit_code);
            }
        }
        Some(CommandLine::Recover { contract_id }) => {
            let id = match contract_id {
                Some(id) => id,
                None => {
                    contract::get_active_contract(root)?
                        .map(|c| c.contract_id)
                        .ok_or_else(|| anyhow!("No contract ID specified and no active contract found. Usage: engram recover <contract-id>"))?
                }
            };
            let rep = recovery::recover_contract(root, &id)?;
            if force_json {
                print_json(&rep)?;
            } else {
                print!("{}", recovery::format_recovery_report(&rep));
            }
        }
        Some(CommandLine::Drift {
            module,
            decision,
            since,
            staleness_threshold,
            format,
        }) => {
            let opts = drift::DriftOptions {
                module,
                decision,
                since,
                staleness_threshold,
            };
            let rep = drift::analyze_drift(root, &opts)?;
            let is_json = force_json || format.eq_ignore_ascii_case("json");
            if is_json {
                print_json(&rep)?;
            } else {
                printer::print_drift_report(&rep);
            }
        }
        Some(CommandLine::Guard {
            action,
            policy,
            base,
            file,
            staged,
            strict,
            format,
            diagnostic,
            install_hook,
            uninstall_hook,
            dry_run,
        }) => {
            if let Some(act) = action {
                match act {
                    GuardAction::Install { dry_run: dr } => {
                        let msg = ci_guard::install_guard_hook(root, dr || dry_run)?;
                        println!("{msg}");
                        return Ok(());
                    }
                    GuardAction::Uninstall { dry_run: dr } => {
                        let msg = ci_guard::uninstall_guard_hook(root, dr || dry_run)?;
                        println!("{msg}");
                        return Ok(());
                    }
                    GuardAction::Check {
                        policy: p,
                        base: b,
                        file: f,
                        staged: s,
                        strict: st,
                        format: fmt,
                        diagnostic: diag,
                    } => {
                        let opts = ci_guard::GuardOptions {
                            policy_path: p.or(policy),
                            base_commit: b.or(base),
                            contract_file: f.or(file),
                            staged: s || staged,
                            strict: st || strict,
                            enforce_contract: false,
                            diagnostic: diag || diagnostic,
                        };
                        let res = ci_guard::run_guard(root, &opts);
                        let is_json = force_json
                            || fmt.eq_ignore_ascii_case("json")
                            || format.eq_ignore_ascii_case("json");
                        if is_json {
                            print_json(&res)?;
                        } else {
                            print!("{}", ci_guard::format_guard_terminal(&res, opts.diagnostic));
                        }
                        if res.exit_code != 0 {
                            std::process::exit(res.exit_code);
                        }
                        return Ok(());
                    }
                }
            }

            if install_hook {
                let msg = ci_guard::install_guard_hook(root, dry_run)?;
                println!("{msg}");
                return Ok(());
            }
            if uninstall_hook {
                let msg = ci_guard::uninstall_guard_hook(root, dry_run)?;
                println!("{msg}");
                return Ok(());
            }

            let opts = ci_guard::GuardOptions {
                policy_path: policy,
                base_commit: base,
                contract_file: file,
                staged,
                strict,
                enforce_contract: false,
                diagnostic,
            };

            let res = ci_guard::run_guard(root, &opts);
            let is_json = force_json || format.eq_ignore_ascii_case("json");

            if is_json {
                print_json(&res)?;
            } else {
                print!("{}", ci_guard::format_guard_terminal(&res, diagnostic));
            }

            if res.exit_code != 0 {
                std::process::exit(res.exit_code);
            }
        }
        Some(CommandLine::Graph { action }) => match action {
            GraphAction::Status => {
                let status = knowledge_graph::sync_knowledge_graph(root, false)?;
                if force_json {
                    print_json(&status)?;
                } else {
                    println!("Engram Micro-Knowledge Graph Status:");
                    println!("  State: {:?}", status.state);
                    println!("  Schema Version: {}", status.schema_version);
                    println!("  Total Nodes: {}", status.node_count);
                    println!("  Total Edges: {}", status.edge_count);
                    println!("  Indexed Files: {}", status.indexed_files_count);
                    if status.failed_files_count > 0 {
                        println!("  Failed Files: {}", status.failed_files_count);
                    }
                    if status.unsupported_files_count > 0 {
                        println!("  Unsupported Files: {}", status.unsupported_files_count);
                    }
                    if let Some(ref err) = status.last_error {
                        println!("  Last Error: {}", err);
                    }
                    println!(
                        "  Last Indexed Commit: {}",
                        status
                            .last_indexed_commit
                            .unwrap_or_else(|| "none".to_string())
                    );
                }
            }
            GraphAction::Query {
                target,
                file,
                depth,
                limit,
            } => {
                let conn = knowledge_graph::open_graph_db(root)?;
                let index = knowledge_graph::KnowledgeGraphIndex::load_from_db(&conn)?;
                let res = index.resolve_node_ids_scoped(&target, file.as_deref());
                let edges = index.neighborhood_with_scope(&target, file.as_deref(), depth, limit);
                if force_json {
                    if !res.ambiguous_candidates.is_empty() {
                        let payload = serde_json::json!({
                            "target": target,
                            "file": file,
                            "ambiguous": true,
                            "ambiguous_candidates": res.ambiguous_candidates,
                            "edges": edges,
                            "message": format!(
                                "Ambiguous target '{}': refine with --file or path::Symbol",
                                target
                            ),
                        });
                        print_json(&payload)?;
                    } else {
                        print_json(&edges)?;
                    }
                } else {
                    println!(
                        "Neighborhood for '{}' (depth {}, limit {}):",
                        target, depth, limit
                    );
                    if !res.ambiguous_candidates.is_empty() {
                        println!(
                            "  Target '{}' is ambiguous across multiple modules. Specify --file or path::Symbol:",
                            target
                        );
                        for cand in &res.ambiguous_candidates {
                            println!("    - {cand}");
                        }
                    } else if edges.is_empty() {
                        println!("  No connected edges found.");
                    } else {
                        for e in &edges {
                            println!(
                                "  {} --[{}]--> {} (conf: {:.2}, tier: {:?})",
                                e.source_id,
                                e.category.as_str(),
                                e.target_id,
                                e.provenance.confidence,
                                e.provenance.classification
                            );
                        }
                    }
                }
            }
            GraphAction::Impact {
                target,
                file,
                depth,
            } => {
                let conn = knowledge_graph::open_graph_db(root)?;
                let index = knowledge_graph::KnowledgeGraphIndex::load_from_db(&conn)?;
                let report = index.impact_with_scope(&target, file.as_deref(), depth);
                if force_json {
                    print_json(&report)?;
                } else {
                    println!(
                        "Change Impact Analysis for '{}' (depth {}):",
                        report.target, depth
                    );
                    if report.ambiguous {
                        println!(
                            "  Target '{}' is ambiguous across modules. Specify --file or path::Symbol:",
                            report.target
                        );
                        for cand in &report.ambiguous_candidates {
                            println!("    - {cand}");
                        }
                    }
                    println!("  Affected Files ({}):", report.affected_files.len());
                    for f in &report.affected_files {
                        println!("    - {f}");
                    }
                    println!("  Affected Symbols ({}):", report.affected_symbols.len());
                    for s in &report.affected_symbols {
                        println!("    - {s}");
                    }
                    if !report.exercised_tests.is_empty() {
                        println!("  Exercised Tests ({}):", report.exercised_tests.len());
                        for t in &report.exercised_tests {
                            println!("    - {t}");
                        }
                    }
                    if !report.indirect_tests.is_empty() {
                        println!("  Indirect Tests ({}):", report.indirect_tests.len());
                        for t in &report.indirect_tests {
                            println!("    - {t}");
                        }
                    }
                    if !report.shared_integration_tests.is_empty() {
                        println!(
                            "  Shared Integration Tests ({}):",
                            report.shared_integration_tests.len()
                        );
                        for t in &report.shared_integration_tests {
                            println!("    - {t}");
                        }
                    }
                    if !report.governing_contracts.is_empty() {
                        println!(
                            "  Governing Contracts ({}):",
                            report.governing_contracts.len()
                        );
                        for c in &report.governing_contracts {
                            println!("    - {c}");
                        }
                    }
                }
            }
            GraphAction::CallPath {
                source,
                target,
                max_depth,
            } => {
                let conn = knowledge_graph::open_graph_db(root)?;
                let index = knowledge_graph::KnowledgeGraphIndex::load_from_db(&conn)?;
                let path_opt = index.call_path(&source, &target, max_depth);
                if force_json {
                    print_json(&path_opt)?;
                } else {
                    match path_opt {
                        Some(path) => {
                            println!(
                                "Call Path ({} hops):\n  {}",
                                path.len() - 1,
                                path.join(" -> ")
                            );
                        }
                        None => {
                            println!(
                                "No call path found between '{}' and '{}' within {} hops.",
                                source, target, max_depth
                            );
                        }
                    }
                }
            }
            GraphAction::Trace {
                query,
                kind,
                scope,
                max_depth,
                max_paths,
                confidence,
            } => {
                let req = feature_trace::TraceRequest {
                    query,
                    entry_point_kind: kind,
                    scope,
                    max_depth: Some(max_depth),
                    max_paths: Some(max_paths),
                    confidence_threshold: confidence,
                    include_unresolved: Some(true),
                    max_bytes: None,
                };
                let trace = feature_trace::trace_feature(root, &req)?;
                if force_json {
                    print_json(&trace)?;
                } else {
                    println!("Feature Trace: '{}'", trace.query);
                    println!(
                        "  Repository: {} (commit: {})",
                        trace.repository_id, trace.snapshot_id
                    );
                    println!("  State: {}", trace.graph_lifecycle_state);
                    println!("  Paths Discovered: {}", trace.paths.len());
                    for path in &trace.paths {
                        println!(
                            "\n  Path {}: (complete: {})",
                            path.path_id, path.is_complete
                        );
                        for (i, hop) in path.hops.iter().enumerate() {
                            let rel = hop.relationship_from_previous.as_deref().unwrap_or("ENTRY");
                            println!(
                                "    [{}] {} (kind: {}, conf: {:?})",
                                i, hop.display_name, hop.node_kind, hop.confidence
                            );
                            println!("        path: {}:{}", hop.source_path, hop.start_line);
                            println!("        rel:  {}", rel);
                        }
                    }
                    if !trace.unresolved_links.is_empty() {
                        println!(
                            "\n  Unresolved Transitions ({}):",
                            trace.unresolved_links.len()
                        );
                        for u in &trace.unresolved_links {
                            println!(
                                "    - [{}] {}:{} -> {} ({})",
                                u.link_type, u.source_path, u.source_line, u.target_hint, u.reason
                            );
                        }
                    }
                    if !trace.diagnostics.is_empty() {
                        println!("\n  Diagnostics:");
                        for d in &trace.diagnostics {
                            println!("    - {}", d);
                        }
                    }
                }
            }
            GraphAction::Subsystems => {
                let conn = knowledge_graph::open_graph_db(root)?;
                let index = knowledge_graph::KnowledgeGraphIndex::load_from_db(&conn)?;
                let subs = index.subsystems();
                if force_json {
                    print_json(&subs)?;
                } else {
                    println!("Repository Subsystems ({} modules):", subs.len());
                    for s in &subs {
                        println!(
                            "  - {} ({} files, {} symbols, {} external deps, {} tests)",
                            s.module_name,
                            s.file_count,
                            s.symbol_count,
                            s.external_dependencies_count,
                            s.test_count
                        );
                    }
                }
            }
            GraphAction::Dependencies { target, depth } => {
                let status = knowledge_graph::sync_knowledge_graph(root, false)?;
                let conn = knowledge_graph::open_graph_db(root)?;
                let index = knowledge_graph::KnowledgeGraphIndex::load_from_db(&conn)?;
                let edges = index.dependencies(&target, depth, false);
                if force_json {
                    print_json(json!({
                        "target": target,
                        "depth": depth,
                        "graph_state": status.state.as_str(),
                        "schema_version": status.schema_version,
                        "dependencies": edges
                    }))?;
                } else {
                    println!(
                        "Dependencies for '{}' (depth {}, graph state {:?}):",
                        target, depth, status.state
                    );
                    if edges.is_empty() {
                        println!("  No outgoing dependencies found.");
                    } else {
                        for e in &edges {
                            println!(
                                "  {} --[{} | {} | {}]--> {} (conf: {:.2})",
                                e.source_id,
                                e.category.as_str(),
                                e.provenance.resolution_status.as_str(),
                                e.provenance.classification.as_str(),
                                e.target_id,
                                e.provenance.confidence
                            );
                        }
                    }
                }
            }
            GraphAction::ReverseDependencies { target, depth } => {
                let status = knowledge_graph::sync_knowledge_graph(root, false)?;
                let conn = knowledge_graph::open_graph_db(root)?;
                let index = knowledge_graph::KnowledgeGraphIndex::load_from_db(&conn)?;
                let edges = index.reverse_dependencies(&target, depth);
                if force_json {
                    print_json(json!({
                        "target": target,
                        "depth": depth,
                        "graph_state": status.state.as_str(),
                        "schema_version": status.schema_version,
                        "reverse_dependencies": edges
                    }))?;
                } else {
                    println!(
                        "Reverse dependencies for '{}' (depth {}, graph state {:?}):",
                        target, depth, status.state
                    );
                    if edges.is_empty() {
                        println!("  No reverse dependencies found.");
                    } else {
                        for e in &edges {
                            println!(
                                "  {} --[{} | {} | {}]--> {} (conf: {:.2})",
                                e.source_id,
                                e.category.as_str(),
                                e.provenance.resolution_status.as_str(),
                                e.provenance.classification.as_str(),
                                e.target_id,
                                e.provenance.confidence
                            );
                        }
                    }
                }
            }
            GraphAction::Explain { target, depth } => {
                let status = knowledge_graph::sync_knowledge_graph(root, false)?;
                let conn = knowledge_graph::open_graph_db(root)?;
                let index = knowledge_graph::KnowledgeGraphIndex::load_from_db(&conn)?;
                let mut explanation = index.explain_target(&target, depth);
                if let Some(obj) = explanation.as_object_mut() {
                    obj.insert(
                        "graph_status".to_string(),
                        serde_json::to_value(&status).unwrap_or(Value::Null),
                    );
                }
                if force_json {
                    print_json(&explanation)?;
                } else {
                    println!(
                        "Knowledge Graph Explanation for '{}' (state: {:?}):",
                        target, status.state
                    );
                    println!("{}", serde_json::to_string_pretty(&explanation)?);
                }
            }
            GraphAction::Reindex => {
                let status = knowledge_graph::sync_knowledge_graph(root, true)?;
                println!(
                    "✓ Full Knowledge Graph Reindex Complete: {} nodes, {} edges across {} files.",
                    status.node_count, status.edge_count, status.indexed_files_count
                );
            }
        },
        Some(CommandLine::Stats { action, since }) => match action {
            None => {
                let out_fmt = resolve_insights_stdout_format(cli.json, cli.format.as_deref())?;
                let report = insights::build_stats_summary(root, since.as_deref())?;
                if out_fmt == InsightsStdoutFormat::Json {
                    print_json(&report)?;
                } else {
                    print!("{}", insights::format_stats_summary(&report));
                }
            }
            Some(StatsAction::Session {
                session_id,
                list,
                status,
                since: ses_since,
                offset,
                limit,
            }) => {
                let out_fmt = resolve_insights_stdout_format(cli.json, cli.format.as_deref())?;
                if since.is_some() && ses_since.is_some() && since != ses_since {
                    return Err(anyhow!(
                        "Conflicting arguments: global --since and subcommand --since differ"
                    ));
                }
                let effective_since = ses_since.as_deref().or(since.as_deref());
                if list {
                    if session_id.is_some() {
                        return Err(anyhow!(
                            "Conflicting arguments: do not pass <SESSION_ID> when using --list"
                        ));
                    }
                    let report = insights::list_sessions(
                        root,
                        status.as_deref(),
                        effective_since,
                        offset,
                        limit,
                    )?;
                    if out_fmt == InsightsStdoutFormat::Json {
                        print_json(&report)?;
                    } else {
                        println!(
                            "Sessions ({} matching, offset={}, limit={}):",
                            report.total_matching, report.offset, report.limit
                        );
                        for s in &report.sessions {
                            println!(
                                "  {} | {} | {} | started={} | dropped={}{}",
                                s.session_id,
                                s.runtime_id,
                                s.status,
                                s.started_at,
                                s.dropped_events_count,
                                s.incomplete_reason
                                    .as_deref()
                                    .map(|r| format!(" ({r})"))
                                    .unwrap_or_default()
                            );
                        }
                    }
                } else {
                    if status.is_some() || offset != 0 || effective_since.is_some() {
                        return Err(anyhow!(
                            "Flags --status, --offset, and --since are only supported with --list"
                        ));
                    }
                    let report = insights::session_detail(root, session_id.as_deref(), limit)?;
                    if out_fmt == InsightsStdoutFormat::Json {
                        print_json(&report)?;
                    } else {
                        print!("{}", insights::format_session_detail(&report));
                    }
                }
            }
            Some(StatsAction::Compare {
                control_or_pair,
                treatment,
                pair_file,
            }) => {
                let out_fmt = resolve_insights_stdout_format(cli.json, cli.format.as_deref())?;
                if since.is_some() {
                    return Err(anyhow!(
                        "Flag --since is not supported for `engram stats compare`"
                    ));
                }
                if pair_file.is_some() && (control_or_pair.is_some() || treatment.is_some()) {
                    return Err(anyhow!(
                        "Conflicting arguments: do not pass positional session/pair IDs with --pair-file"
                    ));
                }
                let report = if let Some(pf) = pair_file {
                    insights::compare_pair_file(&pf)?
                } else if let Some(ctrl) = control_or_pair {
                    insights::compare_persisted_sessions(root, &ctrl, treatment.as_deref())?
                } else {
                    return Err(anyhow!(
                        "Provide either `--pair-file <PATH>`, `<PAIR_ID>`, or `<CONTROL_SESSION_ID> <TREATMENT_SESSION_ID>`"
                    ));
                };
                if out_fmt == InsightsStdoutFormat::Json {
                    print_json(&report)?;
                } else {
                    print!("{}", insights::format_compare_report(&report));
                }
            }
            Some(StatsAction::Explain { metric }) => {
                let out_fmt = resolve_insights_stdout_format(cli.json, cli.format.as_deref())?;
                if since.is_some() {
                    return Err(anyhow!(
                        "Flag --since is not supported for `engram stats explain`"
                    ));
                }
                let report = insights::explain_metrics(metric.as_deref())?;
                if out_fmt == InsightsStdoutFormat::Json {
                    print_json(&report)?;
                } else {
                    print!("{}", insights::format_explain_report(&report));
                }
            }
            Some(StatsAction::Agent {
                session,
                since: ag_since,
            }) => {
                let out_fmt = resolve_insights_stdout_format(cli.json, cli.format.as_deref())?;
                if since.is_some() && ag_since.is_some() && since != ag_since {
                    return Err(anyhow!(
                        "Conflicting arguments: global --since and subcommand --since differ"
                    ));
                }
                let effective_since = ag_since.as_deref().or(since.as_deref());
                let report =
                    insights::build_agent_stats_report(root, session.as_deref(), effective_since)?;
                if out_fmt == InsightsStdoutFormat::Json {
                    print_json(&report)?;
                } else {
                    print!("{}", insights::format_agent_stats_report(&report));
                }
            }
            Some(StatsAction::Efficiency {
                session,
                since: ef_since,
                baseline_session,
                pair_file,
            }) => {
                let out_fmt = resolve_insights_stdout_format(cli.json, cli.format.as_deref())?;
                if since.is_some() && ef_since.is_some() && since != ef_since {
                    return Err(anyhow!(
                        "Conflicting arguments: global --since and subcommand --since differ"
                    ));
                }
                let effective_since = ef_since.as_deref().or(since.as_deref());
                let report = insights::build_efficiency_report(
                    root,
                    session.as_deref(),
                    effective_since,
                    baseline_session.as_deref(),
                    pair_file.as_deref(),
                )?;
                if out_fmt == InsightsStdoutFormat::Json {
                    print_json(&report)?;
                } else {
                    print!("{}", insights::format_efficiency_report(&report));
                }
            }
            Some(StatsAction::Export {
                output,
                force,
                agent,
                session,
                status,
                since: exp_since,
                offset,
                limit,
            }) => {
                if since.is_some() && exp_since.is_some() && since != exp_since {
                    return Err(anyhow!(
                        "Conflicting arguments: global --since and subcommand --since differ"
                    ));
                }
                let effective_since = exp_since.as_deref().or(since.as_deref());
                // For `stats export`, `--format` strictly selects the FILE format (`json` or `csv`);
                // `--json` strictly selects stdout format (consistent across both file formats).
                let export_format = cli.format.as_deref().unwrap_or("json");
                let res = if agent {
                    if !export_format.eq_ignore_ascii_case("csv") {
                        return Err(anyhow!(
                            "Flag --agent on `stats export` currently applies to `--format csv` (JSON export already embeds `agent_events` automatically)"
                        ));
                    }
                    insights::export_agent_events_csv_filtered(
                        root,
                        &output,
                        force,
                        session.as_deref(),
                        status.as_deref(),
                        effective_since,
                        offset,
                        limit,
                    )?
                } else {
                    insights::export_stats_filtered(
                        root,
                        export_format,
                        &output,
                        force,
                        session.as_deref(),
                        status.as_deref(),
                        effective_since,
                        offset,
                        limit,
                    )?
                };
                if cli.json {
                    print_json(&res)?;
                } else if agent {
                    println!(
                        "Exported agent events across {} session(s) as {} to {} ({} bytes, schema v{}).",
                        res.sessions_exported,
                        res.format,
                        res.output_path,
                        res.bytes_written,
                        res.schema_version
                    );
                } else {
                    println!(
                        "Exported {} session(s) as {} to {} ({} bytes, schema v{}).",
                        res.sessions_exported,
                        res.format,
                        res.output_path,
                        res.bytes_written,
                        res.schema_version
                    );
                }
            }
        },
        Some(CommandLine::Insights { action }) => {
            let out_fmt = resolve_insights_stdout_format(cli.json, cli.format.as_deref())?;
            match action {
                InsightsAction::Enable { retention_days } => {
                    let status = insights::set_insights_enabled(root, true, retention_days)?;
                    if out_fmt == InsightsStdoutFormat::Json {
                        print_json(&status)?;
                    } else {
                        println!(
                            "Efficiency Insights enabled (retention={} days, source={}).",
                            status.retention_days, status.config_source
                        );
                        if !status.tracking_enabled {
                            if status.config_source == "env_kill_switch" {
                                println!(
                                    "Note: tracking remains overridden OFF by ENGRAM_INSIGHTS kill switch."
                                );
                            } else {
                                println!(
                                    "Note: tracking remains OFF (source: {}).",
                                    status.config_source
                                );
                            }
                        }
                    }
                }
                InsightsAction::Disable => {
                    let status = insights::set_insights_enabled(root, false, None)?;
                    if out_fmt == InsightsStdoutFormat::Json {
                        print_json(&status)?;
                    } else {
                        println!(
                            "Efficiency Insights disabled (existing historical data in .engram/insights.db preserved)."
                        );
                    }
                }
                InsightsAction::Status => {
                    let status = insights::insights_status(root);
                    if out_fmt == InsightsStdoutFormat::Json {
                        print_json(&status)?;
                    } else {
                        println!(
                            "Tracking:   {} (source: {})",
                            if status.tracking_enabled {
                                "ENABLED"
                            } else {
                                "DISABLED"
                            },
                            status.config_source
                        );
                        println!("Retention:  {} days", status.retention_days);
                        println!(
                            "Database:   {} ({})",
                            status.database_relative_path,
                            if status.database_available {
                                format!("{} bytes", status.database_size_bytes.unwrap_or(0))
                            } else {
                                "absent".to_string()
                            }
                        );
                        if let Some(ref d) = status.config_diagnostic {
                            println!("Diagnostic: {d}");
                        }
                        if let Some(ref d) = status.database_diagnostic {
                            println!("DB Error:   {d}");
                        }
                        if let Some(ref h) = status.enable_hint {
                            println!("Hint:       {h}");
                        }
                    }
                }
                InsightsAction::Adapters => {
                    let report = insights::list_adapters(root, None)?;
                    if out_fmt == InsightsStdoutFormat::Json {
                        print_json(&report)?;
                    } else {
                        print!("{}", insights::format_adapters_list(&report));
                    }
                }
                InsightsAction::Adapter {
                    action: adapter_act,
                } => match adapter_act {
                    AdapterAction::Status { adapter } => {
                        let report = insights::list_adapters(root, adapter.as_deref())?;
                        if out_fmt == InsightsStdoutFormat::Json {
                            print_json(&report)?;
                        } else {
                            print!("{}", insights::format_adapter_status(&report));
                        }
                    }
                    AdapterAction::Enable { adapter } => {
                        let entry = insights::set_adapter_enabled(root, &adapter, true)?;
                        if out_fmt == InsightsStdoutFormat::Json {
                            print_json(&entry)?;
                        } else {
                            println!(
                                "Adapter '{}' opted in (effective_enabled={}, health={}).",
                                entry.descriptor.adapter_id, entry.effective_enabled, entry.health
                            );
                            if !entry.global_tracking_enabled {
                                println!(
                                    "Note: global insights tracking is currently disabled; run `engram insights enable` before ingesting."
                                );
                            }
                        }
                    }
                    AdapterAction::Disable { adapter } => {
                        let entry = insights::set_adapter_enabled(root, &adapter, false)?;
                        if out_fmt == InsightsStdoutFormat::Json {
                            print_json(&entry)?;
                        } else {
                            println!(
                                "Adapter '{}' disabled (historical events preserved).",
                                entry.descriptor.adapter_id
                            );
                        }
                    }
                    AdapterAction::Ingest { adapter, input } => {
                        let rep = insights::ingest_agent_events_file(root, &adapter, &input)?;
                        if out_fmt == InsightsStdoutFormat::Json {
                            print_json(&rep)?;
                        } else {
                            println!(
                                "Ingested '{}' stream: lines={} accepted={} duplicates={} ignored={} rejected={}.",
                                rep.adapter_id,
                                rep.lines_read,
                                rep.accepted_events,
                                rep.duplicate_events,
                                rep.ignored_lines,
                                rep.rejected_lines
                            );
                            for e in &rep.errors {
                                println!("  rejected: {e}");
                            }
                        }
                        if rep.rejected_lines > 0 {
                            return Err(anyhow!(
                                "Adapter ingest rejected {} invalid/untrusted line(s)",
                                rep.rejected_lines
                            ));
                        }
                    }
                    AdapterAction::Purge { confirm } => {
                        let rep = insights::purge_agent_telemetry_confirmed(root, confirm)?;
                        if out_fmt == InsightsStdoutFormat::Json {
                            print_json(&rep)?;
                        } else {
                            println!(
                                "Removed {} agent event(s) and {} ingest run record(s); core insights history preserved.",
                                rep.deleted_events, rep.deleted_ingest_runs
                            );
                        }
                    }
                },
                InsightsAction::Purge { confirm } => {
                    let rep = insights::purge_insights_confirmed(root, confirm)?;
                    if out_fmt == InsightsStdoutFormat::Json {
                        print_json(&rep)?;
                    } else if rep.removed_files.is_empty() {
                        println!("No insights database files found to remove.");
                    } else {
                        println!("Removed: {}", rep.removed_files.join(", "));
                    }
                }
            }
        }
    }
    Ok(())
}

fn main() {
    // Windows PE default main thread stack is 1MB, which can overflow in debug mode
    // when evaluating Clap's deep subcommand parser tree. Run with an 8MB stack.
    const STACK_SIZE: usize = 8 * 1024 * 1024;
    let run_res = std::thread::Builder::new()
        .name("engram-main".into())
        .stack_size(STACK_SIZE)
        .spawn(run)
        .expect("Failed to spawn main thread with custom stack")
        .join();

    match run_res {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            eprintln!("engram: {e:#}");
            std::process::exit(1);
        }
        Err(panic) => {
            std::panic::resume_unwind(panic);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use analyzer::{estimate_tokens, language, matches_pattern, parse_file, redact, tokens};
    use model::{Evidence, EvidenceTier, analysis_key};

    #[test]
    fn test_secret_redaction() {
        let input =
            "export API_KEY='sk-1234567890abcdef1234567890' and password='mysecretpassword'";
        let redacted = redact(input);
        assert!(!redacted.contains("sk-1234567890abcdef1234567890"));
        assert!(!redacted.contains("mysecretpassword"));
        assert!(redacted.contains("[REDACTED]"));
    }

    #[test]
    fn test_analysis_key_composition() {
        let key1 = analysis_key(
            "hash_a",
            env!("CARGO_PKG_VERSION"),
            "ts-0.25",
            "python",
            "cfg_1",
        );
        let key2 = analysis_key(
            "hash_a",
            env!("CARGO_PKG_VERSION"),
            "ts-0.25",
            "python",
            "cfg_1",
        );
        let key3 = analysis_key(
            "hash_b",
            env!("CARGO_PKG_VERSION"),
            "ts-0.25",
            "python",
            "cfg_1",
        );
        assert_eq!(key1, key2);
        assert_ne!(key1, key3);
    }

    #[test]
    fn test_evidence_decay_and_precedence() {
        let ev = Evidence {
            evidence_id: "ev_1".into(),
            target_id: "ent_1".into(),
            target_type: "SYMBOL".into(),
            tier: EvidenceTier::Historical,
            confidence: 1.0,
            source_type: "COMMIT_DELTA".into(),
            source_path: None,
            source_line: None,
            recorded_at: chrono::Utc::now(),
            decay_half_life_commits: Some(200),
            verification_status: "ACTIVE".into(),
            details: std::collections::BTreeMap::new(),
        };
        assert!((ev.effective_confidence(0) - 1.0).abs() < 1e-6);
        assert!((ev.effective_confidence(200) - 0.5).abs() < 1e-6);
        assert!((ev.effective_confidence(400) - 0.25).abs() < 1e-6);
        assert!(EvidenceTier::Explicit.precedence() > EvidenceTier::Verified.precedence());
        assert!(EvidenceTier::Verified.precedence() > EvidenceTier::Extracted.precedence());
        assert!(EvidenceTier::Extracted.precedence() > EvidenceTier::Historical.precedence());
        assert!(EvidenceTier::Historical.precedence() > EvidenceTier::Inferred.precedence());
        assert!(EvidenceTier::Inferred.precedence() > EvidenceTier::Provisional.precedence());
    }

    #[test]
    fn test_tokenization_and_estimation() {
        let s = "function calculateOrderTotal(subtotal: number, taxRate: number) { return subtotal * (1 + taxRate); }";
        let tok = tokens(s);
        assert!(tok.contains(&"calculateordertotal".to_string()));
        assert!(tok.contains(&"subtotal".to_string()));
        let est = estimate_tokens(s);
        assert!(est > 10 && est < 50);
    }

    #[test]
    fn test_language_detection() {
        assert_eq!(language(Path::new("app.ts")), Some("typescript"));
        assert_eq!(language(Path::new("app.tsx")), Some("typescript"));
        assert_eq!(language(Path::new("script.js")), Some("javascript"));
        assert_eq!(language(Path::new("module.py")), Some("python"));
        assert_eq!(language(Path::new("Program.cs")), Some("csharp"));
        assert_eq!(language(Path::new("main.go")), Some("go"));
        assert_eq!(language(Path::new("unknown.xyz")), None);
    }

    #[test]
    fn test_matches_pattern() {
        assert!(matches_pattern("src/main.ts", "*.ts"));
        assert!(matches_pattern("src/app/core.ts", "src/**"));
        assert!(matches_pattern(".env.local", ".env.*"));
        assert!(!matches_pattern("src/main.ts", "*.js"));
    }

    #[test]
    fn test_tree_sitter_python_extraction() {
        let code = b"class OrderProcessor:\n    def process_order(self, order_id):\n        pass\n";
        let (record, symbols, _) = parse_file(Path::new("."), "order.py", code, "rev1").unwrap();
        assert_eq!(record.language, "python");
        assert!(
            symbols
                .iter()
                .any(|s| s.name == "OrderProcessor" && s.kind == "CLASS")
        );
        assert!(
            symbols
                .iter()
                .any(|s| s.name == "process_order" && s.kind == "FUNCTION")
        );
    }

    #[test]
    fn test_tree_sitter_typescript_extraction() {
        let code = b"export interface IOrder { id: string; }\nexport class OrderService implements IOrder {\n  getOrder(id: string) { return id; }\n}\n";
        let (record, symbols, _) = parse_file(Path::new("."), "order.ts", code, "rev1").unwrap();
        assert_eq!(record.language, "typescript");
        assert!(
            symbols
                .iter()
                .any(|s| s.name == "IOrder" && s.kind == "INTERFACE")
        );
        assert!(
            symbols
                .iter()
                .any(|s| s.name == "OrderService" && s.kind == "CLASS")
        );
        assert!(
            symbols
                .iter()
                .any(|s| s.name == "getOrder" && s.kind == "METHOD")
        );
    }

    #[test]
    fn test_tree_sitter_csharp_extraction() {
        let code = b"namespace Shop {\n    public class CartService {\n        public void Checkout() {}\n    }\n}\n";
        let (record, symbols, _) =
            parse_file(Path::new("."), "CartService.cs", code, "rev1").unwrap();
        assert_eq!(record.language, "csharp");
        assert!(
            symbols
                .iter()
                .any(|s| s.name == "CartService" && s.kind == "CLASS")
        );
        assert!(
            symbols
                .iter()
                .any(|s| s.name == "Checkout" && s.kind == "METHOD")
        );
    }

    #[test]
    fn test_tree_sitter_rust_extraction() {
        let code = b"pub struct OrderService;\nimpl OrderService {\n    pub fn process_order(&self) {}\n}\npub trait OrderRepository {}\n";
        let (record, symbols, _) = parse_file(Path::new("."), "order.rs", code, "rev1").unwrap();
        assert_eq!(record.language, "rust");
        assert!(
            symbols
                .iter()
                .any(|s| s.name == "OrderService" && s.kind == "STRUCT")
        );
        assert!(
            symbols
                .iter()
                .any(|s| s.name == "process_order" && s.kind == "FUNCTION")
        );
        assert!(
            symbols
                .iter()
                .any(|s| s.name == "OrderRepository" && s.kind == "TRAIT")
        );
    }

    #[test]
    fn test_tree_sitter_go_extraction() {
        let code = b"package orders\n\ntype OrderService struct {}\n\nfunc (s *OrderService) ExportCSV() error { return nil }\n\ntype Exporter interface {\n    Export() error\n}\n";
        let (record, symbols, _) = parse_file(Path::new("."), "order.go", code, "rev1").unwrap();
        assert_eq!(record.language, "go");
        assert!(
            symbols
                .iter()
                .any(|s| s.name == "OrderService" && s.kind == "STRUCT")
        );
        assert!(
            symbols
                .iter()
                .any(|s| s.name == "OrderService.ExportCSV" && s.kind == "METHOD")
        );
        assert!(
            symbols
                .iter()
                .any(|s| s.name == "Exporter" && s.kind == "INTERFACE")
        );
        assert!(
            symbols
                .iter()
                .any(|s| s.name == "orders" && s.kind == "MODULE")
        );
    }
}
