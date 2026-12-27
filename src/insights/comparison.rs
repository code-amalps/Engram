//! Counterfactual baseline-versus-Engram comparison contract (Phase 1).
//!
//! Enforces strict comparability across task identity, repository revision,
//! model ID, configuration digest, measurement protocol, provider/tokenizer
//! conditions (cross-checked against session `token_usage`), pricing schedule,
//! and evidence level. Incomplete sessions are preserved explicitly and
//! excluded from primary paired estimators.

use crate::empirical_live::stats::MatchedPairInput;
use crate::insights::accounting::{
    calculate_estimated_cost_savings, calculate_reduction_ratio, calculate_token_savings,
};
use crate::insights::evidence::{
    EvidenceLevel, InsightsError, MeasurementSource, MetricRecord, RatioMetric, UnavailableReason,
};
use crate::insights::schema::{
    CanonicalTokenUsage, ContextTokenBreakdown, CostBreakdown, ProviderKind,
    RequestLifecycleCounts, SessionStatus, ToolCallCounts,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Experimental comparability metadata bound to a single measured session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComparisonDescriptor {
    pub task_id: String,
    pub repo_revision: String,
    pub model_id: String,
    pub config_digest: String,
    pub measurement_protocol: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<ProviderKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokenizer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokenizer_version: Option<String>,
}

/// Specific reason a control/treatment pair failed comparability validation.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum IncompatibilityReason {
    MissingDescriptorField,
    TaskMismatch,
    RevisionMismatch,
    ModelMismatch,
    ConfigDigestMismatch,
    ProtocolMismatch,
    ProviderMismatch,
    TokenizerMismatch,
    EvidenceLevelMismatch,
    PricingSnapshotMismatch,
    CostProvenanceMismatch,
}

impl fmt::Display for IncompatibilityReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::MissingDescriptorField => "MISSING_DESCRIPTOR_FIELD",
            Self::TaskMismatch => "TASK_MISMATCH",
            Self::RevisionMismatch => "REVISION_MISMATCH",
            Self::ModelMismatch => "MODEL_MISMATCH",
            Self::ConfigDigestMismatch => "CONFIG_DIGEST_MISMATCH",
            Self::ProtocolMismatch => "PROTOCOL_MISMATCH",
            Self::ProviderMismatch => "PROVIDER_MISMATCH",
            Self::TokenizerMismatch => "TOKENIZER_MISMATCH",
            Self::EvidenceLevelMismatch => "EVIDENCE_LEVEL_MISMATCH",
            Self::PricingSnapshotMismatch => "PRICING_SNAPSHOT_MISMATCH",
            Self::CostProvenanceMismatch => "COST_PROVENANCE_MISMATCH",
        };
        f.write_str(s)
    }
}

/// Complete Phase 1 measurement snapshot for one control or treatment session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSnapshot {
    pub session_id: String,
    pub adapter_id: String,
    pub descriptor: ComparisonDescriptor,
    pub status: SessionStatus,
    pub token_usage: CanonicalTokenUsage,
    pub lifecycle: RequestLifecycleCounts,
    pub tools: ToolCallCounts,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_breakdown: Option<ContextTokenBreakdown>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<CostBreakdown>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_passed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_at: Option<DateTime<Utc>>,
}

impl SessionSnapshot {
    /// Preferred validated constructor that derives `cost` directly from `token_usage`
    /// and `pricing` so provenance hashes always match.
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_pricing(
        session_id: impl Into<String>,
        adapter_id: impl Into<String>,
        descriptor: ComparisonDescriptor,
        status: SessionStatus,
        token_usage: CanonicalTokenUsage,
        lifecycle: RequestLifecycleCounts,
        tools: ToolCallCounts,
        context_breakdown: Option<ContextTokenBreakdown>,
        pricing: Option<&crate::insights::schema::PricingSnapshot>,
        task_passed: Option<bool>,
        measured_at: Option<DateTime<Utc>>,
    ) -> Result<Self, InsightsError> {
        token_usage.validate()?;
        lifecycle.validate()?;
        let cost = pricing.map(|p| {
            crate::insights::accounting::calculate_cost_breakdown(&token_usage, p, measured_at)
        });
        Ok(Self {
            session_id: session_id.into(),
            adapter_id: adapter_id.into(),
            descriptor,
            status,
            token_usage,
            lifecycle,
            tools,
            context_breakdown,
            cost,
            task_passed,
            measured_at,
        })
    }
}

/// A matched control-vs-treatment session pair for counterfactual evaluation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CounterfactualPair {
    pub pair_id: String,
    pub control: SessionSnapshot,
    pub treatment: SessionSnapshot,
}

/// Boxed payload for valid evaluated pairs to keep [`PairEvaluationResult`] compact.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ValidPairEvaluation {
    pub pair_id: String,
    /// Input-only token difference (`baseline_input - engram_input`).
    pub net_input_tokens_saved: MetricRecord<i128>,
    /// Input-only percentage reduction (`100 * (baseline_input - engram_input) / baseline_input`).
    pub input_token_savings_percent: RatioMetric,
    /// Total billed token difference (`baseline_input+output - engram_input+output`).
    pub net_billed_tokens_saved: MetricRecord<i128>,
    /// Total billed token percentage reduction.
    pub billed_token_savings_percent: RatioMetric,
    pub model_request_reduction_percent: RatioMetric,
    pub tool_call_reduction_percent: RatioMetric,
    pub estimated_cost_savings_micros: MetricRecord<i128>,
    pub acceptance_parity: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limitations: Vec<String>,
}

/// Result of validating and evaluating a [`CounterfactualPair`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum PairEvaluationResult {
    Valid(Box<ValidPairEvaluation>),
    Incomplete {
        pair_id: String,
        control_status: SessionStatus,
        treatment_status: SessionStatus,
        excluded_from_primary: bool,
        reason: UnavailableReason,
    },
    Incompatible {
        pair_id: String,
        reasons: Vec<IncompatibilityReason>,
        excluded_from_primary: bool,
    },
}

fn push_unique(reasons: &mut Vec<IncompatibilityReason>, r: IncompatibilityReason) {
    if !reasons.contains(&r) {
        reasons.push(r);
    }
}

impl CounterfactualPair {
    /// Validate comparability across descriptor fields, session `token_usage` identity,
    /// evidence level, and pricing snapshot parity.
    pub fn check_compatibility(&self) -> Result<(), Vec<IncompatibilityReason>> {
        let mut reasons = Vec::new();
        let c = &self.control.descriptor;
        let t = &self.treatment.descriptor;

        for field in [
            c.task_id.as_str(),
            t.task_id.as_str(),
            c.repo_revision.as_str(),
            t.repo_revision.as_str(),
            c.model_id.as_str(),
            t.model_id.as_str(),
            c.config_digest.as_str(),
            t.config_digest.as_str(),
            c.measurement_protocol.as_str(),
            t.measurement_protocol.as_str(),
        ] {
            if field.trim().is_empty() {
                push_unique(&mut reasons, IncompatibilityReason::MissingDescriptorField);
            }
        }

        if c.task_id != t.task_id {
            push_unique(&mut reasons, IncompatibilityReason::TaskMismatch);
        }
        if c.repo_revision != t.repo_revision {
            push_unique(&mut reasons, IncompatibilityReason::RevisionMismatch);
        }
        if c.model_id != t.model_id {
            push_unique(&mut reasons, IncompatibilityReason::ModelMismatch);
        }
        if c.config_digest != t.config_digest {
            push_unique(&mut reasons, IncompatibilityReason::ConfigDigestMismatch);
        }
        if c.measurement_protocol != t.measurement_protocol {
            push_unique(&mut reasons, IncompatibilityReason::ProtocolMismatch);
        }
        if c.provider != t.provider {
            push_unique(&mut reasons, IncompatibilityReason::ProviderMismatch);
        }
        if c.tokenizer_id != t.tokenizer_id || c.tokenizer_version != t.tokenizer_version {
            push_unique(&mut reasons, IncompatibilityReason::TokenizerMismatch);
        }
        if self.control.token_usage.evidence_level != self.treatment.token_usage.evidence_level {
            push_unique(&mut reasons, IncompatibilityReason::EvidenceLevelMismatch);
        }

        // Cross-check each session's token_usage identity against its descriptor and sibling.
        for s in [&self.control, &self.treatment] {
            if let Some(ref u_model) = s.token_usage.model_id
                && u_model != &s.descriptor.model_id
            {
                push_unique(&mut reasons, IncompatibilityReason::ModelMismatch);
            }
            if let Some(ref u_prov) = s.token_usage.provider
                && s.descriptor.provider.as_ref() != Some(u_prov)
            {
                push_unique(&mut reasons, IncompatibilityReason::ProviderMismatch);
            }
            if let Some(ref u_tok) = s.token_usage.tokenizer_id
                && s.descriptor.tokenizer_id.as_ref() != Some(u_tok)
            {
                push_unique(&mut reasons, IncompatibilityReason::TokenizerMismatch);
            }
            if let Some(ref u_ver) = s.token_usage.tokenizer_version
                && s.descriptor.tokenizer_version.as_ref() != Some(u_ver)
            {
                push_unique(&mut reasons, IncompatibilityReason::TokenizerMismatch);
            }
        }
        if self.control.token_usage.tokenizer_id != self.treatment.token_usage.tokenizer_id
            || self.control.token_usage.tokenizer_version
                != self.treatment.token_usage.tokenizer_version
            || self.control.token_usage.tokenizer_is_exact
                != self.treatment.token_usage.tokenizer_is_exact
        {
            push_unique(&mut reasons, IncompatibilityReason::TokenizerMismatch);
        }

        if let (Some(cc), Some(tc)) = (&self.control.cost, &self.treatment.cost)
            && (cc.pricing_snapshot != tc.pricing_snapshot
                || cc.pricing_sha256 != tc.pricing_sha256)
        {
            push_unique(&mut reasons, IncompatibilityReason::PricingSnapshotMismatch);
        }

        // Independently validate each session's cost record against its own token_usage,
        // pricing snapshot, and descriptor identity so reused/tampered/wrong-model cost
        // records (including on LocallyTokenized pairs) are rejected fail-closed.
        for s in [&self.control, &self.treatment] {
            if let Some(ref cost) = s.cost {
                if cost.validate_against(&s.token_usage).is_err() {
                    push_unique(&mut reasons, IncompatibilityReason::CostProvenanceMismatch);
                }
                if let Some(ref pricing) = cost.pricing_snapshot {
                    if let Some(ref desc_prov) = s.descriptor.provider
                        && &pricing.provider != desc_prov
                    {
                        push_unique(&mut reasons, IncompatibilityReason::ProviderMismatch);
                    }
                    if pricing.model_id != s.descriptor.model_id {
                        push_unique(&mut reasons, IncompatibilityReason::ModelMismatch);
                    }
                }
            }
        }

        if reasons.is_empty() {
            Ok(())
        } else {
            Err(reasons)
        }
    }

    /// Deserialize a [`CounterfactualPair`] from JSON and validate compatibility and
    /// cost provenance immediately so deserialization cannot bypass integrity checks.
    pub fn from_json_validated(json: &str) -> Result<PairEvaluationResult, InsightsError> {
        let pair: Self = serde_json::from_str(json)
            .map_err(|e| InsightsError::CostProvenanceMismatch(format!("Invalid JSON: {e}")))?;
        pair.evaluate()
    }

    pub fn is_complete_pair(&self) -> bool {
        self.control.status.is_complete() && self.treatment.status.is_complete()
    }

    /// True iff both control and treatment recorded `task_passed = Some(true)`.
    pub fn acceptance_parity(&self) -> Option<bool> {
        match (self.control.task_passed, self.treatment.task_passed) {
            (Some(c), Some(t)) => Some(c && t),
            _ => None,
        }
    }

    /// Validate comparability and completeness, then compute paired metrics.
    pub fn evaluate(&self) -> Result<PairEvaluationResult, InsightsError> {
        if let Err(reasons) = self.check_compatibility() {
            return Ok(PairEvaluationResult::Incompatible {
                pair_id: self.pair_id.clone(),
                reasons,
                excluded_from_primary: true,
            });
        }

        self.control.token_usage.validate()?;
        self.treatment.token_usage.validate()?;
        self.control.lifecycle.validate()?;
        self.treatment.lifecycle.validate()?;

        if !self.is_complete_pair() {
            return Ok(PairEvaluationResult::Incomplete {
                pair_id: self.pair_id.clone(),
                control_status: self.control.status,
                treatment_status: self.treatment.status,
                excluded_from_primary: true,
                reason: UnavailableReason::IncompleteSession,
            });
        }

        let source = MeasurementSource::counterfactual(&self.pair_id);
        let measured_at = self.treatment.measured_at.or(self.control.measured_at);

        let (net_input_tokens_saved, input_token_savings_percent) = calculate_token_savings(
            self.control.token_usage.effective_total_input_tokens(),
            self.treatment.token_usage.effective_total_input_tokens(),
            source.clone(),
            measured_at,
        )?;
        let (net_billed_tokens_saved, billed_token_savings_percent) = calculate_token_savings(
            self.control.token_usage.effective_total_billed_tokens(),
            self.treatment.token_usage.effective_total_billed_tokens(),
            source.clone(),
            measured_at,
        )?;

        let model_request_reduction_percent = calculate_reduction_ratio(
            self.control.lifecycle.logical_model_requests,
            self.treatment.lifecycle.logical_model_requests,
            UnavailableReason::UnsupportedMetric,
            EvidenceLevel::CounterfactualBenchmark,
            source.clone(),
            measured_at,
        )?;

        let c_tools = self
            .control
            .tools
            .total_agent_tool_calls(&self.control.adapter_id, self.control.measured_at);
        let t_tools = self
            .treatment
            .tools
            .total_agent_tool_calls(&self.treatment.adapter_id, self.treatment.measured_at);
        let tool_call_reduction_percent = calculate_reduction_ratio(
            c_tools.value.as_option().copied(),
            t_tools.value.as_option().copied(),
            c_tools
                .value
                .unavailable_reason()
                .or_else(|| t_tools.value.unavailable_reason())
                .unwrap_or(UnavailableReason::UnsupportedMetric),
            EvidenceLevel::CounterfactualBenchmark,
            source.clone(),
            measured_at,
        )?;

        let estimated_cost_savings_micros = match (&self.control.cost, &self.treatment.cost) {
            (Some(c), Some(t)) => {
                calculate_estimated_cost_savings(c, t, source.clone(), measured_at)
            }
            _ => MetricRecord::unavailable(
                UnavailableReason::MissingPricingRate,
                Some("Cost breakdown missing for control or treatment session".into()),
                EvidenceLevel::CounterfactualBenchmark,
                source,
                measured_at,
            ),
        };

        let mut limitations = Vec::new();
        if self.control.token_usage.evidence_level == EvidenceLevel::LocallyTokenized {
            limitations.push(
                "paired_inputs_locally_tokenized: NOT provider-verified billed token counts"
                    .to_string(),
            );
            if self.control.token_usage.tokenizer_is_exact == Some(false) {
                limitations.push("non_exact_local_tokenizer_estimator_used".to_string());
            }
        }
        if self.acceptance_parity() == Some(false) {
            limitations.push(
                "acceptance_parity_not_met: inspect task_passed before interpreting efficiency gains"
                    .to_string(),
            );
        }

        Ok(PairEvaluationResult::Valid(Box::new(ValidPairEvaluation {
            pair_id: self.pair_id.clone(),
            net_input_tokens_saved,
            input_token_savings_percent,
            net_billed_tokens_saved,
            billed_token_savings_percent,
            model_request_reduction_percent,
            tool_call_reduction_percent,
            estimated_cost_savings_micros,
            acceptance_parity: self.acceptance_parity(),
            limitations,
        })))
    }

    /// Project a compatible `PROVIDER_VERIFIED` pair into the existing
    /// `empirical_live::stats::MatchedPairInput` using total billed tokens (`input + output`).
    ///
    /// Returns `Ok(None)` if either side lacks `output_tokens` / total input tokens, or if
    /// the pair is not `PROVIDER_VERIFIED`.
    pub fn to_matched_pair_input(
        &self,
        pair_index: usize,
        scenario_budget_cap_tokens: u64,
    ) -> Result<Option<MatchedPairInput>, Vec<IncompatibilityReason>> {
        self.check_compatibility()?;
        if self.control.token_usage.evidence_level != EvidenceLevel::ProviderVerified {
            return Err(vec![IncompatibilityReason::EvidenceLevelMismatch]);
        }
        if self.control.token_usage.validate().is_err()
            || self.treatment.token_usage.validate().is_err()
        {
            return Ok(None);
        }
        let (c_tok, t_tok) = match (
            self.control
                .token_usage
                .effective_total_billed_tokens()
                .as_option()
                .copied(),
            self.treatment
                .token_usage
                .effective_total_billed_tokens()
                .as_option()
                .copied(),
        ) {
            (Some(c), Some(t)) => (c, t),
            _ => return Ok(None),
        };
        Ok(Some(MatchedPairInput {
            scenario_id: self.control.descriptor.task_id.clone(),
            pair_index,
            control_billed_tokens: c_tok,
            treatment_billed_tokens: t_tok,
            control_valid: self.control.status.is_complete(),
            treatment_valid: self.treatment.status.is_complete(),
            scenario_budget_cap_tokens,
        }))
    }
}
