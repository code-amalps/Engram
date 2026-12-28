//! Canonical agent telemetry schema (Phase 4B), evidence provenance, adapter registry,
//! and strict local JSONL adapters (Phase 4C).
//!
//! # Guarantees
//! - Measure only what the host exposes; missing fields remain `None`, never `0`.
//! - Zero prompt, completion, source-code, env-var, header, or API-key storage.
//! - Canonical wire schema uses `#[serde(deny_unknown_fields)]`.
//! - `ClaudeCodeAdapter` discards `text`, `thinking`, `tool_use.input`, and `tool_result.content`
//!   immediately in memory without persisting them.
//! - `total_cost_usd` from CLI output is treated strictly as a `RUNTIME_MEASURED` estimate
//!   (`cost_is_estimate = true`), never as authoritative invoice-verified billing.
//! - Bounded line reading (`MAX_AGENT_EVENT_BYTES`) prevents OOM on oversized lines.

use crate::insights::evidence::EvidenceLevel;
use crate::insights::privacy::redact_diagnostic;
use crate::insights::report::OFFLINE_INVOICE_TRUST_BOUNDARY;
use crate::insights::schema::{ProviderKind, SessionStatus};
use crate::setup::GOVERNED_TOOL_NAMES;
use chrono::{DateTime, SecondsFormat, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fmt;
use std::io::BufRead;
use std::sync::OnceLock;

pub const AGENT_TELEMETRY_SCHEMA_VERSION: &str = "1.0.0";
pub const MAX_AGENT_EVENT_BYTES: usize = 65_536;
pub const MAX_AGENT_ID_LEN: usize = 128;
pub const MAX_AGENT_TOOL_NAME_LEN: usize = 128;
pub const MAX_AGENT_MODEL_LEN: usize = 128;

/// Nine canonical provider-neutral coding-agent event types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AgentEventType {
    ModelRequest,
    ModelResponse,
    ModelError,
    ModelRetry,
    AgentToolCall,
    AgentToolResult,
    SessionStart,
    SessionEnd,
    EngramOperation,
}

impl AgentEventType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ModelRequest => "MODEL_REQUEST",
            Self::ModelResponse => "MODEL_RESPONSE",
            Self::ModelError => "MODEL_ERROR",
            Self::ModelRetry => "MODEL_RETRY",
            Self::AgentToolCall => "AGENT_TOOL_CALL",
            Self::AgentToolResult => "AGENT_TOOL_RESULT",
            Self::SessionStart => "SESSION_START",
            Self::SessionEnd => "SESSION_END",
            Self::EngramOperation => "ENGRAM_OPERATION",
        }
    }

    pub fn parse_strict(s: &str) -> Result<Self, String> {
        match s {
            "MODEL_REQUEST" => Ok(Self::ModelRequest),
            "MODEL_RESPONSE" => Ok(Self::ModelResponse),
            "MODEL_ERROR" => Ok(Self::ModelError),
            "MODEL_RETRY" => Ok(Self::ModelRetry),
            "AGENT_TOOL_CALL" => Ok(Self::AgentToolCall),
            "AGENT_TOOL_RESULT" => Ok(Self::AgentToolResult),
            "SESSION_START" => Ok(Self::SessionStart),
            "SESSION_END" => Ok(Self::SessionEnd),
            "ENGRAM_OPERATION" => Ok(Self::EngramOperation),
            other => Err(format!("Unknown agent event_type '{other}'")),
        }
    }
}

impl fmt::Display for AgentEventType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Explicit evidence and trust classification for agent telemetry events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AgentEventEvidence {
    ProviderVerified,
    RuntimeMeasured,
    LocallyTokenized,
    CounterfactualBenchmark,
    ExternallyAssertedStructurallyValidatedOffline,
}

impl AgentEventEvidence {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProviderVerified => "PROVIDER_VERIFIED",
            Self::RuntimeMeasured => "RUNTIME_MEASURED",
            Self::LocallyTokenized => "LOCALLY_TOKENIZED",
            Self::CounterfactualBenchmark => "COUNTERFACTUAL_BENCHMARK",
            Self::ExternallyAssertedStructurallyValidatedOffline => OFFLINE_INVOICE_TRUST_BOUNDARY,
        }
    }

    pub fn parse_strict(s: &str) -> Result<Self, String> {
        match s {
            "PROVIDER_VERIFIED" => Ok(Self::ProviderVerified),
            "RUNTIME_MEASURED" => Ok(Self::RuntimeMeasured),
            "LOCALLY_TOKENIZED" => Ok(Self::LocallyTokenized),
            "COUNTERFACTUAL_BENCHMARK" => Ok(Self::CounterfactualBenchmark),
            x if x == OFFLINE_INVOICE_TRUST_BOUNDARY => {
                Ok(Self::ExternallyAssertedStructurallyValidatedOffline)
            }
            other => Err(format!("Unknown agent evidence_level '{other}'")),
        }
    }

    pub fn to_core_evidence_level(self) -> Option<EvidenceLevel> {
        match self {
            Self::ProviderVerified => Some(EvidenceLevel::ProviderVerified),
            Self::RuntimeMeasured => Some(EvidenceLevel::RuntimeMeasured),
            Self::LocallyTokenized => Some(EvidenceLevel::LocallyTokenized),
            Self::CounterfactualBenchmark => Some(EvidenceLevel::CounterfactualBenchmark),
            Self::ExternallyAssertedStructurallyValidatedOffline => None,
        }
    }
}

impl fmt::Display for AgentEventEvidence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Honest compatibility classification for each candidate coding agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AdapterSupportStatus {
    Supported,
    PartiallySupported,
    Unsupported,
    NotVerifiable,
}

impl AdapterSupportStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Supported => "SUPPORTED",
            Self::PartiallySupported => "PARTIALLY_SUPPORTED",
            Self::Unsupported => "UNSUPPORTED",
            Self::NotVerifiable => "NOT_VERIFIABLE",
        }
    }
}

/// Static capability descriptor for a coding-agent adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdapterCapabilities {
    pub model_requests: AdapterSupportStatus,
    pub input_output_tokens: AdapterSupportStatus,
    pub cached_tokens: AdapterSupportStatus,
    pub model_identity: AdapterSupportStatus,
    pub provider_identity: AdapterSupportStatus,
    pub tool_calls: AdapterSupportStatus,
    pub tool_results: AdapterSupportStatus,
    pub retries: AdapterSupportStatus,
    pub request_ids: AdapterSupportStatus,
    pub session_ids: AdapterSupportStatus,
    pub authoritative_cost: AdapterSupportStatus,
}

/// Registry entry describing one known coding-agent integration candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AdapterDescriptor {
    pub adapter_id: &'static str,
    pub display_name: &'static str,
    pub schema_version: &'static str,
    pub support_status: AdapterSupportStatus,
    pub implemented: bool,
    pub mechanism: &'static str,
    pub limitations: &'static str,
    pub capabilities: AdapterCapabilities,
}

/// Known coding-agent candidates audited in Phase 4A.
pub fn known_adapters() -> Vec<AdapterDescriptor> {
    use AdapterSupportStatus::*;
    vec![
        AdapterDescriptor {
            adapter_id: "claude-code",
            display_name: "Claude Code CLI (local stream-json / hook JSONL)",
            schema_version: AGENT_TELEMETRY_SCHEMA_VERSION,
            support_status: PartiallySupported,
            implemented: true,
            mechanism: "Opt-in local JSONL ingestion via `engram insights adapter ingest claude-code --input <path|->` (never spawns Claude, never reads ~/.claude history).",
            limitations: "Live stream-json payloads were not executed at $0 spend; retries and cached_output_tokens are unverified; total_cost_usd is recorded strictly as RUNTIME_MEASURED estimate, never invoice-verified billing.",
            capabilities: AdapterCapabilities {
                model_requests: PartiallySupported,
                input_output_tokens: PartiallySupported,
                cached_tokens: PartiallySupported,
                model_identity: PartiallySupported,
                provider_identity: PartiallySupported,
                tool_calls: PartiallySupported,
                tool_results: PartiallySupported,
                retries: NotVerifiable,
                request_ids: PartiallySupported,
                session_ids: PartiallySupported,
                authoritative_cost: Unsupported,
            },
        },
        AdapterDescriptor {
            adapter_id: "canonical",
            display_name: "Canonical Agent Telemetry Stream (v1.0.0 JSONL)",
            schema_version: AGENT_TELEMETRY_SCHEMA_VERSION,
            support_status: Supported,
            implemented: true,
            mechanism: "Opt-in local JSONL ingestion of strict AgentTelemetryEvent v1.0.0 records (deny_unknown_fields).",
            limitations: "Requires an instrumented host or harness emitting schema v1.0.0 events; offline ingestion cannot cryptographically authenticate billing authorities.",
            capabilities: AdapterCapabilities {
                model_requests: Supported,
                input_output_tokens: Supported,
                cached_tokens: Supported,
                model_identity: Supported,
                provider_identity: Supported,
                tool_calls: Supported,
                tool_results: Supported,
                retries: Supported,
                request_ids: Supported,
                session_ids: Supported,
                authoritative_cost: Unsupported,
            },
        },
        AdapterDescriptor {
            adapter_id: "cursor",
            display_name: "Cursor IDE",
            schema_version: AGENT_TELEMETRY_SCHEMA_VERSION,
            support_status: NotVerifiable,
            implemented: false,
            mechanism: "MCP stdio (.cursor/mcp.json) and .cursorrules only.",
            limitations: "Not installed locally; no verified local runtime token/request/tool hook in repository.",
            capabilities: AdapterCapabilities {
                model_requests: NotVerifiable,
                input_output_tokens: NotVerifiable,
                cached_tokens: NotVerifiable,
                model_identity: NotVerifiable,
                provider_identity: NotVerifiable,
                tool_calls: Unsupported,
                tool_results: Unsupported,
                retries: NotVerifiable,
                request_ids: NotVerifiable,
                session_ids: PartiallySupported,
                authoritative_cost: NotVerifiable,
            },
        },
        AdapterDescriptor {
            adapter_id: "github-copilot",
            display_name: "GitHub Copilot (VS Code)",
            schema_version: AGENT_TELEMETRY_SCHEMA_VERSION,
            support_status: NotVerifiable,
            implemented: false,
            mechanism: "MCP stdio (.vscode/mcp.json) and vscode.lm.registerTool only.",
            limitations: "@types/vscode lm namespace exposes no observer hook or token/cost telemetry API for Copilot Chat requests.",
            capabilities: AdapterCapabilities {
                model_requests: Unsupported,
                input_output_tokens: Unsupported,
                cached_tokens: Unsupported,
                model_identity: NotVerifiable,
                provider_identity: NotVerifiable,
                tool_calls: PartiallySupported,
                tool_results: PartiallySupported,
                retries: Unsupported,
                request_ids: Unsupported,
                session_ids: PartiallySupported,
                authoritative_cost: Unsupported,
            },
        },
        AdapterDescriptor {
            adapter_id: "openai-codex",
            display_name: "OpenAI Codex CLI",
            schema_version: AGENT_TELEMETRY_SCHEMA_VERSION,
            support_status: NotVerifiable,
            implemented: false,
            mechanism: "No verified local integration in repository.",
            limitations: "CLI not installed locally; no verified local schema or docs available offline.",
            capabilities: AdapterCapabilities {
                model_requests: NotVerifiable,
                input_output_tokens: NotVerifiable,
                cached_tokens: NotVerifiable,
                model_identity: NotVerifiable,
                provider_identity: NotVerifiable,
                tool_calls: NotVerifiable,
                tool_results: NotVerifiable,
                retries: NotVerifiable,
                request_ids: NotVerifiable,
                session_ids: NotVerifiable,
                authoritative_cost: NotVerifiable,
            },
        },
        AdapterDescriptor {
            adapter_id: "windsurf",
            display_name: "Windsurf IDE",
            schema_version: AGENT_TELEMETRY_SCHEMA_VERSION,
            support_status: Unsupported,
            implemented: false,
            mechanism: "MCP stdio (mcp_config.json) and .windsurfrules only.",
            limitations: "No local model-request, token, retry, or non-Engram tool telemetry surface.",
            capabilities: AdapterCapabilities {
                model_requests: Unsupported,
                input_output_tokens: Unsupported,
                cached_tokens: Unsupported,
                model_identity: Unsupported,
                provider_identity: Unsupported,
                tool_calls: Unsupported,
                tool_results: Unsupported,
                retries: Unsupported,
                request_ids: Unsupported,
                session_ids: PartiallySupported,
                authoritative_cost: Unsupported,
            },
        },
        AdapterDescriptor {
            adapter_id: "factory-droid",
            display_name: "Factory AI (Droid)",
            schema_version: AGENT_TELEMETRY_SCHEMA_VERSION,
            support_status: Unsupported,
            implemented: false,
            mechanism: "MCP stdio (.factory/mcp.json) and AGENTS.md only.",
            limitations: "No local model-request, token, retry, or non-Engram tool telemetry surface.",
            capabilities: AdapterCapabilities {
                model_requests: Unsupported,
                input_output_tokens: Unsupported,
                cached_tokens: Unsupported,
                model_identity: Unsupported,
                provider_identity: Unsupported,
                tool_calls: Unsupported,
                tool_results: Unsupported,
                retries: Unsupported,
                request_ids: Unsupported,
                session_ids: PartiallySupported,
                authoritative_cost: Unsupported,
            },
        },
    ]
}

pub fn find_adapter_descriptor(adapter_id: &str) -> Option<AdapterDescriptor> {
    let needle = adapter_id.trim().to_ascii_lowercase();
    known_adapters()
        .into_iter()
        .find(|d| d.adapter_id == needle)
}

/// Versioned, provider-neutral canonical coding-agent event (schema `v1.0.0`).
///
/// Strictly forbids prompt text, completions, source code, env vars, headers, or secrets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentTelemetryEvent {
    pub schema_version: String,
    pub event_id: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_event_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<ProviderKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub event_type: AgentEventType,
    pub timestamp: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_success: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_number: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_micros: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_is_estimate: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_trust_boundary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    pub evidence_level: AgentEventEvidence,
    pub source_adapter: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_status: Option<SessionStatus>,
}

fn secret_like_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)(sk-[a-z0-9_\-]{8,}|ghp_[a-z0-9]{12,}|github_pat_[a-z0-9_]{16,}|akia[0-9a-z]{12,}|aiza[0-9a-z_\-]{20,}|xox[baprs]-[0-9a-z\-]{10,}|eyj[a-z0-9_\-]{10,}\.[a-z0-9_\-]{10,}\.[a-z0-9_\-]{10,}|bearer\s+\S+|x-api-key|authorization|password\s*[:=])",
        )
        .expect("valid secret regex")
    })
}

fn abs_path_like_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?:\\\\\?\\|\\\\[A-Za-z0-9._\-]+[\\/]|[A-Za-z]:[\\/]|/(?:Users|home|var|etc|tmp|opt|usr|root|mnt|proc|Library|Applications|Volumes)/)",
        )
        .expect("valid path regex")
    })
}

fn is_safe_identifier(s: &str, max_len: usize) -> bool {
    !s.is_empty()
        && s.len() <= max_len
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':' | b'/'))
        && !secret_like_re().is_match(s)
        && !abs_path_like_re().is_match(s)
}

fn is_valid_iso_currency(s: &str) -> bool {
    s.len() == 3 && s.bytes().all(|b| b.is_ascii_uppercase())
}

pub fn compute_agent_idempotency_key(
    source_adapter: &str,
    session_id: &str,
    event_id: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"engram-agent-event-v1\0");
    hasher.update(source_adapter.as_bytes());
    hasher.update(b"\0");
    hasher.update(session_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(event_id.as_bytes());
    format!("{:x}", hasher.finalize())
}

impl AgentTelemetryEvent {
    /// Return the explicit idempotency key or compute a deterministic SHA-256 fallback.
    pub fn effective_idempotency_key(&self) -> String {
        match &self.idempotency_key {
            Some(k) if !k.trim().is_empty() => k.clone(),
            _ => compute_agent_idempotency_key(
                &self.source_adapter,
                &self.session_id,
                &self.event_id,
            ),
        }
    }

    /// Strict fail-closed semantic validation enforced on both ingestion and read.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != AGENT_TELEMETRY_SCHEMA_VERSION {
            return Err(format!(
                "Unsupported agent telemetry schema_version '{}' (expected '{AGENT_TELEMETRY_SCHEMA_VERSION}')",
                self.schema_version
            ));
        }
        if !is_safe_identifier(&self.event_id, MAX_AGENT_ID_LEN) {
            return Err("Invalid or unsafe event_id".into());
        }
        if !is_safe_identifier(&self.session_id, MAX_AGENT_ID_LEN) {
            return Err("Invalid or unsafe session_id".into());
        }
        if !is_safe_identifier(&self.source_adapter, 64) {
            return Err("Invalid or unsafe source_adapter".into());
        }
        if let Some(ref pid) = self.parent_event_id {
            if !is_safe_identifier(pid, MAX_AGENT_ID_LEN) {
                return Err("Invalid or unsafe parent_event_id".into());
            }
            if pid == &self.event_id {
                return Err("parent_event_id cannot equal event_id (self-cycle)".into());
            }
        }
        if let Some(ref rid) = self.request_id
            && !is_safe_identifier(rid, MAX_AGENT_ID_LEN)
        {
            return Err("Invalid or unsafe request_id".into());
        }
        if let Some(ref m) = self.model
            && !is_safe_identifier(m, MAX_AGENT_MODEL_LEN)
        {
            return Err("Invalid or unsafe model identifier".into());
        }
        if let Some(ref p) = self.provider
            && !is_safe_identifier(p.as_str(), 64)
        {
            return Err("Invalid or unsafe provider identifier".into());
        }
        if let Some(ref k) = self.idempotency_key
            && !is_safe_identifier(k, MAX_AGENT_ID_LEN)
        {
            return Err("Invalid or unsafe idempotency_key".into());
        }
        if let Some(ref tn) = self.tool_name {
            let valid_tool = !tn.is_empty()
                && tn.len() <= MAX_AGENT_TOOL_NAME_LEN
                && tn.bytes().all(|b| {
                    b.is_ascii_alphanumeric()
                        || matches!(b, b'-' | b'_' | b'.' | b':' | b'<' | b'>')
                })
                && !secret_like_re().is_match(tn)
                && !abs_path_like_re().is_match(tn);
            if !valid_tool {
                return Err("Invalid or unsafe tool_name".into());
            }
        }
        if let Some(ref orig) = self.tool_origin
            && !matches!(orig.as_str(), "engram_mcp" | "other_mcp" | "non_mcp")
        {
            return Err(format!(
                "Invalid tool_origin '{orig}' (expected engram_mcp, other_mcp, or non_mcp)"
            ));
        }
        if let Some(d) = self.duration_ms
            && (!d.is_finite() || d < 0.0)
        {
            return Err("duration_ms must be finite and >= 0".into());
        }
        if let Some(ref ec) = self.error_code
            && (ec.trim().is_empty()
                || ec.len() > 128
                || ec.bytes().any(|b| b < 0x20 || b == 0x7f)
                || secret_like_re().is_match(ec)
                || abs_path_like_re().is_match(ec))
        {
            return Err(
                "error_code must be non-empty, <= 128 printable chars, and free of secrets or paths"
                    .into(),
            );
        }

        let has_tokens = self.input_tokens.is_some()
            || self.output_tokens.is_some()
            || self.cached_input_tokens.is_some()
            || self.cache_write_input_tokens.is_some()
            || self.cached_output_tokens.is_some();
        let has_cost = self.cost_micros.is_some()
            || self.currency.is_some()
            || self.cost_is_estimate.is_some()
            || self.cost_trust_boundary.is_some();

        // Event-type field restrictions prevent conflating unrelated lifecycle events.
        match self.event_type {
            AgentEventType::ModelResponse | AgentEventType::SessionEnd => {}
            _ if has_tokens || has_cost => {
                return Err(format!(
                    "Token/cost fields are only permitted on MODEL_RESPONSE or SESSION_END, not {}",
                    self.event_type
                ));
            }
            _ => {}
        }
        if self.retry_number.is_some() && self.event_type != AgentEventType::ModelRetry {
            return Err("retry_number is only permitted on MODEL_RETRY".into());
        }
        if self.event_type == AgentEventType::ModelRetry {
            match self.retry_number {
                Some(n) if n >= 1 => {}
                _ => return Err("MODEL_RETRY requires retry_number >= 1".into()),
            }
        }
        if (self.tool_name.is_some() || self.tool_origin.is_some() || self.tool_success.is_some())
            && !matches!(
                self.event_type,
                AgentEventType::AgentToolCall
                    | AgentEventType::AgentToolResult
                    | AgentEventType::EngramOperation
            )
        {
            return Err(format!(
                "tool_* fields are not permitted on {}",
                self.event_type
            ));
        }
        if self.event_type == AgentEventType::AgentToolCall && self.tool_name.is_none() {
            return Err("AGENT_TOOL_CALL requires tool_name".into());
        }
        if self.session_status.is_some() && self.event_type != AgentEventType::SessionEnd {
            return Err("session_status is only permitted on SESSION_END".into());
        }
        if self.event_type == AgentEventType::SessionEnd
            && self.session_status == Some(SessionStatus::Active)
        {
            return Err("SESSION_END cannot use session_status 'active'".into());
        }
        if self.event_type == AgentEventType::SessionStart && self.parent_event_id.is_some() {
            return Err("SESSION_START cannot have parent_event_id".into());
        }
        if self.event_type == AgentEventType::EngramOperation
            && matches!(
                self.evidence_level,
                AgentEventEvidence::ProviderVerified
                    | AgentEventEvidence::ExternallyAssertedStructurallyValidatedOffline
            )
        {
            return Err(
                "ENGRAM_OPERATION cannot claim PROVIDER_VERIFIED or invoice evidence".into(),
            );
        }

        // Token bucket consistency: never allow cached_output_tokens without or > output_tokens.
        match (self.output_tokens, self.cached_output_tokens) {
            (None, Some(_)) => {
                return Err("cached_output_tokens cannot be set when output_tokens is None".into());
            }
            (Some(out), Some(co)) if co > out => {
                return Err(format!(
                    "cached_output_tokens ({co}) cannot exceed output_tokens ({out})"
                ));
            }
            _ => {}
        }
        if has_tokens
            && self.evidence_level == AgentEventEvidence::ProviderVerified
            && (self.provider.is_none()
                || (self.event_type == AgentEventType::ModelResponse && self.model.is_none()))
        {
            return Err(
                "PROVIDER_VERIFIED token usage requires provider (and model on MODEL_RESPONSE)"
                    .into(),
            );
        }
        if has_tokens
            && self.evidence_level == AgentEventEvidence::CounterfactualBenchmark
            && self.event_type != AgentEventType::SessionEnd
        {
            return Err(
                "COUNTERFACTUAL_BENCHMARK is only valid for paired summaries, not raw request events"
                    .into(),
            );
        }

        // Cost & trust-boundary invariants.
        match (self.cost_micros, &self.currency) {
            (Some(_), Some(c)) => {
                if !is_valid_iso_currency(c) {
                    return Err(format!("Invalid ISO-4217 currency code '{c}'"));
                }
            }
            (None, None) => {
                if self.cost_is_estimate.is_some() || self.cost_trust_boundary.is_some() {
                    return Err(
                        "cost_is_estimate/cost_trust_boundary require cost_micros and currency"
                            .into(),
                    );
                }
            }
            _ => {
                return Err("cost_micros and currency must be supplied together".into());
            }
        }
        if self.cost_micros.is_some() {
            match self.evidence_level {
                AgentEventEvidence::ProviderVerified => {
                    if self.provider.is_none() {
                        return Err("PROVIDER_VERIFIED cost requires provider".into());
                    }
                    if self.cost_is_estimate != Some(false) {
                        return Err(
                            "PROVIDER_VERIFIED cost requires explicit cost_is_estimate = false"
                                .into(),
                        );
                    }
                    if self.cost_trust_boundary.is_some() {
                        return Err(
                            "PROVIDER_VERIFIED cost cannot claim invoice cost_trust_boundary"
                                .into(),
                        );
                    }
                }
                AgentEventEvidence::ExternallyAssertedStructurallyValidatedOffline => {
                    if self.provider.is_none() {
                        return Err("Externally asserted cost requires provider".into());
                    }
                    if self.cost_is_estimate != Some(false) {
                        return Err(
                            "Externally asserted invoice cost requires explicit cost_is_estimate = false"
                                .into(),
                        );
                    }
                    if self.cost_trust_boundary.as_deref() != Some(OFFLINE_INVOICE_TRUST_BOUNDARY) {
                        return Err(format!(
                            "Externally asserted cost requires cost_trust_boundary = '{OFFLINE_INVOICE_TRUST_BOUNDARY}'"
                        ));
                    }
                }
                AgentEventEvidence::LocallyTokenized => {
                    if self.cost_is_estimate != Some(true) {
                        return Err(
                            "LOCALLY_TOKENIZED cost must set cost_is_estimate = true".into()
                        );
                    }
                    if self.cost_trust_boundary.is_some() {
                        return Err(
                            "LOCALLY_TOKENIZED cost cannot claim invoice cost_trust_boundary"
                                .into(),
                        );
                    }
                }
                AgentEventEvidence::RuntimeMeasured => {
                    if self.cost_is_estimate != Some(true) {
                        return Err(
                            "RUNTIME_MEASURED host-reported cost must set cost_is_estimate = true (not invoice-verified)"
                                .into(),
                        );
                    }
                    if self.cost_trust_boundary.is_some() {
                        return Err(
                            "RUNTIME_MEASURED cost cannot claim invoice cost_trust_boundary".into(),
                        );
                    }
                }
                AgentEventEvidence::CounterfactualBenchmark => {
                    return Err("Raw event cost cannot use COUNTERFACTUAL_BENCHMARK".into());
                }
            }
        }

        // Reject serialized overflow beyond SQLite signed i64.
        for (opt, label) in [
            (self.input_tokens, "input_tokens"),
            (self.output_tokens, "output_tokens"),
            (self.cached_input_tokens, "cached_input_tokens"),
            (self.cache_write_input_tokens, "cache_write_input_tokens"),
            (self.cached_output_tokens, "cached_output_tokens"),
            (self.cost_micros, "cost_micros"),
        ] {
            if let Some(v) = opt
                && i64::try_from(v).is_err()
            {
                return Err(format!("{label} exceeds SQLite i64 range"));
            }
        }

        Ok(())
    }

    /// Ensure safe short error diagnostics before persistence.
    pub fn sanitize_for_storage(&mut self) {
        if let Some(ref ec) = self.error_code {
            self.error_code = Some(redact_diagnostic(ec));
        }
    }
}

/// Outcome of parsing a single JSONL line from an agent adapter.
#[derive(Debug)]
pub enum ParseLineOutcome {
    Events(Vec<AgentTelemetryEvent>),
    Ignored { reason: String },
}

/// Trait implemented by documented, opt-in local coding-agent adapters.
pub trait AgentAdapter: Send + Sync {
    fn adapter_id(&self) -> &'static str;
    fn parse_line(&self, line: &str) -> Result<ParseLineOutcome, String>;
}

/// Canonical `v1.0.0` JSONL adapter (`AgentTelemetryEvent` direct wire format).
pub struct CanonicalAdapter;

impl AgentAdapter for CanonicalAdapter {
    fn adapter_id(&self) -> &'static str {
        "canonical"
    }

    fn parse_line(&self, line: &str) -> Result<ParseLineOutcome, String> {
        let mut ev: AgentTelemetryEvent = serde_json::from_str(line)
            .map_err(|e| redact_diagnostic(&format!("Invalid canonical event JSON: {e}")))?;
        if ev.source_adapter != self.adapter_id() {
            return Err(format!(
                "source_adapter '{}' does not match active adapter '{}'",
                ev.source_adapter,
                self.adapter_id()
            ));
        }
        ev.sanitize_for_storage();
        ev.validate()?;
        Ok(ParseLineOutcome::Events(vec![ev]))
    }
}

/// Classify a Claude Code tool name into the three disjoint tool categories.
pub fn classify_claude_tool_origin(tool_name: &str) -> &'static str {
    if tool_name.starts_with("mcp__engram__") || GOVERNED_TOOL_NAMES.contains(&tool_name) {
        "engram_mcp"
    } else if tool_name.starts_with("mcp__") {
        "other_mcp"
    } else {
        "non_mcp"
    }
}

/// Exact decimal USD -> integer micro-dollars parser (zero floating-point drift on string
/// decimals; `ClaudeCodeAdapter` extracts raw JSON tokens before `serde_json::Value` parsing).
/// Rejects negative numbers, exponents, NaN, and > 6 fractional digits without echoing raw text.
pub fn parse_decimal_usd_to_micros(val: &Value) -> Result<u64, String> {
    let raw = match val {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => return Err("total_cost_usd must be a decimal number or string".into()),
    };
    parse_decimal_usd_str_to_micros(&raw)
}

fn parse_decimal_usd_str_to_micros(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') || trimmed.contains(['e', 'E', '+']) {
        return Err("Invalid non-negative decimal USD value".into());
    }
    let mut parts = trimmed.split('.');
    let int_part = parts.next().unwrap_or("");
    let frac_part = parts.next();
    if parts.next().is_some()
        || int_part.is_empty()
        || !int_part.bytes().all(|b| b.is_ascii_digit())
    {
        return Err("Invalid decimal USD value".into());
    }
    let whole: u128 = int_part
        .parse()
        .map_err(|_| "Decimal USD value overflow".to_string())?;
    let frac_micros: u128 = match frac_part {
        None => 0,
        Some(f) => {
            if f.is_empty() || f.len() > 6 || !f.bytes().all(|b| b.is_ascii_digit()) {
                return Err("Decimal USD value must have 1..=6 fractional digits".into());
            }
            let padded = format!("{f:0<6}");
            padded
                .parse()
                .map_err(|_| "Decimal USD fractional parse error".to_string())?
        }
    };
    let total = whole
        .checked_mul(1_000_000)
        .and_then(|w| w.checked_add(frac_micros))
        .ok_or_else(|| "Decimal USD value overflow".to_string())?;
    u64::try_from(total).map_err(|_| "Decimal USD exceeds u64 micro-dollar range".into())
}

/// Extract the exact raw JSON token for a top-level key before `serde_json::Value` converts
/// JSON numbers through IEEE-754 `f64`, preventing silent precision loss or hidden exponents.
fn extract_raw_top_level_json_token<'a>(line: &'a str, target_key: &str) -> Option<&'a str> {
    let b = line.as_bytes();
    let mut i = 0usize;
    let skip_ws = |idx: &mut usize| {
        while *idx < b.len() && matches!(b[*idx], b' ' | b'\t' | b'\r' | b'\n') {
            *idx += 1;
        }
    };
    let skip_str = |idx: &mut usize| -> Option<&'a str> {
        if *idx >= b.len() || b[*idx] != b'"' {
            return None;
        }
        let start = *idx + 1;
        *idx += 1;
        while *idx < b.len() {
            match b[*idx] {
                b'\\' => *idx += 2,
                b'"' => {
                    let s = &line[start..*idx];
                    *idx += 1;
                    return Some(s);
                }
                _ => *idx += 1,
            }
        }
        None
    };
    let skip_val = |idx: &mut usize| {
        let mut depth = 0usize;
        let mut in_str = false;
        let mut esc = false;
        while *idx < b.len() {
            let c = b[*idx];
            if in_str {
                if esc {
                    esc = false;
                } else if c == b'\\' {
                    esc = true;
                } else if c == b'"' {
                    in_str = false;
                }
            } else {
                match c {
                    b'"' => in_str = true,
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        if depth == 0 {
                            return;
                        }
                        depth -= 1;
                    }
                    b',' if depth == 0 => return,
                    _ => {}
                }
            }
            *idx += 1;
        }
    };

    skip_ws(&mut i);
    if i >= b.len() || b[i] != b'{' {
        return None;
    }
    i += 1;
    let mut found: Option<&'a str> = None;
    loop {
        skip_ws(&mut i);
        if i >= b.len() || b[i] == b'}' {
            return found;
        }
        let key = skip_str(&mut i)?;
        skip_ws(&mut i);
        if i >= b.len() || b[i] != b':' {
            return None;
        }
        i += 1;
        skip_ws(&mut i);
        let val_start = i;
        skip_val(&mut i);
        let raw_tok = line[val_start..i].trim();
        if key == target_key {
            // Fail closed on duplicate top-level keys (prevents first-key vs last-key mismatch).
            if found.is_some() {
                return None;
            }
            found = Some(raw_tok);
        }
        skip_ws(&mut i);
        if i < b.len() && b[i] == b',' {
            i += 1;
        } else {
            return found;
        }
    }
}

fn parse_req_rfc3339(obj: &serde_json::Map<String, Value>) -> Result<DateTime<Utc>, String> {
    let ts = obj
        .get("timestamp")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Missing required RFC-3339 timestamp".to_string())?;
    DateTime::parse_from_rfc3339(ts)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| format!("Invalid RFC-3339 timestamp: {e}"))
}

fn parse_req_session_id(obj: &serde_json::Map<String, Value>) -> Result<String, String> {
    let sid = obj
        .get("session_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Missing required session_id".to_string())?;
    if !is_safe_identifier(sid, MAX_AGENT_ID_LEN) {
        return Err("Invalid or unsafe session_id".into());
    }
    Ok(sid.to_string())
}

fn parse_opt_u64(obj: &serde_json::Map<String, Value>, key: &str) -> Result<Option<u64>, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .ok_or_else(|| format!("Field '{key}' must be a non-negative integer"))
            .map(Some),
    }
}

fn parse_opt_f64(obj: &serde_json::Map<String, Value>, key: &str) -> Result<Option<f64>, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let f = v
                .as_f64()
                .ok_or_else(|| format!("Field '{key}' must be a finite number"))?;
            if !f.is_finite() || f < 0.0 {
                return Err(format!("Field '{key}' must be finite and >= 0"));
            }
            Ok(Some(f))
        }
    }
}

fn parse_provider(obj: &serde_json::Map<String, Value>) -> ProviderKind {
    match obj.get("provider").and_then(|v| v.as_str()) {
        Some("openai") => ProviderKind::OpenAi,
        Some("anthropic") | None => ProviderKind::Anthropic,
        Some(other) => ProviderKind::Other(other.to_string()),
    }
}

/// First real coding-agent adapter: strictly ingests locally captured Claude Code
/// `stream-json` / hook JSONL records without spawning Claude or touching `~/.claude`.
pub struct ClaudeCodeAdapter;

impl AgentAdapter for ClaudeCodeAdapter {
    fn adapter_id(&self) -> &'static str {
        "claude-code"
    }

    fn parse_line(&self, line: &str) -> Result<ParseLineOutcome, String> {
        let root: Value = serde_json::from_str(line)
            .map_err(|e| redact_diagnostic(&format!("Invalid Claude Code JSONL: {e}")))?;
        let obj = root
            .as_object()
            .ok_or_else(|| "Claude Code JSONL line must be a JSON object".to_string())?;
        let ev_type = obj
            .get("type")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "Missing 'type' field".to_string())?;

        match ev_type {
            "system" => {
                let subtype = obj.get("subtype").and_then(|v| v.as_str()).unwrap_or("");
                if subtype == "init" {
                    let ts = parse_req_rfc3339(obj)?;
                    let sid = parse_req_session_id(obj)?;
                    let model = obj.get("model").and_then(|v| v.as_str()).map(String::from);
                    let ev = AgentTelemetryEvent {
                        schema_version: AGENT_TELEMETRY_SCHEMA_VERSION.to_string(),
                        event_id: format!("{sid}:init"),
                        session_id: sid,
                        parent_event_id: None,
                        request_id: None,
                        provider: obj
                            .get("provider")
                            .map(|_| parse_provider(obj))
                            .or(Some(ProviderKind::Anthropic)),
                        model,
                        event_type: AgentEventType::SessionStart,
                        timestamp: ts,
                        input_tokens: None,
                        output_tokens: None,
                        cached_input_tokens: None,
                        cache_write_input_tokens: None,
                        cached_output_tokens: None,
                        tool_name: None,
                        tool_origin: None,
                        tool_success: None,
                        retry_number: None,
                        duration_ms: None,
                        currency: None,
                        cost_micros: None,
                        cost_is_estimate: None,
                        cost_trust_boundary: None,
                        error_code: None,
                        evidence_level: AgentEventEvidence::RuntimeMeasured,
                        source_adapter: self.adapter_id().to_string(),
                        idempotency_key: None,
                        session_status: None,
                    };
                    ev.validate()?;
                    Ok(ParseLineOutcome::Events(vec![ev]))
                } else if subtype == "api_retry" {
                    let ts = parse_req_rfc3339(obj)?;
                    let sid = parse_req_session_id(obj)?;
                    let retry_num = obj
                        .get("retry_number")
                        .and_then(|v| v.as_u64())
                        .and_then(|n| u32::try_from(n).ok())
                        .ok_or_else(|| {
                            "api_retry requires integer retry_number >= 1".to_string()
                        })?;
                    let req_id = obj
                        .get("request_id")
                        .and_then(|v| v.as_str())
                        .map(String::from);
                    let ev_id = match &req_id {
                        Some(r) => format!("{sid}:{r}:retry:{retry_num}"),
                        None => format!(
                            "{sid}:retry:{retry_num}:{}",
                            ts.to_rfc3339_opts(SecondsFormat::Micros, true)
                        ),
                    };
                    let mut ev = AgentTelemetryEvent {
                        schema_version: AGENT_TELEMETRY_SCHEMA_VERSION.to_string(),
                        event_id: ev_id,
                        session_id: sid,
                        parent_event_id: None,
                        request_id: req_id,
                        provider: Some(parse_provider(obj)),
                        model: obj.get("model").and_then(|v| v.as_str()).map(String::from),
                        event_type: AgentEventType::ModelRetry,
                        timestamp: ts,
                        input_tokens: None,
                        output_tokens: None,
                        cached_input_tokens: None,
                        cache_write_input_tokens: None,
                        cached_output_tokens: None,
                        tool_name: None,
                        tool_origin: None,
                        tool_success: None,
                        retry_number: Some(retry_num),
                        duration_ms: parse_opt_f64(obj, "duration_ms")?,
                        currency: None,
                        cost_micros: None,
                        cost_is_estimate: None,
                        cost_trust_boundary: None,
                        error_code: obj
                            .get("error_code")
                            .and_then(|v| v.as_str())
                            .map(redact_diagnostic),
                        evidence_level: AgentEventEvidence::RuntimeMeasured,
                        source_adapter: self.adapter_id().to_string(),
                        idempotency_key: None,
                        session_status: None,
                    };
                    ev.sanitize_for_storage();
                    ev.validate()?;
                    Ok(ParseLineOutcome::Events(vec![ev]))
                } else {
                    Ok(ParseLineOutcome::Ignored {
                        reason: format!("system subtype '{subtype}' has no mapped telemetry"),
                    })
                }
            }
            "assistant" => {
                let ts = parse_req_rfc3339(obj)?;
                let sid = parse_req_session_id(obj)?;
                let msg = obj
                    .get("message")
                    .and_then(|v| v.as_object())
                    .ok_or_else(|| "assistant event requires 'message' object".to_string())?;
                let msg_id = msg
                    .get("id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "assistant message requires 'id'".to_string())?;
                let model = msg.get("model").and_then(|v| v.as_str()).map(String::from);
                let usage_obj = msg.get("usage").and_then(|v| v.as_object());
                let (in_t, out_t, cr_t, cw_t, evidence_level) = if let Some(u) = usage_obj {
                    let i = parse_opt_u64(u, "input_tokens")?;
                    let o = parse_opt_u64(u, "output_tokens")?;
                    let cr = parse_opt_u64(u, "cache_read_input_tokens")?;
                    let cw = parse_opt_u64(u, "cache_creation_input_tokens")?;
                    let ev_lvl = if (i.is_some() || o.is_some() || cr.is_some() || cw.is_some())
                        && model.is_some()
                    {
                        AgentEventEvidence::ProviderVerified
                    } else {
                        AgentEventEvidence::RuntimeMeasured
                    };
                    (i, o, cr, cw, ev_lvl)
                } else {
                    (None, None, None, None, AgentEventEvidence::RuntimeMeasured)
                };

                let resp_event_id = format!("{msg_id}:response");
                let mut events = Vec::new();
                let resp_ev = AgentTelemetryEvent {
                    schema_version: AGENT_TELEMETRY_SCHEMA_VERSION.to_string(),
                    event_id: resp_event_id.clone(),
                    session_id: sid.clone(),
                    parent_event_id: None,
                    request_id: Some(msg_id.to_string()),
                    provider: Some(parse_provider(obj)),
                    model: model.clone(),
                    event_type: AgentEventType::ModelResponse,
                    timestamp: ts,
                    input_tokens: in_t,
                    output_tokens: out_t,
                    cached_input_tokens: cr_t,
                    cache_write_input_tokens: cw_t,
                    cached_output_tokens: None,
                    tool_name: None,
                    tool_origin: None,
                    tool_success: None,
                    retry_number: None,
                    duration_ms: parse_opt_f64(obj, "duration_ms")?,
                    currency: None,
                    cost_micros: None,
                    cost_is_estimate: None,
                    cost_trust_boundary: None,
                    error_code: None,
                    evidence_level,
                    source_adapter: self.adapter_id().to_string(),
                    idempotency_key: None,
                    session_status: None,
                };
                resp_ev.validate()?;
                events.push(resp_ev);

                // Extract tool_use metadata ONLY — `input` arguments, `text`, and `thinking`
                // are intentionally discarded without ever entering storage structs.
                if let Some(blocks) = msg.get("content").and_then(|v| v.as_array()) {
                    for blk in blocks {
                        let Some(b) = blk.as_object() else {
                            continue;
                        };
                        if b.get("type").and_then(|v| v.as_str()) == Some("tool_use") {
                            let tid = b
                                .get("id")
                                .and_then(|v| v.as_str())
                                .ok_or_else(|| "tool_use block requires 'id'".to_string())?;
                            let tname = b
                                .get("name")
                                .and_then(|v| v.as_str())
                                .ok_or_else(|| "tool_use block requires 'name'".to_string())?;
                            let origin = classify_claude_tool_origin(tname);
                            let tc = AgentTelemetryEvent {
                                schema_version: AGENT_TELEMETRY_SCHEMA_VERSION.to_string(),
                                event_id: tid.to_string(),
                                session_id: sid.clone(),
                                parent_event_id: Some(resp_event_id.clone()),
                                request_id: Some(msg_id.to_string()),
                                provider: Some(parse_provider(obj)),
                                model: model.clone(),
                                event_type: AgentEventType::AgentToolCall,
                                timestamp: ts,
                                input_tokens: None,
                                output_tokens: None,
                                cached_input_tokens: None,
                                cache_write_input_tokens: None,
                                cached_output_tokens: None,
                                tool_name: Some(tname.to_string()),
                                tool_origin: Some(origin.to_string()),
                                tool_success: None,
                                retry_number: None,
                                duration_ms: None,
                                currency: None,
                                cost_micros: None,
                                cost_is_estimate: None,
                                cost_trust_boundary: None,
                                error_code: None,
                                evidence_level: AgentEventEvidence::RuntimeMeasured,
                                source_adapter: self.adapter_id().to_string(),
                                idempotency_key: None,
                                session_status: None,
                            };
                            tc.validate()?;
                            events.push(tc);
                        }
                    }
                }
                Ok(ParseLineOutcome::Events(events))
            }
            "user" => {
                let ts = parse_req_rfc3339(obj)?;
                let sid = parse_req_session_id(obj)?;
                let mut events = Vec::new();
                if let Some(blocks) = obj
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(|v| v.as_array())
                {
                    for blk in blocks {
                        let Some(b) = blk.as_object() else {
                            continue;
                        };
                        if b.get("type").and_then(|v| v.as_str()) == Some("tool_result") {
                            let tuid =
                                b.get("tool_use_id")
                                    .and_then(|v| v.as_str())
                                    .ok_or_else(|| {
                                        "tool_result block requires 'tool_use_id'".to_string()
                                    })?;
                            let is_err = b.get("is_error").and_then(|v| v.as_bool());
                            let tr = AgentTelemetryEvent {
                                schema_version: AGENT_TELEMETRY_SCHEMA_VERSION.to_string(),
                                event_id: format!("{tuid}:result"),
                                session_id: sid.clone(),
                                parent_event_id: Some(tuid.to_string()),
                                request_id: None,
                                provider: None,
                                model: None,
                                event_type: AgentEventType::AgentToolResult,
                                timestamp: ts,
                                input_tokens: None,
                                output_tokens: None,
                                cached_input_tokens: None,
                                cache_write_input_tokens: None,
                                cached_output_tokens: None,
                                tool_name: None,
                                tool_origin: None,
                                tool_success: is_err.map(|e| !e),
                                retry_number: None,
                                duration_ms: None,
                                currency: None,
                                cost_micros: None,
                                cost_is_estimate: None,
                                cost_trust_boundary: None,
                                error_code: if is_err == Some(true) {
                                    Some("TOOL_ERROR".to_string())
                                } else {
                                    None
                                },
                                evidence_level: AgentEventEvidence::RuntimeMeasured,
                                source_adapter: self.adapter_id().to_string(),
                                idempotency_key: None,
                                session_status: None,
                            };
                            tr.validate()?;
                            events.push(tr);
                        }
                    }
                }
                if events.is_empty() {
                    Ok(ParseLineOutcome::Ignored {
                        reason:
                            "user message contained no tool_result blocks (prompt text discarded)"
                                .into(),
                    })
                } else {
                    Ok(ParseLineOutcome::Events(events))
                }
            }
            "error" => {
                let ts = parse_req_rfc3339(obj)?;
                let sid = parse_req_session_id(obj)?;
                let req_id = obj
                    .get("request_id")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let ev_id = match &req_id {
                    Some(r) => format!("{sid}:{r}:error"),
                    None => format!("{sid}:error:{}", ts.timestamp_millis()),
                };
                let err_code = obj
                    .get("error_code")
                    .and_then(|v| v.as_str())
                    .unwrap_or("MODEL_ERROR");
                let mut ev = AgentTelemetryEvent {
                    schema_version: AGENT_TELEMETRY_SCHEMA_VERSION.to_string(),
                    event_id: ev_id,
                    session_id: sid,
                    parent_event_id: None,
                    request_id: req_id,
                    provider: Some(parse_provider(obj)),
                    model: obj.get("model").and_then(|v| v.as_str()).map(String::from),
                    event_type: AgentEventType::ModelError,
                    timestamp: ts,
                    input_tokens: None,
                    output_tokens: None,
                    cached_input_tokens: None,
                    cache_write_input_tokens: None,
                    cached_output_tokens: None,
                    tool_name: None,
                    tool_origin: None,
                    tool_success: None,
                    retry_number: None,
                    duration_ms: parse_opt_f64(obj, "duration_ms")?,
                    currency: None,
                    cost_micros: None,
                    cost_is_estimate: None,
                    cost_trust_boundary: None,
                    error_code: Some(redact_diagnostic(err_code)),
                    evidence_level: AgentEventEvidence::RuntimeMeasured,
                    source_adapter: self.adapter_id().to_string(),
                    idempotency_key: None,
                    session_status: None,
                };
                ev.sanitize_for_storage();
                ev.validate()?;
                Ok(ParseLineOutcome::Events(vec![ev]))
            }
            "result" => {
                let ts = parse_req_rfc3339(obj)?;
                let sid = parse_req_session_id(obj)?;
                let is_error = obj
                    .get("is_error")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let subtype = obj.get("subtype").and_then(|v| v.as_str()).unwrap_or("");
                let status = if is_error || subtype.starts_with("error") {
                    SessionStatus::Incomplete
                } else if subtype == "success" {
                    SessionStatus::Completed
                } else {
                    SessionStatus::Partial
                };
                // Claude Code CLI `total_cost_usd` is a client-computed estimate, NOT an invoice.
                // Parse the raw JSON token slice BEFORE Value's IEEE-754 float coercion to prevent
                // precision drift, silent truncation, or hidden scientific notation.
                let (currency, cost_micros, cost_is_estimate) = match obj.get("total_cost_usd") {
                    None | Some(Value::Null) => (None, None, None),
                    Some(Value::String(s)) => (
                        Some("USD".to_string()),
                        Some(parse_decimal_usd_str_to_micros(s)?),
                        Some(true),
                    ),
                    Some(Value::Number(_)) => {
                        let raw_num = extract_raw_top_level_json_token(line, "total_cost_usd")
                            .ok_or_else(|| {
                                "Unable to verify raw decimal total_cost_usd token".to_string()
                            })?;
                        (
                            Some("USD".to_string()),
                            Some(parse_decimal_usd_str_to_micros(raw_num)?),
                            Some(true),
                        )
                    }
                    Some(_) => {
                        return Err("total_cost_usd must be a decimal number or string".into());
                    }
                };
                let ev = AgentTelemetryEvent {
                    schema_version: AGENT_TELEMETRY_SCHEMA_VERSION.to_string(),
                    event_id: format!("{sid}:result"),
                    session_id: sid,
                    parent_event_id: None,
                    request_id: None,
                    provider: if cost_micros.is_some() {
                        Some(parse_provider(obj))
                    } else {
                        None
                    },
                    model: None,
                    event_type: AgentEventType::SessionEnd,
                    timestamp: ts,
                    input_tokens: None,
                    output_tokens: None,
                    cached_input_tokens: None,
                    cache_write_input_tokens: None,
                    cached_output_tokens: None,
                    tool_name: None,
                    tool_origin: None,
                    tool_success: None,
                    retry_number: None,
                    duration_ms: parse_opt_f64(obj, "duration_ms")?,
                    currency,
                    cost_micros,
                    cost_is_estimate,
                    cost_trust_boundary: None,
                    error_code: if is_error {
                        Some(redact_diagnostic(
                            obj.get("error_code")
                                .and_then(|v| v.as_str())
                                .unwrap_or("RESULT_ERROR"),
                        ))
                    } else {
                        None
                    },
                    evidence_level: AgentEventEvidence::RuntimeMeasured,
                    source_adapter: self.adapter_id().to_string(),
                    idempotency_key: None,
                    session_status: Some(status),
                };
                ev.validate()?;
                Ok(ParseLineOutcome::Events(vec![ev]))
            }
            other => Ok(ParseLineOutcome::Ignored {
                reason: format!("unmapped Claude Code event type '{other}'"),
            }),
        }
    }
}

/// Resolve an implemented adapter by ID (fails closed for unsupported/unverifiable IDs).
pub fn resolve_implemented_adapter(adapter_id: &str) -> Result<Box<dyn AgentAdapter>, String> {
    match adapter_id.trim().to_ascii_lowercase().as_str() {
        "claude-code" => Ok(Box::new(ClaudeCodeAdapter)),
        "canonical" => Ok(Box::new(CanonicalAdapter)),
        other => {
            if let Some(desc) = find_adapter_descriptor(other) {
                Err(format!(
                    "Adapter '{}' is not implemented (status: {}; {}).",
                    desc.adapter_id,
                    desc.support_status.as_str(),
                    desc.limitations
                ))
            } else {
                Err(format!(
                    "Unknown agent adapter '{other}'. Run `engram insights adapters` to list supported adapters."
                ))
            }
        }
    }
}

/// Bounded line reader preventing OOM on oversized lines (> `max_bytes`).
pub fn read_bounded_line(
    reader: &mut impl BufRead,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> Result<Option<String>, String> {
    buf.clear();
    let mut total = 0usize;
    loop {
        let chunk = reader
            .fill_buf()
            .map_err(|e| redact_diagnostic(&format!("I/O error reading event stream: {e}")))?;
        if chunk.is_empty() {
            if total == 0 {
                return Ok(None);
            }
            break;
        }
        if let Some(nl_pos) = chunk.iter().position(|&b| b == b'\n') {
            let take = nl_pos + 1;
            if total + nl_pos > max_bytes {
                reader.consume(take);
                return Err(format!(
                    "Event line exceeds MAX_AGENT_EVENT_BYTES ({max_bytes} bytes)"
                ));
            }
            buf.extend_from_slice(&chunk[..nl_pos]);
            reader.consume(take);
            break;
        } else {
            let len = chunk.len();
            if total + len > max_bytes {
                // Drain remainder of oversized line so caller can continue safely if desired.
                reader.consume(len);
                loop {
                    let rest = reader.fill_buf().map_err(|e| {
                        redact_diagnostic(&format!("I/O error draining oversized line: {e}"))
                    })?;
                    if rest.is_empty() {
                        break;
                    }
                    if let Some(pos) = rest.iter().position(|&b| b == b'\n') {
                        reader.consume(pos + 1);
                        break;
                    }
                    let rlen = rest.len();
                    reader.consume(rlen);
                }
                return Err(format!(
                    "Event line exceeds MAX_AGENT_EVENT_BYTES ({max_bytes} bytes)"
                ));
            }
            buf.extend_from_slice(chunk);
            total += len;
            reader.consume(len);
        }
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    String::from_utf8(std::mem::take(buf))
        .map(Some)
        .map_err(|_| "Event line is not valid UTF-8".into())
}

/// Result summary for a local JSONL ingestion run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentIngestReport {
    pub schema_version: String,
    pub adapter_id: String,
    pub lines_read: u64,
    pub accepted_events: u64,
    pub duplicate_events: u64,
    pub ignored_lines: u64,
    pub rejected_lines: u64,
    pub errors: Vec<String>,
}

/// Summary returned by `engram insights adapter purge --confirm`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentPurgeReport {
    pub deleted_events: usize,
    pub deleted_ingest_runs: usize,
}
