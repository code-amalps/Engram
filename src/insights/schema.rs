//! Unified canonical schemas for Engram Efficiency Insights (Phase 1).
//!
//! # Key Semantic Distinctions
//! - **Conversation turn** != **logical model request** != **network attempt** != **model round trip**.
//!   One logical model request can trigger multiple network attempts (retries).
//! - **Engram MCP call** != **other MCP call** != **non-MCP agent tool call**.
//!   An MCP server cannot claim visibility into external agent tool calls unless
//!   `host_instrumented` is `true` and all three disjoint counts are supplied.
//! - **Excluded context tokens** are a diagnostic budget metric, never direct proof of
//!   tokens saved.
//! - **Provider usage** (`PROVIDER_VERIFIED`) != **invoice-verified billing**.
//! - **Estimated cost** != **provider-reported cost** != **provider-billed cost**.

use crate::empirical_live::budget::MicroDollars;
use crate::insights::evidence::{
    EvidenceLevel, InsightsError, MeasurementSource, MetricRecord, MetricValue, UnavailableReason,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// Provider identifier for usage normalization and pricing provenance.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Anthropic,
    OpenAi,
    Other(String),
}

impl ProviderKind {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Anthropic => "anthropic",
            Self::OpenAi => "openai",
            Self::Other(s) => s.as_str(),
        }
    }
}

/// Lifecycle state of a measured session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Active,
    Completed,
    Partial,
    Incomplete,
    InfrastructureFailure,
    Cancelled,
}

impl SessionStatus {
    pub const fn is_complete(self) -> bool {
        matches!(self, Self::Completed)
    }
}

/// Disjoint request lifecycle counts distinguishing turns, requests, attempts, retries, and round trips.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestLifecycleCounts {
    /// Human <-> assistant conversational exchanges.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_turns: Option<u64>,
    /// Logical LLM completion invocations (excluding retries of the same request).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logical_model_requests: Option<u64>,
    /// Actual transport/network attempts observed (includes retries).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_attempts: Option<u64>,
    /// Explicit retry count (`network_attempts - logical_model_requests` when both observed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retries: Option<u64>,
    /// Logical or transport requests that ended in failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_requests: Option<u64>,
    /// Complete request -> tool-call -> follow-up model cycles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_round_trips: Option<u64>,
}

impl RequestLifecycleCounts {
    /// Validate internal consistency of observed lifecycle counts.
    pub fn validate(&self) -> Result<(), InsightsError> {
        if let (Some(logical), Some(attempts)) =
            (self.logical_model_requests, self.network_attempts)
        {
            if attempts < logical {
                return Err(InsightsError::InvalidTokenTelemetry(format!(
                    "network_attempts ({attempts}) cannot be less than logical_model_requests ({logical})"
                )));
            }
            if let Some(retries) = self.retries {
                let expected = attempts - logical;
                if retries != expected {
                    return Err(InsightsError::InvalidTokenTelemetry(format!(
                        "retries ({retries}) does not equal network_attempts ({attempts}) - logical_model_requests ({logical}) = {expected}"
                    )));
                }
            }
        }
        if let (Some(retries), Some(attempts)) = (self.retries, self.network_attempts)
            && retries > attempts
        {
            return Err(InsightsError::InvalidTokenTelemetry(format!(
                "retries ({retries}) cannot exceed network_attempts ({attempts})"
            )));
        }
        if let (Some(failed), Some(attempts)) = (self.failed_requests, self.network_attempts)
            && failed > attempts
        {
            return Err(InsightsError::InvalidTokenTelemetry(format!(
                "failed_requests ({failed}) cannot exceed network_attempts ({attempts})"
            )));
        }
        Ok(())
    }

    /// Derive retries only when both `logical_model_requests` and `network_attempts` are observed.
    pub fn derived_retries(&self) -> Option<u64> {
        if let Some(r) = self.retries {
            return Some(r);
        }
        match (self.logical_model_requests, self.network_attempts) {
            (Some(logical), Some(attempts)) if attempts >= logical => Some(attempts - logical),
            _ => None,
        }
    }
}

/// Disjoint tool invocation counts distinguishing Engram MCP, other MCP, and non-MCP calls.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallCounts {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engram_mcp_calls: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_mcp_calls: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub non_mcp_tool_calls: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_tool_calls: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retried_tool_calls: Option<u64>,
    /// True only when a host runtime/adapter actually observes all external tool invocations.
    #[serde(default)]
    pub host_instrumented: bool,
}

impl ToolCallCounts {
    /// Compute total agent tool calls strictly when the host runtime is instrumented
    /// and all three disjoint tool categories are present.
    pub fn total_agent_tool_calls(
        &self,
        adapter_id: &str,
        measured_at: Option<DateTime<Utc>>,
    ) -> MetricRecord<u64> {
        let source = MeasurementSource::runtime_observer(adapter_id)
            .unwrap_or_else(|_| MeasurementSource::unavailable("missing_adapter_id"));
        if !self.host_instrumented {
            return MetricRecord::unavailable(
                UnavailableReason::UnsupportedMetric,
                Some(
                    "External agent tool calls are not observable without host runtime instrumentation"
                        .to_string(),
                ),
                EvidenceLevel::RuntimeMeasured,
                source,
                measured_at,
            );
        }
        match (
            self.engram_mcp_calls,
            self.other_mcp_calls,
            self.non_mcp_tool_calls,
        ) {
            (Some(e), Some(o), Some(n)) => match e.checked_add(o).and_then(|s| s.checked_add(n)) {
                Some(total) => MetricRecord::available(
                    total,
                    EvidenceLevel::RuntimeMeasured,
                    source,
                    measured_at,
                )
                .unwrap_or_else(|_| {
                    MetricRecord::unavailable(
                        UnavailableReason::UnsupportedMetric,
                        Some("Missing adapter_id provenance".to_string()),
                        EvidenceLevel::RuntimeMeasured,
                        MeasurementSource::unavailable("missing_adapter_id"),
                        measured_at,
                    )
                }),
                None => MetricRecord::unavailable(
                    UnavailableReason::ArithmeticOverflow,
                    Some("Overflow summing disjoint tool call categories".to_string()),
                    EvidenceLevel::RuntimeMeasured,
                    source,
                    measured_at,
                ),
            },
            _ => MetricRecord::unavailable(
                UnavailableReason::UnsupportedMetric,
                Some(
                    "Incomplete tool-call categories; cannot compute total agent tool calls without assuming missing buckets are zero"
                        .to_string(),
                ),
                EvidenceLevel::RuntimeMeasured,
                source,
                measured_at,
            ),
        }
    }
}

/// Separation between retrieved context, excluded budget diagnostics, and Engram overhead.
///
/// `excluded_context_tokens` is strictly diagnostic and MUST NOT be counted as saved tokens.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContextTokenBreakdown {
    pub retrieved_context_tokens: MetricRecord<u64>,
    pub excluded_context_tokens: MetricRecord<u64>,
    pub instruction_overhead_tokens: MetricRecord<u64>,
    pub wire_overhead_tokens: MetricRecord<u64>,
}

/// Canonical unified token usage contract preserving disjoint buckets and missing fields.
///
/// Unlike legacy `empirical::TokenUsage` (which coerces required fields to `u64` and mixes
/// cache-subset assumptions with disjoint provider semantics), every numeric bucket here is
/// `Option<u64>` and tracks provider-reported totals separately from derived totals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonicalTokenUsage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<ProviderKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_id: Option<String>,
    pub evidence_level: EvidenceLevel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokenizer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokenizer_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokenizer_is_exact: Option<bool>,
    /// Input tokens billed at uncached base rate (disjoint from cache read/write).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncached_input_tokens: Option<u64>,
    /// Input tokens read from prompt cache (disjoint from uncached and cache write).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_input_tokens: Option<u64>,
    /// Input tokens written into prompt cache (disjoint from uncached and cache read).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_input_tokens: Option<u64>,
    /// Completion / output tokens generated by the model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    /// Input token total reported verbatim by the provider (e.g., OpenAI `prompt_tokens`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_reported_total_input_tokens: Option<u64>,
    /// Input token total explicitly derived from disjoint buckets when valid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derived_total_input_tokens: Option<u64>,
    /// Grand total tokens reported verbatim by the provider (e.g., OpenAI `total_tokens`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_reported_total_tokens: Option<u64>,
    /// Allowlisted numeric usage fields retained verbatim (never prompts, text, or secrets).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_usage_metadata: Option<BTreeMap<String, u64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_at: Option<DateTime<Utc>>,
}

impl CanonicalTokenUsage {
    /// Return the effective total input tokens without fabricating missing values.
    /// Prefers `derived_total_input_tokens`, falling back to `provider_reported_total_input_tokens`.
    pub fn effective_total_input_tokens(&self) -> MetricValue<u64> {
        if let Some(total) = self.derived_total_input_tokens {
            return MetricValue::available(total);
        }
        if let Some(total) = self.provider_reported_total_input_tokens {
            return MetricValue::available(total);
        }
        let reason = match self.evidence_level {
            EvidenceLevel::LocallyTokenized => UnavailableReason::MissingTokenizer,
            _ => UnavailableReason::MissingProviderTelemetry,
        };
        MetricValue::unavailable(
            reason,
            Some("Neither derived nor provider-reported total input tokens are available".into()),
        )
    }

    /// Return total billed tokens (`effective_total_input_tokens + output_tokens`),
    /// returning `Unavailable` if either input or output is missing.
    pub fn effective_total_billed_tokens(&self) -> MetricValue<u64> {
        let missing_reason = match self.evidence_level {
            EvidenceLevel::LocallyTokenized => UnavailableReason::MissingTokenizer,
            _ => UnavailableReason::MissingProviderTelemetry,
        };
        match (self.effective_total_input_tokens(), self.output_tokens) {
            (MetricValue::Available { value: inp }, Some(out)) => match inp.checked_add(out) {
                Some(total) => MetricValue::available(total),
                None => MetricValue::unavailable(
                    UnavailableReason::ArithmeticOverflow,
                    Some("Overflow computing effective_total_billed_tokens".into()),
                ),
            },
            (MetricValue::Unavailable { reason, detail }, _) => {
                MetricValue::unavailable(reason, detail)
            }
            (_, None) => MetricValue::unavailable(
                missing_reason,
                Some("Output tokens are required to compute total billed tokens".into()),
            ),
        }
    }

    /// Build a provenance [`MeasurementSource`] reflecting this usage record accurately.
    pub fn measurement_source(&self) -> MeasurementSource {
        match self.evidence_level {
            EvidenceLevel::ProviderVerified => MeasurementSource {
                kind: "provider_response".to_string(),
                provider: self.provider.as_ref().map(|p| p.as_str().to_string()),
                model_id: self.model_id.clone(),
                tokenizer_id: None,
                tokenizer_version: None,
                is_exact: None,
                response_id: self.response_id.clone(),
                adapter_id: None,
                invoice_verified: false,
            },
            EvidenceLevel::LocallyTokenized => MeasurementSource {
                kind: "local_tokenizer".to_string(),
                provider: self.provider.as_ref().map(|p| p.as_str().to_string()),
                model_id: self.model_id.clone(),
                tokenizer_id: self.tokenizer_id.clone(),
                tokenizer_version: self.tokenizer_version.clone(),
                is_exact: self.tokenizer_is_exact,
                response_id: None,
                adapter_id: None,
                invoice_verified: false,
            },
            other => MeasurementSource::unavailable(other.as_str()),
        }
    }

    /// Validate token bucket integrity, overflow safety, and evidence-level provenance.
    pub fn validate(&self) -> Result<(), InsightsError> {
        match self.evidence_level {
            EvidenceLevel::ProviderVerified => {
                match &self.provider {
                    None => return Err(InsightsError::MissingProvenanceField("provider")),
                    Some(p) if p.as_str().trim().is_empty() => {
                        return Err(InsightsError::MissingProvenanceField("provider"));
                    }
                    Some(_) => {}
                }
                if self.model_id.as_deref().unwrap_or("").trim().is_empty() {
                    return Err(InsightsError::MissingProvenanceField("model_id"));
                }
                if self.tokenizer_id.is_some()
                    || self.tokenizer_version.is_some()
                    || self.tokenizer_is_exact.is_some()
                {
                    return Err(InsightsError::EvidenceLevelMismatch {
                        expected: EvidenceLevel::ProviderVerified,
                        actual: EvidenceLevel::LocallyTokenized,
                    });
                }
            }
            EvidenceLevel::LocallyTokenized => {
                if self.tokenizer_id.as_deref().unwrap_or("").trim().is_empty() {
                    return Err(InsightsError::MissingProvenanceField("tokenizer_id"));
                }
                if self
                    .tokenizer_version
                    .as_deref()
                    .unwrap_or("")
                    .trim()
                    .is_empty()
                {
                    return Err(InsightsError::MissingProvenanceField("tokenizer_version"));
                }
                if self.tokenizer_is_exact.is_none() {
                    return Err(InsightsError::MissingProvenanceField("tokenizer_is_exact"));
                }
                if self.provider_reported_total_input_tokens.is_some()
                    || self.provider_reported_total_tokens.is_some()
                    || self.response_id.is_some()
                    || self.cache_read_input_tokens.is_some()
                    || self.cache_write_input_tokens.is_some()
                    || self.raw_usage_metadata.is_some()
                {
                    return Err(InsightsError::EvidenceLevelMismatch {
                        expected: EvidenceLevel::LocallyTokenized,
                        actual: EvidenceLevel::ProviderVerified,
                    });
                }
                if self
                    .provider
                    .as_ref()
                    .is_some_and(|p| p.as_str().trim().is_empty())
                {
                    return Err(InsightsError::MissingProvenanceField("provider"));
                }
                if self
                    .model_id
                    .as_deref()
                    .is_some_and(|m| m.trim().is_empty())
                {
                    return Err(InsightsError::MissingProvenanceField("model_id"));
                }
            }
            other => {
                return Err(InsightsError::EvidenceLevelMismatch {
                    expected: EvidenceLevel::ProviderVerified,
                    actual: other,
                });
            }
        }

        // Enforce overflow safety and partial-bucket bounds for ANY subset of buckets.
        let partial_sum = self
            .uncached_input_tokens
            .unwrap_or(0)
            .checked_add(self.cache_read_input_tokens.unwrap_or(0))
            .and_then(|s| s.checked_add(self.cache_write_input_tokens.unwrap_or(0)))
            .ok_or(InsightsError::ArithmeticOverflow("disjoint input buckets"))?;

        let all_three_present = self.uncached_input_tokens.is_some()
            && self.cache_read_input_tokens.is_some()
            && self.cache_write_input_tokens.is_some();

        if let Some(derived) = self.derived_total_input_tokens {
            if self.uncached_input_tokens.is_none() {
                return Err(InsightsError::InvalidTokenTelemetry(format!(
                    "derived_total_input_tokens ({derived}) cannot be set when uncached_input_tokens is None"
                )));
            }
            if derived != partial_sum {
                return Err(InsightsError::InvalidTokenTelemetry(format!(
                    "derived_total_input_tokens ({derived}) != input bucket sum ({partial_sum})"
                )));
            }
        }
        if let Some(reported) = self.provider_reported_total_input_tokens {
            if all_three_present && reported != partial_sum {
                return Err(InsightsError::InvalidTokenTelemetry(format!(
                    "provider_reported_total_input_tokens ({reported}) != disjoint sum ({partial_sum})"
                )));
            }
            if !all_three_present && partial_sum > reported {
                return Err(InsightsError::InvalidTokenTelemetry(format!(
                    "partial input buckets ({partial_sum}) exceed provider_reported_total_input_tokens ({reported})"
                )));
            }
        }

        // If derived and provider totals both exist, they must agree.
        if let (Some(derived), Some(reported)) = (
            self.derived_total_input_tokens,
            self.provider_reported_total_input_tokens,
        ) && derived != reported
        {
            return Err(InsightsError::InvalidTokenTelemetry(format!(
                "derived_total_input_tokens ({derived}) != provider_reported_total_input_tokens ({reported})"
            )));
        }

        // If total input, output, and provider_reported_total_tokens are all known, enforce equality.
        if let (Some(total_in), Some(out), Some(grand)) = (
            self.effective_total_input_tokens().as_option().copied(),
            self.output_tokens,
            self.provider_reported_total_tokens,
        ) {
            let expected = total_in
                .checked_add(out)
                .ok_or(InsightsError::ArithmeticOverflow("total input + output"))?;
            if grand != expected {
                return Err(InsightsError::InvalidTokenTelemetry(format!(
                    "provider_reported_total_tokens ({grand}) != total_input ({total_in}) + output ({out}) = {expected}"
                )));
            }
        }

        Ok(())
    }

    /// Deserialize a [`CanonicalTokenUsage`] from JSON and immediately validate all
    /// bucket and provenance invariants.
    pub fn from_json_validated(json: &str) -> Result<Self, InsightsError> {
        let parsed: Self = serde_json::from_str(json)
            .map_err(|e| InsightsError::InvalidTokenTelemetry(format!("Invalid JSON: {e}")))?;
        parsed.validate()?;
        Ok(parsed)
    }

    /// Construct a `MetricRecord<u64>` for effective total input tokens.
    pub fn total_input_metric(&self) -> MetricRecord<u64> {
        let src = self.measurement_source();
        match self.effective_total_input_tokens() {
            MetricValue::Available { value } => {
                MetricRecord::available(value, self.evidence_level, src, self.measured_at)
                    .unwrap_or_else(|e| {
                        MetricRecord::unavailable(
                            UnavailableReason::InvalidTokenTelemetry,
                            Some(e.to_string()),
                            self.evidence_level,
                            self.measurement_source(),
                            self.measured_at,
                        )
                    })
            }
            MetricValue::Unavailable { reason, detail } => MetricRecord::unavailable(
                reason,
                detail,
                self.evidence_level,
                src,
                self.measured_at,
            ),
        }
    }

    /// Adapt legacy `crate::empirical::TokenUsage` without inventing missing cache buckets.
    pub fn from_legacy_empirical_usage(
        usage: &crate::empirical::TokenUsage,
        provider: ProviderKind,
        model_id: impl Into<String>,
        response_id: Option<String>,
        measured_at: Option<DateTime<Utc>>,
    ) -> Result<Self, InsightsError> {
        usage
            .validate_consistency()
            .map_err(|e| InsightsError::InvalidTokenTelemetry(e.to_string()))?;

        let cache_read = usage.cached_input_tokens;
        let cache_write = usage.cache_creation_input_tokens;
        let (uncached, derived_total) = match (cache_read, cache_write) {
            (Some(r), Some(w)) => {
                let cached_sum = r
                    .checked_add(w)
                    .ok_or(InsightsError::ArithmeticOverflow("legacy cache buckets"))?;
                if cached_sum > usage.prompt_tokens {
                    return Err(InsightsError::InvalidTokenTelemetry(format!(
                        "cached ({r}) + cache_creation ({w}) exceeds prompt_tokens ({})",
                        usage.prompt_tokens
                    )));
                }
                (
                    Some(usage.prompt_tokens - cached_sum),
                    Some(usage.prompt_tokens),
                )
            }
            _ => (None, None),
        };

        let out = Self {
            provider: Some(provider),
            model_id: Some(model_id.into()),
            response_id,
            evidence_level: EvidenceLevel::ProviderVerified,
            tokenizer_id: None,
            tokenizer_version: None,
            tokenizer_is_exact: None,
            uncached_input_tokens: uncached,
            cache_read_input_tokens: cache_read,
            cache_write_input_tokens: cache_write,
            output_tokens: Some(usage.completion_tokens),
            provider_reported_total_input_tokens: Some(usage.prompt_tokens),
            derived_total_input_tokens: derived_total,
            provider_reported_total_tokens: Some(usage.total_tokens),
            raw_usage_metadata: None,
            measured_at,
        };
        out.validate()?;
        Ok(out)
    }

    /// Adapt `crate::empirical_live::schema::TokenUsage` without inventing missing fields.
    pub fn from_empirical_live_usage(
        usage: &crate::empirical_live::schema::TokenUsage,
        provider: ProviderKind,
        model_id: impl Into<String>,
        response_id: Option<String>,
        measured_at: Option<DateTime<Utc>>,
    ) -> Result<Self, InsightsError> {
        usage
            .validate()
            .map_err(|e| InsightsError::InvalidTokenTelemetry(e.to_string()))?;

        let (uncached, derived_total) = match (
            usage.prompt_tokens,
            usage.cached_input_tokens,
            usage.cache_write_tokens,
        ) {
            (Some(p), Some(r), Some(w)) => {
                let cached_sum = r
                    .checked_add(w)
                    .ok_or(InsightsError::ArithmeticOverflow("live cache buckets"))?;
                if cached_sum > p {
                    return Err(InsightsError::InvalidTokenTelemetry(format!(
                        "cached ({r}) + cache_write ({w}) exceeds prompt_tokens ({p})"
                    )));
                }
                (Some(p - cached_sum), Some(p))
            }
            _ => (None, None),
        };

        let out = Self {
            provider: Some(provider),
            model_id: Some(model_id.into()),
            response_id,
            evidence_level: EvidenceLevel::ProviderVerified,
            tokenizer_id: None,
            tokenizer_version: None,
            tokenizer_is_exact: None,
            uncached_input_tokens: uncached,
            cache_read_input_tokens: usage.cached_input_tokens,
            cache_write_input_tokens: usage.cache_write_tokens,
            output_tokens: usage.completion_tokens,
            provider_reported_total_input_tokens: usage.prompt_tokens,
            derived_total_input_tokens: derived_total,
            provider_reported_total_tokens: usage.total_tokens,
            raw_usage_metadata: None,
            measured_at,
        };
        out.validate()?;
        Ok(out)
    }

    /// Construct a `LOCALLY_TOKENIZED` usage record with mandatory tokenizer provenance.
    pub fn locally_tokenized(
        tokenizer_id: impl Into<String>,
        tokenizer_version: impl Into<String>,
        is_exact: bool,
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
        measured_at: Option<DateTime<Utc>>,
    ) -> Result<Self, InsightsError> {
        let out = Self {
            provider: None,
            model_id: None,
            response_id: None,
            evidence_level: EvidenceLevel::LocallyTokenized,
            tokenizer_id: Some(tokenizer_id.into()),
            tokenizer_version: Some(tokenizer_version.into()),
            tokenizer_is_exact: Some(is_exact),
            uncached_input_tokens: input_tokens,
            cache_read_input_tokens: None,
            cache_write_input_tokens: None,
            output_tokens,
            provider_reported_total_input_tokens: None,
            derived_total_input_tokens: input_tokens,
            provider_reported_total_tokens: None,
            raw_usage_metadata: None,
            measured_at,
        };
        out.validate()?;
        Ok(out)
    }
}

fn read_optional_u64(
    obj: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<u64>, InsightsError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_u64().map(Some).ok_or_else(|| {
            InsightsError::InvalidTokenTelemetry(format!(
                "Field '{key}' must be a non-negative integer"
            ))
        }),
    }
}

fn read_optional_u64_strict(
    obj: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<u64>, InsightsError> {
    match obj.get(key) {
        None => Ok(None),
        Some(Value::Null) => Err(InsightsError::InvalidTokenTelemetry(format!(
            "Field '{key}' is explicitly null; omit absent optional fields rather than emitting null"
        ))),
        Some(v) => v.as_u64().map(Some).ok_or_else(|| {
            InsightsError::InvalidTokenTelemetry(format!(
                "Field '{key}' must be a non-negative integer"
            ))
        }),
    }
}

/// Normalize Anthropic Messages API `usage` JSON into disjoint input buckets.
///
/// Anthropic semantics:
/// - `input_tokens`: uncached, non-cache-write input tokens.
/// - `cache_read_input_tokens`: tokens read from cache (disjoint from `input_tokens`).
/// - `cache_creation_input_tokens`: tokens written into cache (disjoint from both).
/// - `output_tokens`: generated tokens.
///
/// Explicit JSON `null` values are rejected instead of coerced to `0`. Omitted optional
/// cache fields stay `None` on the struct; `derived_total_input_tokens` sums `input_tokens`
/// plus any explicitly present cache buckets per Anthropic's Messages API omission contract.
pub fn normalize_anthropic_usage(
    usage_json: &Value,
    model_id: impl Into<String>,
    response_id: Option<String>,
    measured_at: Option<DateTime<Utc>>,
) -> Result<CanonicalTokenUsage, InsightsError> {
    let obj = usage_json.as_object().ok_or_else(|| {
        InsightsError::InvalidTokenTelemetry("Anthropic usage must be a JSON object".into())
    })?;

    let uncached = read_optional_u64_strict(obj, "input_tokens")?;
    let cache_read = read_optional_u64_strict(obj, "cache_read_input_tokens")?;
    let cache_write = read_optional_u64_strict(obj, "cache_creation_input_tokens")?;
    let output = read_optional_u64_strict(obj, "output_tokens")?;

    let derived_total_input = match uncached {
        Some(u) => {
            let total = u
                .checked_add(cache_read.unwrap_or(0))
                .and_then(|s| s.checked_add(cache_write.unwrap_or(0)))
                .ok_or(InsightsError::ArithmeticOverflow("Anthropic total input"))?;
            Some(total)
        }
        None => None,
    };

    // Retain allowlisted numeric usage keys only (reusing already-parsed values).
    let mut raw = BTreeMap::new();
    for (key, val) in [
        ("input_tokens", uncached),
        ("cache_read_input_tokens", cache_read),
        ("cache_creation_input_tokens", cache_write),
        ("output_tokens", output),
    ] {
        if let Some(v) = val {
            raw.insert(key.to_string(), v);
        }
    }

    let usage = CanonicalTokenUsage {
        provider: Some(ProviderKind::Anthropic),
        model_id: Some(model_id.into()),
        response_id,
        evidence_level: EvidenceLevel::ProviderVerified,
        tokenizer_id: None,
        tokenizer_version: None,
        tokenizer_is_exact: None,
        uncached_input_tokens: uncached,
        cache_read_input_tokens: cache_read,
        cache_write_input_tokens: cache_write,
        output_tokens: output,
        provider_reported_total_input_tokens: None,
        derived_total_input_tokens: derived_total_input,
        provider_reported_total_tokens: None,
        raw_usage_metadata: if raw.is_empty() { None } else { Some(raw) },
        measured_at,
    };
    usage.validate()?;
    Ok(usage)
}

/// Normalize OpenAI Chat Completions `usage` JSON.
///
/// OpenAI semantics:
/// - `prompt_tokens`: total input tokens (INCLUDES `prompt_tokens_details.cached_tokens`).
/// - `prompt_tokens_details.cached_tokens`: non-additive subset of `prompt_tokens`.
/// - `completion_tokens`: generated tokens.
/// - `total_tokens`: `prompt_tokens + completion_tokens` when present.
///
/// Preserves missing fields strictly as `None`. `uncached_input_tokens` is derived only
/// when both `prompt_tokens` and `cached_tokens` are explicitly present.
pub fn normalize_openai_usage(
    usage_json: &Value,
    model_id: impl Into<String>,
    response_id: Option<String>,
    measured_at: Option<DateTime<Utc>>,
) -> Result<CanonicalTokenUsage, InsightsError> {
    let obj = usage_json.as_object().ok_or_else(|| {
        InsightsError::InvalidTokenTelemetry("OpenAI usage must be a JSON object".into())
    })?;

    let prompt_tokens = read_optional_u64(obj, "prompt_tokens")?;
    let completion_tokens = read_optional_u64(obj, "completion_tokens")?;
    let reported_total = read_optional_u64(obj, "total_tokens")?;
    let cached_tokens = match obj.get("prompt_tokens_details") {
        None | Some(Value::Null) => None,
        Some(details) => {
            let det_obj = details.as_object().ok_or_else(|| {
                InsightsError::InvalidTokenTelemetry(
                    "OpenAI prompt_tokens_details must be a JSON object".into(),
                )
            })?;
            read_optional_u64(det_obj, "cached_tokens")?
        }
    };

    let (uncached, derived_total_input) = match (prompt_tokens, cached_tokens) {
        (Some(p), Some(c)) => {
            if c > p {
                return Err(InsightsError::InvalidTokenTelemetry(format!(
                    "OpenAI cached_tokens ({c}) exceeds prompt_tokens ({p})"
                )));
            }
            (Some(p - c), Some(p))
        }
        _ => (None, None),
    };

    let mut raw = BTreeMap::new();
    for (k, v) in [
        ("prompt_tokens", prompt_tokens),
        ("completion_tokens", completion_tokens),
        ("total_tokens", reported_total),
        ("prompt_tokens_details.cached_tokens", cached_tokens),
    ] {
        if let Some(n) = v {
            raw.insert(k.to_string(), n);
        }
    }

    let usage = CanonicalTokenUsage {
        provider: Some(ProviderKind::OpenAi),
        model_id: Some(model_id.into()),
        response_id,
        evidence_level: EvidenceLevel::ProviderVerified,
        tokenizer_id: None,
        tokenizer_version: None,
        tokenizer_is_exact: None,
        uncached_input_tokens: uncached,
        cache_read_input_tokens: cached_tokens,
        cache_write_input_tokens: None,
        output_tokens: completion_tokens,
        provider_reported_total_input_tokens: prompt_tokens,
        derived_total_input_tokens: derived_total_input,
        provider_reported_total_tokens: reported_total,
        raw_usage_metadata: if raw.is_empty() { None } else { Some(raw) },
        measured_at,
    };
    usage.validate()?;
    Ok(usage)
}

/// Pricing tier classification for a model pricing snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PricingCategory {
    Standard,
    Batch,
    Priority,
    Cached,
}

/// Explicit policy for handling nonzero cache buckets when a specific cache rate is absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CacheRateFallbackPolicy {
    /// Fail closed: return `Unavailable(MissingPricingRate)` when a nonzero cache bucket lacks a rate.
    #[default]
    RequireExplicitRate,
    /// Explicitly bill missing cache rate at `input_cost_per_million`.
    UseInputRate,
}

/// Immutable integer micro-dollar pricing schedule with full provenance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PricingSnapshot {
    pub provider: ProviderKind,
    pub model_id: String,
    pub currency: String,
    pub input_cost_per_million: MicroDollars,
    pub output_cost_per_million: MicroDollars,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_cost_per_million: Option<MicroDollars>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_cost_per_million: Option<MicroDollars>,
    #[serde(default)]
    pub cache_rate_fallback: CacheRateFallbackPolicy,
    /// Authoritative source label or URL (e.g., "anthropic-pricing-page").
    pub source: String,
    /// ISO date string (YYYY-MM-DD) when the pricing schedule was effective.
    pub effective_date: String,
    pub pricing_category: PricingCategory,
}

fn is_valid_iso_date(value: &str) -> bool {
    let d = value.as_bytes();
    if d.len() != 10
        || d[4] != b'-'
        || d[7] != b'-'
        || !d
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
    {
        return false;
    }
    let year: u32 = value[0..4].parse().unwrap_or(0);
    let month: u8 = value[5..7].parse().unwrap_or(0);
    let day: u8 = value[8..10].parse().unwrap_or(0);
    if year == 0 {
        return false;
    }
    let is_leap = (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=max_day).contains(&day)
}

fn is_valid_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn sha256_hex_of_serializable<T: Serialize>(domain: &str, value: &T) -> String {
    let bytes = serde_json::to_vec(value).expect("canonical provenance struct serialization");
    let mut hasher = Sha256::new();
    hasher.update(domain.as_bytes());
    hasher.update(b"\0");
    hasher.update(&bytes);
    format!("{:x}", hasher.finalize())
}

/// Compute a deterministic SHA-256 digest binding a [`CostBreakdown`] to the exact
/// accounting fields of a [`CanonicalTokenUsage`].
pub fn canonical_usage_sha256(usage: &CanonicalTokenUsage) -> String {
    #[derive(Serialize)]
    struct DigestPayload<'a> {
        evidence_level: EvidenceLevel,
        provider: &'a Option<ProviderKind>,
        model_id: &'a Option<String>,
        response_id: &'a Option<String>,
        tokenizer_id: &'a Option<String>,
        tokenizer_version: &'a Option<String>,
        tokenizer_is_exact: &'a Option<bool>,
        uncached_input_tokens: Option<u64>,
        cache_read_input_tokens: Option<u64>,
        cache_write_input_tokens: Option<u64>,
        output_tokens: Option<u64>,
        provider_reported_total_input_tokens: Option<u64>,
        derived_total_input_tokens: Option<u64>,
        provider_reported_total_tokens: Option<u64>,
    }
    sha256_hex_of_serializable(
        "engram-insights-usage-v1",
        &DigestPayload {
            evidence_level: usage.evidence_level,
            provider: &usage.provider,
            model_id: &usage.model_id,
            response_id: &usage.response_id,
            tokenizer_id: &usage.tokenizer_id,
            tokenizer_version: &usage.tokenizer_version,
            tokenizer_is_exact: &usage.tokenizer_is_exact,
            uncached_input_tokens: usage.uncached_input_tokens,
            cache_read_input_tokens: usage.cache_read_input_tokens,
            cache_write_input_tokens: usage.cache_write_input_tokens,
            output_tokens: usage.output_tokens,
            provider_reported_total_input_tokens: usage.provider_reported_total_input_tokens,
            derived_total_input_tokens: usage.derived_total_input_tokens,
            provider_reported_total_tokens: usage.provider_reported_total_tokens,
        },
    )
}

/// Compute a deterministic SHA-256 digest of a [`PricingSnapshot`].
pub fn canonical_pricing_sha256(pricing: &PricingSnapshot) -> String {
    sha256_hex_of_serializable("engram-insights-pricing-v1", pricing)
}

/// Machine-readable classification of how a monetary cost figure was established.
///
/// Kept orthogonal to [`EvidenceLevel`] so provider-verified *token counts* never
/// cause a pricing-table calculation to masquerade as provider-verified or
/// invoice-verified *cost*.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CostEvidenceKind {
    /// Derived locally from a pricing snapshot; NOT provider-reported or invoice-verified.
    PricingTableEstimate,
    /// Monetary cost reported directly by an authoritative provider API response.
    ProviderReportedAmount,
    /// Monetary cost verified against an independent invoice or billing export.
    InvoiceVerified,
}

/// Independent supporting evidence required before any cost may be marked invoice-verified.
///
/// Bound directly to `usage_sha256`, `pricing_sha256`, `billed_amount_micros`, and
/// `authority_source` so an evidence object cannot be replayed onto unrelated usage,
/// pricing, or amounts. Constructing this struct alone does **not** verify an invoice:
/// [`CostBreakdown::attach_invoice_verified_cost`] requires an external
/// [`InvoiceAuthorityVerifier`] implementation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceVerificationEvidence {
    pub provider: ProviderKind,
    pub invoice_id: String,
    pub authority_source: String,
    pub billing_period_start: String,
    pub billing_period_end: String,
    /// Lowercase or uppercase 64-hex-character SHA-256 of the invoice / billing export artifact.
    pub document_sha256: String,
    /// Deterministic SHA-256 of the usage record covered by this invoice line item.
    pub usage_sha256: String,
    /// Deterministic SHA-256 of the pricing snapshot associated with this record.
    pub pricing_sha256: String,
    /// Exact integer micro-dollar billed amount attested by the invoice source.
    pub billed_amount_micros: MicroDollars,
    pub verified_at: DateTime<Utc>,
}

/// Authoritative verifier boundary required to promote a cost record to `invoice_verified = true`.
///
/// Engram intentionally ships no built-in always-true verifier and performs zero network calls.
/// Without an authoritative external billing verifier, costs remain estimated.
pub trait InvoiceAuthorityVerifier {
    fn verify_invoice(
        &self,
        evidence: &InvoiceVerificationEvidence,
        amount: MicroDollars,
        currency: &str,
    ) -> Result<(), InsightsError>;
}

impl InvoiceVerificationEvidence {
    pub fn validate(&self) -> Result<(), InsightsError> {
        if self.provider.as_str().trim().is_empty() {
            return Err(InsightsError::MissingProvenanceField("invoice.provider"));
        }
        if self.invoice_id.trim().is_empty() {
            return Err(InsightsError::MissingProvenanceField("invoice_id"));
        }
        if self.authority_source.trim().is_empty() {
            return Err(InsightsError::MissingProvenanceField(
                "invoice.authority_source",
            ));
        }
        if !is_valid_iso_date(&self.billing_period_start)
            || !is_valid_iso_date(&self.billing_period_end)
            || self.billing_period_end < self.billing_period_start
        {
            return Err(InsightsError::InvalidPricing(
                "invoice billing period must use valid ordered YYYY-MM-DD dates".into(),
            ));
        }
        if !is_valid_sha256_hex(&self.document_sha256) {
            return Err(InsightsError::InvalidPricing(
                "invoice document_sha256 must be a 64-character hex SHA-256 digest".into(),
            ));
        }
        if !is_valid_sha256_hex(&self.usage_sha256) {
            return Err(InsightsError::CostProvenanceMismatch(
                "invoice usage_sha256 must be a 64-character hex SHA-256 digest".into(),
            ));
        }
        if !is_valid_sha256_hex(&self.pricing_sha256) {
            return Err(InsightsError::CostProvenanceMismatch(
                "invoice pricing_sha256 must be a 64-character hex SHA-256 digest".into(),
            ));
        }
        Ok(())
    }
}

/// Locally calculated cost estimate with explicit machine-readable provenance.
///
/// Unlike [`MetricRecord<MicroDollars>`], this type never stamps a pricing-table
/// calculation with `EvidenceLevel::ProviderVerified`. Instead it records
/// [`CostEvidenceKind::PricingTableEstimate`], `is_estimate = true`,
/// `invoice_verified = false`, and the input token usage's [`EvidenceLevel`] separately.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EstimatedCostRecord {
    pub value: MetricValue<MicroDollars>,
    pub cost_evidence: CostEvidenceKind,
    pub is_estimate: bool,
    pub invoice_verified: bool,
    pub input_usage_evidence_level: EvidenceLevel,
    pub source: MeasurementSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limitations: Vec<String>,
}

impl PricingSnapshot {
    pub fn validate(&self) -> Result<(), InsightsError> {
        if self.provider.as_str().trim().is_empty() {
            return Err(InsightsError::InvalidPricing(
                "provider cannot be empty".into(),
            ));
        }
        if self.model_id.trim().is_empty() {
            return Err(InsightsError::InvalidPricing(
                "model_id cannot be empty".into(),
            ));
        }
        if self.currency.trim().is_empty() {
            return Err(InsightsError::InvalidPricing(
                "currency cannot be empty".into(),
            ));
        }
        if self.source.trim().is_empty() {
            return Err(InsightsError::InvalidPricing(
                "source cannot be empty".into(),
            ));
        }
        if !is_valid_iso_date(&self.effective_date) {
            return Err(InsightsError::InvalidPricing(
                "effective_date must be ISO YYYY-MM-DD".into(),
            ));
        }
        Ok(())
    }
}

/// Separated cost record keeping estimates strictly distinct from provider-reported and billed costs,
/// and cryptographically bound to the exact usage and pricing inputs used to compute it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CostBreakdown {
    pub currency: String,
    pub input_cost_micros: MetricValue<MicroDollars>,
    pub cache_read_cost_micros: MetricValue<MicroDollars>,
    pub cache_write_cost_micros: MetricValue<MicroDollars>,
    pub output_cost_micros: MetricValue<MicroDollars>,
    pub estimated_total_cost: EstimatedCostRecord,
    /// Cost explicitly reported in a provider API response (never populated from estimates).
    pub provider_reported_cost: MetricRecord<MicroDollars>,
    /// Cost verified on a provider invoice/billing export (requires `invoice_evidence`).
    pub provider_billed_cost: MetricRecord<MicroDollars>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing_snapshot: Option<PricingSnapshot>,
    /// Deterministic SHA-256 of the exact [`CanonicalTokenUsage`] used to compute this record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_sha256: Option<String>,
    /// Deterministic SHA-256 of the exact [`PricingSnapshot`] used to compute this record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing_sha256: Option<String>,
    /// Independent billing artifact metadata required whenever `provider_billed_cost` is available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invoice_evidence: Option<InvoiceVerificationEvidence>,
}

impl CostBreakdown {
    /// Attach an independently invoice-verified monetary cost after validating
    /// binding to usage/pricing/amount, supporting invoice metadata, currency,
    /// provider identity, and passing an authoritative [`InvoiceAuthorityVerifier`].
    ///
    /// A caller cannot manufacture invoice verification merely by constructing
    /// [`InvoiceVerificationEvidence`].
    pub fn attach_invoice_verified_cost(
        &mut self,
        amount: MicroDollars,
        currency: &str,
        evidence: InvoiceVerificationEvidence,
        verifier: &dyn InvoiceAuthorityVerifier,
    ) -> Result<(), InsightsError> {
        evidence.validate()?;
        if currency != self.currency {
            return Err(InsightsError::CostProvenanceMismatch(format!(
                "Invoice currency ({currency}) does not match cost breakdown currency ({})",
                self.currency
            )));
        }
        if evidence.billed_amount_micros != amount {
            return Err(InsightsError::CostProvenanceMismatch(
                "Invoice billed_amount_micros does not match attached amount".into(),
            ));
        }
        match self.usage_sha256.as_deref() {
            Some(u) if u == evidence.usage_sha256 => {}
            _ => {
                return Err(InsightsError::CostProvenanceMismatch(
                    "Invoice usage_sha256 does not match CostBreakdown usage_sha256".into(),
                ));
            }
        }
        match self.pricing_sha256.as_deref() {
            Some(p) if p == evidence.pricing_sha256 => {}
            _ => {
                return Err(InsightsError::CostProvenanceMismatch(
                    "Invoice pricing_sha256 does not match CostBreakdown pricing_sha256".into(),
                ));
            }
        }
        let pricing = self.pricing_snapshot.as_ref().ok_or_else(|| {
            InsightsError::CostProvenanceMismatch(
                "Cannot attach invoice-verified cost without pricing_snapshot".into(),
            )
        })?;
        if evidence.provider != pricing.provider {
            return Err(InsightsError::CostProvenanceMismatch(format!(
                "Invoice provider ({}) does not match pricing provider ({})",
                evidence.provider.as_str(),
                pricing.provider.as_str()
            )));
        }
        // Require explicit authoritative external verification before promoting invoice_verified.
        verifier.verify_invoice(&evidence, amount, currency)?;
        let src = MeasurementSource::invoice_verified_billing(
            evidence.provider.as_str(),
            Some(pricing.model_id.clone()),
            &evidence.invoice_id,
        )?;
        let verified_at = evidence.verified_at;
        self.provider_billed_cost = MetricRecord::available(
            amount,
            EvidenceLevel::ProviderVerified,
            src,
            Some(verified_at),
        )?;
        self.invoice_evidence = Some(evidence);
        Ok(())
    }

    /// Deserialize a [`CostBreakdown`] from JSON and immediately validate it against
    /// `expected_usage` so tampered or mismatched JSON cannot bypass provenance rules.
    pub fn from_json_validated(
        json: &str,
        expected_usage: &CanonicalTokenUsage,
    ) -> Result<Self, InsightsError> {
        let parsed: Self = serde_json::from_str(json)
            .map_err(|e| InsightsError::CostProvenanceMismatch(format!("Invalid JSON: {e}")))?;
        parsed.validate_against(expected_usage)?;
        Ok(parsed)
    }

    /// Validate that this cost record matches `usage`, its embedded `pricing_snapshot`,
    /// deterministic provenance hashes, recomputed bucket amounts, and invoice-verification rules.
    pub fn validate_against(&self, usage: &CanonicalTokenUsage) -> Result<(), InsightsError> {
        usage.validate()?;

        // 1. Estimated cost record must never claim to be provider-verified or invoice-verified.
        if self.estimated_total_cost.cost_evidence != CostEvidenceKind::PricingTableEstimate
            || !self.estimated_total_cost.is_estimate
            || self.estimated_total_cost.invoice_verified
            || self.estimated_total_cost.source.invoice_verified
        {
            return Err(InsightsError::CostProvenanceMismatch(
                "estimated_total_cost must have cost_evidence=PRICING_TABLE_ESTIMATE, is_estimate=true, invoice_verified=false"
                    .into(),
            ));
        }
        if self.estimated_total_cost.input_usage_evidence_level != usage.evidence_level {
            return Err(InsightsError::CostProvenanceMismatch(format!(
                "estimated_total_cost input_usage_evidence_level ({}) != usage evidence_level ({})",
                self.estimated_total_cost.input_usage_evidence_level, usage.evidence_level
            )));
        }

        // 2. Verify usage and pricing snapshot bindings.
        let expected_usage_hash = canonical_usage_sha256(usage);
        match self.usage_sha256.as_deref() {
            Some(actual) if actual == expected_usage_hash => {}
            Some(_) => {
                return Err(InsightsError::CostProvenanceMismatch(
                    "usage_sha256 does not match session token_usage".into(),
                ));
            }
            None => {
                return Err(InsightsError::CostProvenanceMismatch(
                    "Missing usage_sha256 binding on CostBreakdown".into(),
                ));
            }
        }
        let pricing = self.pricing_snapshot.as_ref().ok_or_else(|| {
            InsightsError::CostProvenanceMismatch(
                "Missing pricing_snapshot on CostBreakdown".into(),
            )
        })?;
        pricing.validate()?;
        if let Some(ref p) = usage.provider
            && p != &pricing.provider
        {
            return Err(InsightsError::CostProvenanceMismatch(format!(
                "pricing_snapshot provider ({}) does not match usage provider ({})",
                pricing.provider.as_str(),
                p.as_str()
            )));
        }
        if let Some(ref m) = usage.model_id
            && m != &pricing.model_id
        {
            return Err(InsightsError::CostProvenanceMismatch(format!(
                "pricing_snapshot model_id ({}) does not match usage model_id ({m})",
                pricing.model_id
            )));
        }
        let expected_pricing_hash = canonical_pricing_sha256(pricing);
        match self.pricing_sha256.as_deref() {
            Some(actual) if actual == expected_pricing_hash => {}
            Some(_) => {
                return Err(InsightsError::CostProvenanceMismatch(
                    "pricing_sha256 does not match pricing_snapshot".into(),
                ));
            }
            None => {
                return Err(InsightsError::CostProvenanceMismatch(
                    "Missing pricing_sha256 binding on CostBreakdown".into(),
                ));
            }
        }

        // 3. Recompute expected cost buckets and verify exact equality (catches tampered JSON amounts & source).
        let recomputed = crate::insights::accounting::calculate_cost_breakdown(
            usage,
            pricing,
            self.estimated_total_cost.measured_at,
        );
        if self.currency != recomputed.currency
            || self.input_cost_micros != recomputed.input_cost_micros
            || self.cache_read_cost_micros != recomputed.cache_read_cost_micros
            || self.cache_write_cost_micros != recomputed.cache_write_cost_micros
            || self.output_cost_micros != recomputed.output_cost_micros
            || self.estimated_total_cost.value != recomputed.estimated_total_cost.value
            || self.estimated_total_cost.source != recomputed.estimated_total_cost.source
        {
            return Err(InsightsError::CostProvenanceMismatch(
                "Stored cost amounts or source do not match deterministic recalculation from usage + pricing_snapshot"
                    .into(),
            ));
        }

        // 4. Validate provider_reported_cost strictly requires `provider_response` kind.
        if self.provider_reported_cost.value.is_available() {
            self.provider_reported_cost
                .source
                .validate_for_level(EvidenceLevel::ProviderVerified)?;
            if self.provider_reported_cost.evidence_level != EvidenceLevel::ProviderVerified
                || self.provider_reported_cost.source.invoice_verified
                || self.provider_reported_cost.source.kind != "provider_response"
            {
                return Err(InsightsError::CostProvenanceMismatch(
                    "provider_reported_cost must be PROVIDER_VERIFIED with kind='provider_response' and invoice_verified=false"
                        .into(),
                ));
            }
        }

        // 5. Validate provider_billed_cost strictly requires matching InvoiceVerificationEvidence.
        if self.provider_billed_cost.value.is_available() {
            let evidence = self.invoice_evidence.as_ref().ok_or_else(|| {
                InsightsError::CostProvenanceMismatch(
                    "provider_billed_cost cannot be available without invoice_evidence".into(),
                )
            })?;
            evidence.validate()?;
            if self.provider_billed_cost.evidence_level != EvidenceLevel::ProviderVerified
                || !self.provider_billed_cost.source.invoice_verified
                || self.provider_billed_cost.source.kind != "invoice_verified_billing"
                || self.provider_billed_cost.source.response_id.as_deref()
                    != Some(evidence.invoice_id.as_str())
                || self.provider_billed_cost.source.provider.as_deref()
                    != Some(evidence.provider.as_str())
                || self.provider_billed_cost.source.model_id.as_deref()
                    != Some(pricing.model_id.as_str())
                || self.provider_billed_cost.measured_at != Some(evidence.verified_at)
            {
                return Err(InsightsError::CostProvenanceMismatch(
                    "provider_billed_cost provenance does not match invoice_evidence".into(),
                ));
            }
            if evidence.provider != pricing.provider {
                return Err(InsightsError::CostProvenanceMismatch(
                    "invoice_evidence provider does not match pricing_snapshot provider".into(),
                ));
            }
            if self.usage_sha256.as_deref() != Some(evidence.usage_sha256.as_str()) {
                return Err(InsightsError::CostProvenanceMismatch(
                    "invoice_evidence usage_sha256 does not match CostBreakdown usage_sha256"
                        .into(),
                ));
            }
            if self.pricing_sha256.as_deref() != Some(evidence.pricing_sha256.as_str()) {
                return Err(InsightsError::CostProvenanceMismatch(
                    "invoice_evidence pricing_sha256 does not match CostBreakdown pricing_sha256"
                        .into(),
                ));
            }
            if self.provider_billed_cost.value.as_option().copied()
                != Some(evidence.billed_amount_micros)
            {
                return Err(InsightsError::CostProvenanceMismatch(
                    "invoice_evidence billed_amount_micros does not match provider_billed_cost"
                        .into(),
                ));
            }
        } else if self.invoice_evidence.is_some() {
            return Err(InsightsError::CostProvenanceMismatch(
                "invoice_evidence attached while provider_billed_cost is unavailable".into(),
            ));
        }

        Ok(())
    }
}
