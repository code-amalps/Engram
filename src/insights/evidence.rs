//! Canonical evidence levels, measurement provenance, and typed metric values
//! for Engram Efficiency Insights (Phase 1).
//!
//! # Core Invariants
//! 1. Every metric carries an explicit [`EvidenceLevel`].
//! 2. Evidence levels are never silently coerced (e.g., a `LOCALLY_TOKENIZED`
//!    count cannot populate a `PROVIDER_VERIFIED` field).
//! 3. Missing measurements remain explicitly [`MetricValue::Unavailable`] with a
//!    typed [`UnavailableReason`]; `None` is never silently converted to `0`.
//! 4. Ratios preserve raw integer numerator and denominator values and reject
//!    non-finite floating-point results (`NaN`, `inf`, `-inf`).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Explicit epistemological classification for every Efficiency Insights metric.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EvidenceLevel {
    /// Usage returned by an authoritative provider response.
    /// Does not automatically imply invoice-verified billing.
    ProviderVerified,
    /// Directly observed by an instrumented runtime or host adapter
    /// (calls, attempts, retries, durations, statuses).
    RuntimeMeasured,
    /// Count produced by a specified local tokenizer or byte-ratio estimator.
    /// Must carry tokenizer identity, version, and exactness flag.
    LocallyTokenized,
    /// Result derived from a controlled, comparable baseline-versus-Engram pair.
    CounterfactualBenchmark,
}

impl EvidenceLevel {
    /// Canonical uppercase wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProviderVerified => "PROVIDER_VERIFIED",
            Self::RuntimeMeasured => "RUNTIME_MEASURED",
            Self::LocallyTokenized => "LOCALLY_TOKENIZED",
            Self::CounterfactualBenchmark => "COUNTERFACTUAL_BENCHMARK",
        }
    }
}

impl fmt::Display for EvidenceLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Explicit reason why a metric value could not be produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum UnavailableReason {
    MissingProviderTelemetry,
    MissingTokenizer,
    MissingPricingRate,
    ZeroDenominator,
    IncompleteSession,
    IncompatibleComparison,
    UnsupportedMetric,
    ArithmeticOverflow,
    InvalidTokenTelemetry,
}

impl fmt::Display for UnavailableReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::MissingProviderTelemetry => "MISSING_PROVIDER_TELEMETRY",
            Self::MissingTokenizer => "MISSING_TOKENIZER",
            Self::MissingPricingRate => "MISSING_PRICING_RATE",
            Self::ZeroDenominator => "ZERO_DENOMINATOR",
            Self::IncompleteSession => "INCOMPLETE_SESSION",
            Self::IncompatibleComparison => "INCOMPATIBLE_COMPARISON",
            Self::UnsupportedMetric => "UNSUPPORTED_METRIC",
            Self::ArithmeticOverflow => "ARITHMETIC_OVERFLOW",
            Self::InvalidTokenTelemetry => "INVALID_TOKEN_TELEMETRY",
        };
        f.write_str(s)
    }
}

/// Errors returned when constructing or validating Efficiency Insights contracts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InsightsError {
    EvidenceLevelMismatch {
        expected: EvidenceLevel,
        actual: EvidenceLevel,
    },
    MissingProvenanceField(&'static str),
    InvalidTokenTelemetry(String),
    ArithmeticOverflow(&'static str),
    NonFiniteMetric(&'static str),
    InvalidPricing(String),
    CostProvenanceMismatch(String),
}

impl fmt::Display for InsightsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EvidenceLevelMismatch { expected, actual } => write!(
                f,
                "Evidence level mismatch: expected {expected}, got {actual} (coercion forbidden)"
            ),
            Self::MissingProvenanceField(field) => {
                write!(f, "Missing required provenance field: {field}")
            }
            Self::InvalidTokenTelemetry(msg) => write!(f, "Invalid token telemetry: {msg}"),
            Self::ArithmeticOverflow(ctx) => write!(f, "Arithmetic overflow in {ctx}"),
            Self::NonFiniteMetric(ctx) => write!(f, "Non-finite metric value in {ctx}"),
            Self::InvalidPricing(msg) => write!(f, "Invalid pricing snapshot: {msg}"),
            Self::CostProvenanceMismatch(msg) => write!(f, "Cost provenance mismatch: {msg}"),
        }
    }
}

impl std::error::Error for InsightsError {}

/// Provenance metadata describing how a measurement was obtained.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeasurementSource {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokenizer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokenizer_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_exact: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter_id: Option<String>,
    /// Explicitly tracks whether a provider figure is invoice/billing verified.
    #[serde(default)]
    pub invoice_verified: bool,
}

impl MeasurementSource {
    /// Construct provenance for an authoritative provider API response.
    /// Always sets `invoice_verified` to `false`; use [`Self::invoice_verified_billing`]
    /// for independent invoice/billing-export verification.
    pub fn provider_response(
        provider: impl Into<String>,
        model_id: impl Into<String>,
        response_id: Option<String>,
    ) -> Result<Self, InsightsError> {
        let provider = provider.into();
        let model_id = model_id.into();
        if provider.trim().is_empty() {
            return Err(InsightsError::MissingProvenanceField("provider"));
        }
        if model_id.trim().is_empty() {
            return Err(InsightsError::MissingProvenanceField("model_id"));
        }
        Ok(Self {
            kind: "provider_response".to_string(),
            provider: Some(provider),
            model_id: Some(model_id),
            tokenizer_id: None,
            tokenizer_version: None,
            is_exact: None,
            response_id,
            adapter_id: None,
            invoice_verified: false,
        })
    }

    /// Construct provenance for cost verified against an authoritative invoice/billing export.
    pub fn invoice_verified_billing(
        provider: impl Into<String>,
        model_id: Option<String>,
        invoice_id: impl Into<String>,
    ) -> Result<Self, InsightsError> {
        let provider = provider.into();
        let invoice_id = invoice_id.into();
        if provider.trim().is_empty() {
            return Err(InsightsError::MissingProvenanceField("provider"));
        }
        if invoice_id.trim().is_empty() {
            return Err(InsightsError::MissingProvenanceField("invoice_id"));
        }
        Ok(Self {
            kind: "invoice_verified_billing".to_string(),
            provider: Some(provider),
            model_id,
            tokenizer_id: None,
            tokenizer_version: None,
            is_exact: None,
            response_id: Some(invoice_id),
            adapter_id: None,
            invoice_verified: true,
        })
    }

    /// Construct provenance for an instrumented runtime or host adapter.
    pub fn runtime_observer(adapter_id: impl Into<String>) -> Result<Self, InsightsError> {
        let adapter_id = adapter_id.into();
        if adapter_id.trim().is_empty() {
            return Err(InsightsError::MissingProvenanceField("adapter_id"));
        }
        Ok(Self {
            kind: "runtime_observer".to_string(),
            provider: None,
            model_id: None,
            tokenizer_id: None,
            tokenizer_version: None,
            is_exact: None,
            response_id: None,
            adapter_id: Some(adapter_id),
            invoice_verified: false,
        })
    }

    /// Construct provenance for a local tokenizer or byte-ratio estimator.
    pub fn local_tokenizer(
        tokenizer_id: impl Into<String>,
        tokenizer_version: impl Into<String>,
        is_exact: bool,
    ) -> Result<Self, InsightsError> {
        let tokenizer_id = tokenizer_id.into();
        let tokenizer_version = tokenizer_version.into();
        if tokenizer_id.trim().is_empty() {
            return Err(InsightsError::MissingProvenanceField("tokenizer_id"));
        }
        if tokenizer_version.trim().is_empty() {
            return Err(InsightsError::MissingProvenanceField("tokenizer_version"));
        }
        Ok(Self {
            kind: "local_tokenizer".to_string(),
            provider: None,
            model_id: None,
            tokenizer_id: Some(tokenizer_id),
            tokenizer_version: Some(tokenizer_version),
            is_exact: Some(is_exact),
            response_id: None,
            adapter_id: None,
            invoice_verified: false,
        })
    }

    /// Construct provenance for a paired counterfactual benchmark calculation.
    pub fn counterfactual(pair_id: impl Into<String>) -> Self {
        Self {
            kind: format!("counterfactual_pair:{}", pair_id.into()),
            provider: None,
            model_id: None,
            tokenizer_id: None,
            tokenizer_version: None,
            is_exact: None,
            response_id: None,
            adapter_id: None,
            invoice_verified: false,
        }
    }

    /// Construct provenance for a pricing-table cost estimate derived from observed usage.
    /// Always sets `invoice_verified` to `false`.
    pub fn pricing_estimate(
        provider: impl Into<String>,
        model_id: impl Into<String>,
        source: impl Into<String>,
        effective_date: impl Into<String>,
    ) -> Self {
        Self {
            kind: format!(
                "pricing_estimate:{}:{}",
                source.into(),
                effective_date.into()
            ),
            provider: Some(provider.into()),
            model_id: Some(model_id.into()),
            tokenizer_id: None,
            tokenizer_version: None,
            is_exact: None,
            response_id: None,
            adapter_id: None,
            invoice_verified: false,
        }
    }

    /// Construct minimal provenance for an unavailable metric.
    pub fn unavailable(kind: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            provider: None,
            model_id: None,
            tokenizer_id: None,
            tokenizer_version: None,
            is_exact: None,
            response_id: None,
            adapter_id: None,
            invoice_verified: false,
        }
    }

    /// Verify that provenance satisfies the requirements of `level`.
    pub fn validate_for_level(&self, level: EvidenceLevel) -> Result<(), InsightsError> {
        match level {
            EvidenceLevel::ProviderVerified => {
                if self.tokenizer_id.is_some()
                    || self.tokenizer_version.is_some()
                    || self.is_exact.is_some()
                {
                    return Err(InsightsError::EvidenceLevelMismatch {
                        expected: EvidenceLevel::ProviderVerified,
                        actual: EvidenceLevel::LocallyTokenized,
                    });
                }
                if self.adapter_id.is_some() {
                    return Err(InsightsError::EvidenceLevelMismatch {
                        expected: EvidenceLevel::ProviderVerified,
                        actual: EvidenceLevel::RuntimeMeasured,
                    });
                }
                if self.provider.as_deref().unwrap_or("").trim().is_empty() {
                    return Err(InsightsError::MissingProvenanceField("provider"));
                }
                if self.model_id.as_deref().unwrap_or("").trim().is_empty() {
                    return Err(InsightsError::MissingProvenanceField("model_id"));
                }
                // Strict allowlist: never permit pricing estimates or arbitrary kinds as PROVIDER_VERIFIED.
                if self.invoice_verified {
                    if self.kind != "invoice_verified_billing" {
                        return Err(InsightsError::MissingProvenanceField(
                            "invoice_verified_billing_kind",
                        ));
                    }
                    if self.response_id.as_deref().unwrap_or("").trim().is_empty() {
                        return Err(InsightsError::MissingProvenanceField("invoice_id"));
                    }
                } else if self.kind != "provider_response" {
                    return Err(InsightsError::MissingProvenanceField(
                        "provider_verified_source_kind (expected 'provider_response')",
                    ));
                }
                Ok(())
            }
            EvidenceLevel::LocallyTokenized => {
                if self.invoice_verified {
                    return Err(InsightsError::EvidenceLevelMismatch {
                        expected: EvidenceLevel::ProviderVerified,
                        actual: EvidenceLevel::LocallyTokenized,
                    });
                }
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
                if self.is_exact.is_none() {
                    return Err(InsightsError::MissingProvenanceField("is_exact"));
                }
                Ok(())
            }
            EvidenceLevel::RuntimeMeasured => {
                if self.invoice_verified {
                    return Err(InsightsError::EvidenceLevelMismatch {
                        expected: EvidenceLevel::ProviderVerified,
                        actual: EvidenceLevel::RuntimeMeasured,
                    });
                }
                if self.adapter_id.as_deref().unwrap_or("").trim().is_empty() {
                    return Err(InsightsError::MissingProvenanceField("adapter_id"));
                }
                Ok(())
            }
            EvidenceLevel::CounterfactualBenchmark => {
                if self.invoice_verified {
                    return Err(InsightsError::EvidenceLevelMismatch {
                        expected: EvidenceLevel::ProviderVerified,
                        actual: EvidenceLevel::CounterfactualBenchmark,
                    });
                }
                let pair_id = self
                    .kind
                    .strip_prefix("counterfactual_pair:")
                    .unwrap_or("")
                    .trim();
                if pair_id.is_empty() {
                    return Err(InsightsError::MissingProvenanceField("pair_id"));
                }
                Ok(())
            }
        }
    }
}

/// Typed representation of a single metric value that preserves missingness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum MetricValue<T> {
    Available {
        value: T,
    },
    Unavailable {
        reason: UnavailableReason,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
}

impl<T> MetricValue<T> {
    pub const fn available(value: T) -> Self {
        Self::Available { value }
    }

    pub fn unavailable(reason: UnavailableReason, detail: Option<String>) -> Self {
        Self::Unavailable { reason, detail }
    }

    pub fn as_option(&self) -> Option<&T> {
        match self {
            Self::Available { value } => Some(value),
            Self::Unavailable { .. } => None,
        }
    }

    pub fn unavailable_reason(&self) -> Option<UnavailableReason> {
        match self {
            Self::Available { .. } => None,
            Self::Unavailable { reason, .. } => Some(*reason),
        }
    }

    pub const fn is_available(&self) -> bool {
        matches!(self, Self::Available { .. })
    }
}

/// Self-describing metric record binding a typed value to its evidence level and provenance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricRecord<T> {
    pub value: MetricValue<T>,
    pub evidence_level: EvidenceLevel,
    pub source: MeasurementSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limitations: Vec<String>,
}

impl<T> MetricRecord<T> {
    /// Construct an available metric record after validating provenance for `evidence_level`.
    pub fn available(
        value: T,
        evidence_level: EvidenceLevel,
        source: MeasurementSource,
        measured_at: Option<DateTime<Utc>>,
    ) -> Result<Self, InsightsError> {
        source.validate_for_level(evidence_level)?;
        Ok(Self {
            value: MetricValue::available(value),
            evidence_level,
            source,
            measured_at,
            limitations: Vec::new(),
        })
    }

    /// Construct an unavailable metric record without fabricating a numeric placeholder.
    pub fn unavailable(
        reason: UnavailableReason,
        detail: Option<String>,
        evidence_level: EvidenceLevel,
        source: MeasurementSource,
        measured_at: Option<DateTime<Utc>>,
    ) -> Self {
        Self {
            value: MetricValue::unavailable(reason, detail),
            evidence_level,
            source,
            measured_at,
            limitations: Vec::new(),
        }
    }

    /// Attach a human-readable limitation disclosure to this metric record.
    pub fn with_limitation(mut self, limitation: impl Into<String>) -> Self {
        self.limitations.push(limitation.into());
        self
    }

    /// Retrieve the inner value strictly when `self.evidence_level == required`.
    /// Rejects cross-level coercion (e.g., `LocallyTokenized` -> `ProviderVerified`).
    pub fn try_require_evidence(&self, required: EvidenceLevel) -> Result<&T, InsightsError> {
        if self.evidence_level != required {
            return Err(InsightsError::EvidenceLevelMismatch {
                expected: required,
                actual: self.evidence_level,
            });
        }
        match &self.value {
            MetricValue::Available { value } => Ok(value),
            MetricValue::Unavailable { reason, detail } => {
                Err(InsightsError::InvalidTokenTelemetry(format!(
                    "Metric unavailable ({reason}){}",
                    detail
                        .as_deref()
                        .map(|d| format!(": {d}"))
                        .unwrap_or_default()
                )))
            }
        }
    }
}

/// Percentage ratio preserving the exact integer numerator and denominator.
/// Rejects `NaN`, `+inf`, `-inf`, and zero denominators.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RatioMetric {
    /// Raw numerator (signed so negative savings / overhead remain negative).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub numerator: Option<i128>,
    /// Raw denominator (always unsigned).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub denominator: Option<u64>,
    /// Derived percentage (`100 * numerator / denominator`), or `Unavailable`.
    pub percent: MetricValue<f64>,
    pub evidence_level: EvidenceLevel,
    pub source: MeasurementSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limitations: Vec<String>,
}

impl RatioMetric {
    /// Compute `100.0 * numerator / denominator`, returning `Unavailable(ZeroDenominator)`
    /// if `denominator == 0` while preserving raw values.
    pub fn from_percentage_parts(
        numerator: i128,
        denominator: u64,
        evidence_level: EvidenceLevel,
        source: MeasurementSource,
        measured_at: Option<DateTime<Utc>>,
    ) -> Result<Self, InsightsError> {
        source.validate_for_level(evidence_level)?;
        if denominator == 0 {
            return Ok(Self {
                numerator: Some(numerator),
                denominator: Some(0),
                percent: MetricValue::unavailable(
                    UnavailableReason::ZeroDenominator,
                    Some("Denominator is 0; percentage is undefined".to_string()),
                ),
                evidence_level,
                source,
                measured_at,
                limitations: Vec::new(),
            });
        }
        let pct = (numerator as f64 / denominator as f64) * 100.0;
        if !pct.is_finite() {
            return Err(InsightsError::NonFiniteMetric("ratio percentage"));
        }
        Ok(Self {
            numerator: Some(numerator),
            denominator: Some(denominator),
            percent: MetricValue::available(pct),
            evidence_level,
            source,
            measured_at,
            limitations: Vec::new(),
        })
    }

    /// Construct an unavailable ratio with optional raw numerator/denominator preserved.
    pub fn unavailable(
        reason: UnavailableReason,
        detail: Option<String>,
        numerator: Option<i128>,
        denominator: Option<u64>,
        evidence_level: EvidenceLevel,
        source: MeasurementSource,
        measured_at: Option<DateTime<Utc>>,
    ) -> Self {
        Self {
            numerator,
            denominator,
            percent: MetricValue::unavailable(reason, detail),
            evidence_level,
            source,
            measured_at,
            limitations: Vec::new(),
        }
    }
}
