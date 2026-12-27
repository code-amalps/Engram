//! Engram Efficiency Insights — Phase 1 measurement contracts & accounting.
//!
//! This module defines the pure, local-first, dependency-free data contracts and
//! integer-safe accounting functions for Efficiency Insights:
//! - [`evidence`]: Explicit evidence levels, provenance, typed unavailable values, and ratios.
//! - [`schema`]: Unified `CanonicalTokenUsage`, provider normalizers (Anthropic, OpenAI),
//!   disjoint request/tool count models, and pricing/cost records.
//! - [`accounting`]: Integer micro-dollar cost math, net token savings, reduction ratios,
//!   and signed estimated cost savings.
//! - [`comparison`]: Counterfactual pair comparability checks and evaluation contracts.
//!
//! Phase 1 intentionally contains NO SQLite persistence, CLI commands, MCP resources,
//! network clients, or editor adapters.

pub mod accounting;
pub mod comparison;
pub mod evidence;
pub mod schema;

pub use accounting::{
    calculate_cost_breakdown, calculate_estimated_cost_savings, calculate_reduction_ratio,
    calculate_token_cost_ceil, calculate_token_savings,
};
pub use comparison::{
    ComparisonDescriptor, CounterfactualPair, IncompatibilityReason, PairEvaluationResult,
    SessionSnapshot, ValidPairEvaluation,
};
pub use evidence::{
    EvidenceLevel, InsightsError, MeasurementSource, MetricRecord, MetricValue, RatioMetric,
    UnavailableReason,
};
pub use schema::{
    CacheRateFallbackPolicy, CanonicalTokenUsage, ContextTokenBreakdown, CostBreakdown,
    CostEvidenceKind, EstimatedCostRecord, InvoiceAuthorityVerifier, InvoiceVerificationEvidence,
    PricingCategory, PricingSnapshot, ProviderKind, RequestLifecycleCounts, SessionStatus,
    ToolCallCounts, canonical_pricing_sha256, canonical_usage_sha256, normalize_anthropic_usage,
    normalize_openai_usage,
};
