//! Privacy enforcement and metadata allowlisting for Efficiency Insights (Phase 2).
//!
//! Default storage excludes prompts, model completions, source code, absolute file paths,
//! API keys, credentials, sensitive headers, personal information, and raw provider payloads.

use regex::Regex;
use serde_json::{Map, Value};
use std::sync::OnceLock;

/// Strict allowlist of non-sensitive span metadata keys permitted in SQLite persistence.
pub const METADATA_ALLOWLIST: &[&str] = &[
    "token_budget",
    "budget_status",
    "included_files_count",
    "omitted_files_count",
    "changed_files_count",
    "findings_count",
    "blocked",
    "exit_code",
    "cache_hit",
    "language_filter",
    "subpath_filter_hash",
    "guard_status",
    "tool_error_kind",
    "retry_reason",
    "incremental_fallback",
    "reparsed_files_count",
    "deleted_files_count",
    "renamed_files_count",
    "unchanged_files_count",
    "tier2_relinked_files",
];

fn secret_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)(sk-[a-z0-9_\-]{8,}|ghp_[a-z0-9]{12,}|github_pat_[a-z0-9_]{16,}|akia[0-9a-z]{12,}|aiza[0-9a-z_\-]{20,}|xox[baprs]-[0-9a-z\-]{10,}|eyj[a-z0-9_\-]{10,}\.[a-z0-9_\-]{10,}\.[a-z0-9_\-]{10,}|bearer\s+\S+|x-api-key\s*[:=]\s*\S+|authorization\s*[:=]\s*\S+|password\s*[:=]\s*\S+)",
        )
        .expect("valid secret redaction regex")
    })
}

fn abs_path_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // Handles POSIX roots, UNC paths (`\\server\share`), and Windows drive paths with spaces.
        Regex::new(
            r"(?:\\\\\?\\[A-Za-z]:[\\/][^,;\x22'\r\n]*|\\\\[A-Za-z0-9._\-]+[\\/][^,;\x22'\r\n]*|[A-Za-z]:[\\/][^,;\x22'\r\n]*|/(?:Users|home|var|etc|tmp|opt|usr|root|mnt|proc|Library|Applications|Volumes)/[^\s,;'\x22]*)",
        )
        .expect("valid absolute path redaction regex")
    })
}

/// Redact credentials and absolute filesystem paths from short diagnostic strings.
pub fn redact_diagnostic(input: &str) -> String {
    let step1 = secret_regex().replace_all(input, "[REDACTED_SECRET]");
    let step2 = abs_path_regex().replace_all(&step1, "[REDACTED_PATH]");
    step2.chars().take(512).collect()
}

/// Return true if a metadata string value looks safe (no secret or absolute path patterns).
fn is_safe_string_value(val: &str) -> bool {
    val.len() <= 128 && !secret_regex().is_match(val) && !abs_path_regex().is_match(val)
}

/// Filter a JSON metadata object strictly down to approved non-sensitive keys and scalar values.
///
/// Any unapproved key, nested object/array, oversized string, credential pattern, or
/// absolute path is dropped silently before persistence.
pub fn sanitize_span_metadata(raw: &Value) -> Option<String> {
    let obj = raw.as_object()?;
    let mut clean = Map::new();
    for (k, v) in obj {
        if !METADATA_ALLOWLIST.contains(&k.as_str()) {
            continue;
        }
        match v {
            Value::Bool(b) => {
                clean.insert(k.clone(), Value::Bool(*b));
            }
            Value::Number(n) => {
                clean.insert(k.clone(), Value::Number(n.clone()));
            }
            Value::String(s) if is_safe_string_value(s) => {
                clean.insert(k.clone(), Value::String(s.clone()));
            }
            _ => {}
        }
    }
    if clean.is_empty() {
        None
    } else {
        serde_json::to_string(&Value::Object(clean)).ok()
    }
}

/// Compute a privacy-preserving short SHA-256 tag for a repository path or subpath filter.
pub fn hash_identifier(value: &str) -> String {
    crate::storage::hash(value.as_bytes())[..24].to_string()
}
