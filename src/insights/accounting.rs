//! Pure integer-safe accounting formulas for Engram Efficiency Insights (Phase 1).
//!
//! # Guarantees
//! - Zero floating-point currency math: all prices and costs use integer [`MicroDollars`]
//!   with ceiling division per bucket.
//! - Zero silent substitution of `None` -> `0` and zero silently dropped input tokens.
//! - Negative savings remain negative (overhead is never clamped to `0`).
//! - Zero denominators return [`UnavailableReason::ZeroDenominator`] with raw counts retained.
//! - Provider-reported and provider-billed costs are never populated from estimates.

use crate::empirical_live::budget::MicroDollars;
use crate::insights::evidence::{
    EvidenceLevel, InsightsError, MeasurementSource, MetricRecord, MetricValue, RatioMetric,
    UnavailableReason,
};
use crate::insights::schema::{
    CacheRateFallbackPolicy, CanonicalTokenUsage, CostBreakdown, CostEvidenceKind,
    EstimatedCostRecord, PricingSnapshot, canonical_pricing_sha256, canonical_usage_sha256,
};
use chrono::{DateTime, Utc};

const ONE_MILLION: u128 = 1_000_000;

/// Compute exact integer ceiling cost: `ceil((tokens * price_per_million) / 1_000_000)`.
///
/// Uses `u128` for the intermediate product to avoid spurious overflow, then checks
/// conversion back into `u64` `MicroDollars`.
pub fn calculate_token_cost_ceil(
    tokens: u64,
    price_per_million: MicroDollars,
) -> Result<MicroDollars, InsightsError> {
    let product = (tokens as u128) * (price_per_million.0 as u128);
    let q = product / ONE_MILLION;
    let r = product % ONE_MILLION;
    let micros_u128 = if r > 0 { q + 1 } else { q };
    let micros =
        u64::try_from(micros_u128).map_err(|_| InsightsError::ArithmeticOverflow("token cost"))?;
    Ok(MicroDollars::from_micros(micros))
}

fn cost_for_optional_rate(
    tokens: u64,
    explicit_rate: Option<MicroDollars>,
    fallback_rate: MicroDollars,
    policy: CacheRateFallbackPolicy,
    bucket_name: &str,
) -> MetricValue<MicroDollars> {
    if tokens == 0 {
        return MetricValue::available(MicroDollars::ZERO);
    }
    let rate = match (explicit_rate, policy) {
        (Some(r), _) => r,
        (None, CacheRateFallbackPolicy::UseInputRate) => fallback_rate,
        (None, CacheRateFallbackPolicy::RequireExplicitRate) => {
            return MetricValue::unavailable(
                UnavailableReason::MissingPricingRate,
                Some(format!(
                    "Nonzero {bucket_name} ({tokens} tokens) requires an explicit pricing rate"
                )),
            );
        }
    };
    match calculate_token_cost_ceil(tokens, rate) {
        Ok(cost) => MetricValue::available(cost),
        Err(_) => MetricValue::unavailable(
            UnavailableReason::ArithmeticOverflow,
            Some(format!("Overflow calculating cost for {bucket_name}")),
        ),
    }
}

fn default_unavailable_provider_costs(
    measured_at: Option<DateTime<Utc>>,
) -> (MetricRecord<MicroDollars>, MetricRecord<MicroDollars>) {
    (
        MetricRecord::unavailable(
            UnavailableReason::MissingProviderTelemetry,
            Some("Provider response did not supply reported monetary cost".into()),
            EvidenceLevel::ProviderVerified,
            MeasurementSource::unavailable("provider_reported_cost"),
            measured_at,
        ),
        MetricRecord::unavailable(
            UnavailableReason::MissingProviderTelemetry,
            Some("No invoice or billing export linked to this record".into()),
            EvidenceLevel::ProviderVerified,
            MeasurementSource::unavailable("provider_billed_cost"),
            measured_at,
        ),
    )
}

fn unavailable_breakdown(
    usage: &CanonicalTokenUsage,
    pricing: &PricingSnapshot,
    reason: UnavailableReason,
    detail: String,
    est_source: MeasurementSource,
    measured_at: Option<DateTime<Utc>>,
) -> CostBreakdown {
    let (provider_reported_cost, provider_billed_cost) =
        default_unavailable_provider_costs(measured_at);
    CostBreakdown {
        currency: pricing.currency.clone(),
        input_cost_micros: MetricValue::unavailable(reason, Some(detail.clone())),
        cache_read_cost_micros: MetricValue::unavailable(reason, Some(detail.clone())),
        cache_write_cost_micros: MetricValue::unavailable(reason, Some(detail.clone())),
        output_cost_micros: MetricValue::unavailable(reason, Some(detail.clone())),
        estimated_total_cost: EstimatedCostRecord {
            value: MetricValue::unavailable(reason, Some(detail)),
            cost_evidence: CostEvidenceKind::PricingTableEstimate,
            is_estimate: true,
            invoice_verified: false,
            input_usage_evidence_level: usage.evidence_level,
            source: est_source,
            measured_at,
            limitations: Vec::new(),
        },
        provider_reported_cost,
        provider_billed_cost,
        pricing_snapshot: Some(pricing.clone()),
        usage_sha256: Some(canonical_usage_sha256(usage)),
        pricing_sha256: Some(canonical_pricing_sha256(pricing)),
        invoice_evidence: None,
    }
}

/// Compute a full integer [`CostBreakdown`] for `usage` under `pricing`.
///
/// Guarantees:
/// - Rejects mismatched provider/model between `usage` and `pricing`.
/// - Never drops residual tokens when partial buckets sum to less than reported total input.
/// - Properly handles known subset cache buckets (e.g., adapted OpenAI records with
///   `prompt_tokens` + `cached_input_tokens` and `cache_write_input_tokens = None`).
/// - Classifies `estimated_total_cost` explicitly as [`CostEvidenceKind::PricingTableEstimate`]
///   (`is_estimate: true`, `invoice_verified: false`), keeping the token input's
///   `EvidenceLevel` in `input_usage_evidence_level` rather than masquerading as
///   `PROVIDER_VERIFIED` cost.
/// - Embeds deterministic `usage_sha256` and `pricing_sha256` bindings.
/// - `provider_reported_cost` and `provider_billed_cost` remain `Unavailable`.
pub fn calculate_cost_breakdown(
    usage: &CanonicalTokenUsage,
    pricing: &PricingSnapshot,
    measured_at: Option<DateTime<Utc>>,
) -> CostBreakdown {
    let est_source = MeasurementSource::pricing_estimate(
        pricing.provider.as_str(),
        &pricing.model_id,
        &pricing.source,
        &pricing.effective_date,
    );
    let (provider_reported_cost, provider_billed_cost) =
        default_unavailable_provider_costs(measured_at);

    if let Err(err) = pricing.validate() {
        return unavailable_breakdown(
            usage,
            pricing,
            UnavailableReason::MissingPricingRate,
            err.to_string(),
            est_source,
            measured_at,
        );
    }

    if let Err(err) = usage.validate() {
        return unavailable_breakdown(
            usage,
            pricing,
            UnavailableReason::InvalidTokenTelemetry,
            err.to_string(),
            est_source,
            measured_at,
        );
    }

    // Enforce provider/model match whenever usage carries provider/model identity.
    if let Some(ref p) = usage.provider
        && p != &pricing.provider
    {
        return unavailable_breakdown(
            usage,
            pricing,
            UnavailableReason::IncompatibleComparison,
            format!(
                "Pricing provider ({}) does not match usage provider ({})",
                pricing.provider.as_str(),
                p.as_str()
            ),
            est_source,
            measured_at,
        );
    }
    if let Some(ref m) = usage.model_id
        && m != &pricing.model_id
    {
        return unavailable_breakdown(
            usage,
            pricing,
            UnavailableReason::IncompatibleComparison,
            format!(
                "Pricing model_id ({}) does not match usage model_id ({m})",
                pricing.model_id
            ),
            est_source,
            measured_at,
        );
    }

    let missing_bucket_reason = if usage.evidence_level == EvidenceLevel::LocallyTokenized {
        UnavailableReason::UnsupportedMetric
    } else {
        UnavailableReason::MissingProviderTelemetry
    };
    let missing_total_reason = if usage.evidence_level == EvidenceLevel::LocallyTokenized {
        UnavailableReason::MissingTokenizer
    } else {
        UnavailableReason::MissingProviderTelemetry
    };

    let mut limitations = Vec::new();
    let (input_cost_micros, cache_read_cost_micros, cache_write_cost_micros) = match (
        usage.uncached_input_tokens,
        usage.provider_reported_total_input_tokens,
    ) {
        (Some(uncached), reported_opt) => {
            let known_read = usage.cache_read_input_tokens.unwrap_or(0);
            let known_write = usage.cache_write_input_tokens.unwrap_or(0);
            let partial_sum = match uncached
                .checked_add(known_read)
                .and_then(|s| s.checked_add(known_write))
            {
                Some(s) => s,
                None => {
                    return unavailable_breakdown(
                        usage,
                        pricing,
                        UnavailableReason::ArithmeticOverflow,
                        "Overflow summing input buckets".into(),
                        est_source,
                        measured_at,
                    );
                }
            };
            // Refuse to silently drop residual tokens if reported total exceeds partial buckets.
            if let Some(reported) = reported_opt
                && partial_sum < reported
            {
                return unavailable_breakdown(
                    usage,
                    pricing,
                    UnavailableReason::MissingProviderTelemetry,
                    format!(
                        "Partial input buckets ({partial_sum}) are less than provider_reported_total_input_tokens ({reported}); cannot drop missing residual tokens"
                    ),
                    est_source,
                    measured_at,
                );
            }

            let uncached_cost =
                match calculate_token_cost_ceil(uncached, pricing.input_cost_per_million) {
                    Ok(c) => MetricValue::available(c),
                    Err(_) => MetricValue::unavailable(
                        UnavailableReason::ArithmeticOverflow,
                        Some("Overflow calculating uncached input cost".into()),
                    ),
                };
            let read_cost = match usage.cache_read_input_tokens {
                Some(r) => cost_for_optional_rate(
                    r,
                    pricing.cache_read_cost_per_million,
                    pricing.input_cost_per_million,
                    pricing.cache_rate_fallback,
                    "cache_read_input_tokens",
                ),
                None => {
                    limitations.push(
                        "cache_read_input_tokens absent: omitted bucket contributed 0 to estimate"
                            .to_string(),
                    );
                    MetricValue::unavailable(
                        missing_bucket_reason,
                        Some("cache_read_input_tokens absent".into()),
                    )
                }
            };
            let write_cost = match usage.cache_write_input_tokens {
                Some(w) => cost_for_optional_rate(
                    w,
                    pricing.cache_write_cost_per_million,
                    pricing.input_cost_per_million,
                    pricing.cache_rate_fallback,
                    "cache_write_input_tokens",
                ),
                None => {
                    limitations.push(
                        "cache_write_input_tokens absent: omitted bucket contributed 0 to estimate"
                            .to_string(),
                    );
                    MetricValue::unavailable(
                        missing_bucket_reason,
                        Some("cache_write_input_tokens absent".into()),
                    )
                }
            };
            (uncached_cost, read_cost, write_cost)
        }
        (None, Some(reported_total)) => {
            // Provider gave total input without an explicit `uncached_input_tokens` bucket.
            // Credit any known cache-read/cache-write subsets without double-counting,
            // and price remaining input tokens conservatively at the uncached input rate.
            let known_read = usage.cache_read_input_tokens.unwrap_or(0);
            let known_write = usage.cache_write_input_tokens.unwrap_or(0);
            let known_cached = match known_read.checked_add(known_write) {
                Some(s) if s <= reported_total => s,
                Some(s) => {
                    return unavailable_breakdown(
                        usage,
                        pricing,
                        UnavailableReason::InvalidTokenTelemetry,
                        format!(
                            "Known cache buckets ({s}) exceed provider_reported_total_input_tokens ({reported_total})"
                        ),
                        est_source,
                        measured_at,
                    );
                }
                None => {
                    return unavailable_breakdown(
                        usage,
                        pricing,
                        UnavailableReason::ArithmeticOverflow,
                        "Overflow summing known cache buckets".into(),
                        est_source,
                        measured_at,
                    );
                }
            };
            let residual_input = reported_total - known_cached;
            let input_cost =
                match calculate_token_cost_ceil(residual_input, pricing.input_cost_per_million) {
                    Ok(c) => MetricValue::available(c),
                    Err(_) => MetricValue::unavailable(
                        UnavailableReason::ArithmeticOverflow,
                        Some("Overflow calculating residual input cost".into()),
                    ),
                };
            let read_cost = match usage.cache_read_input_tokens {
                Some(r) => cost_for_optional_rate(
                    r,
                    pricing.cache_read_cost_per_million,
                    pricing.input_cost_per_million,
                    pricing.cache_rate_fallback,
                    "cache_read_input_tokens",
                ),
                None => {
                    limitations.push(
                        "cache_read_input_tokens absent: remaining input priced at uncached input rate (not guaranteed upper bound if cache-write applies)"
                            .to_string(),
                    );
                    MetricValue::unavailable(
                        missing_bucket_reason,
                        Some("cache_read_input_tokens absent; remaining input priced at uncached rate".into()),
                    )
                }
            };
            let write_cost = match usage.cache_write_input_tokens {
                Some(w) => cost_for_optional_rate(
                    w,
                    pricing.cache_write_cost_per_million,
                    pricing.input_cost_per_million,
                    pricing.cache_rate_fallback,
                    "cache_write_input_tokens",
                ),
                None => {
                    limitations.push(
                        "cache_write_input_tokens absent: remaining input priced at uncached input rate (not guaranteed upper bound if cache-write applies)"
                            .to_string(),
                    );
                    MetricValue::unavailable(
                        missing_bucket_reason,
                        Some("cache_write_input_tokens absent; remaining input priced at uncached rate".into()),
                    )
                }
            };
            (input_cost, read_cost, write_cost)
        }
        (None, None) => (
            MetricValue::unavailable(
                missing_total_reason,
                Some("Input tokens unavailable".into()),
            ),
            MetricValue::unavailable(
                missing_total_reason,
                Some("Cache-read tokens unavailable".into()),
            ),
            MetricValue::unavailable(
                missing_total_reason,
                Some("Cache-write tokens unavailable".into()),
            ),
        ),
    };

    let output_cost_micros = match usage.output_tokens {
        Some(o) => match calculate_token_cost_ceil(o, pricing.output_cost_per_million) {
            Ok(c) => MetricValue::available(c),
            Err(_) => MetricValue::unavailable(
                UnavailableReason::ArithmeticOverflow,
                Some("Overflow calculating output cost".into()),
            ),
        },
        None => MetricValue::unavailable(
            missing_total_reason,
            Some("Output tokens unavailable".into()),
        ),
    };

    let cache_read_term = match (&usage.cache_read_input_tokens, &cache_read_cost_micros) {
        (Some(_), MetricValue::Available { value }) => Ok(*value),
        (Some(_), MetricValue::Unavailable { reason, detail }) => Err((*reason, detail.clone())),
        (None, _) => Ok(MicroDollars::ZERO),
    };
    let cache_write_term = match (&usage.cache_write_input_tokens, &cache_write_cost_micros) {
        (Some(_), MetricValue::Available { value }) => Ok(*value),
        (Some(_), MetricValue::Unavailable { reason, detail }) => Err((*reason, detail.clone())),
        (None, _) => Ok(MicroDollars::ZERO),
    };

    // Total cost is always tagged `CostEvidenceKind::PricingTableEstimate` with
    // `is_estimate = true` and `invoice_verified = false`, keeping the input token
    // usage's `EvidenceLevel` in `input_usage_evidence_level`.
    let estimated_total_cost = match (
        &input_cost_micros,
        &output_cost_micros,
        cache_read_term,
        cache_write_term,
    ) {
        (
            MetricValue::Available { value: inp },
            MetricValue::Available { value: out },
            Ok(read_c),
            Ok(write_c),
        ) => match inp
            .checked_add(*out)
            .and_then(|s| s.checked_add(read_c))
            .and_then(|s| s.checked_add(write_c))
        {
            Ok(total) => {
                limitations.push(
                    "estimated_from_pricing_snapshot: NOT provider-verified or invoice-verified cost"
                        .to_string(),
                );
                EstimatedCostRecord {
                    value: MetricValue::available(total),
                    cost_evidence: CostEvidenceKind::PricingTableEstimate,
                    is_estimate: true,
                    invoice_verified: false,
                    input_usage_evidence_level: usage.evidence_level,
                    source: est_source,
                    measured_at,
                    limitations,
                }
            }
            Err(_) => EstimatedCostRecord {
                value: MetricValue::unavailable(
                    UnavailableReason::ArithmeticOverflow,
                    Some("Overflow summing cost breakdown".into()),
                ),
                cost_evidence: CostEvidenceKind::PricingTableEstimate,
                is_estimate: true,
                invoice_verified: false,
                input_usage_evidence_level: usage.evidence_level,
                source: est_source,
                measured_at,
                limitations,
            },
        },
        (MetricValue::Unavailable { reason, detail }, _, _, _)
        | (_, MetricValue::Unavailable { reason, detail }, _, _) => EstimatedCostRecord {
            value: MetricValue::unavailable(*reason, detail.clone()),
            cost_evidence: CostEvidenceKind::PricingTableEstimate,
            is_estimate: true,
            invoice_verified: false,
            input_usage_evidence_level: usage.evidence_level,
            source: est_source,
            measured_at,
            limitations,
        },
        (_, _, Err((reason, detail)), _) | (_, _, _, Err((reason, detail))) => {
            EstimatedCostRecord {
                value: MetricValue::unavailable(reason, detail),
                cost_evidence: CostEvidenceKind::PricingTableEstimate,
                is_estimate: true,
                invoice_verified: false,
                input_usage_evidence_level: usage.evidence_level,
                source: est_source,
                measured_at,
                limitations,
            }
        }
    };

    CostBreakdown {
        currency: pricing.currency.clone(),
        input_cost_micros,
        cache_read_cost_micros,
        cache_write_cost_micros,
        output_cost_micros,
        estimated_total_cost,
        provider_reported_cost,
        provider_billed_cost,
        pricing_snapshot: Some(pricing.clone()),
        usage_sha256: Some(canonical_usage_sha256(usage)),
        pricing_sha256: Some(canonical_pricing_sha256(pricing)),
        invoice_evidence: None,
    }
}

/// Compute net input token savings (`baseline - engram`) and savings percentage
/// (`100 * (baseline - engram) / baseline`), keeping negative values as overhead.
pub fn calculate_token_savings(
    baseline_input_tokens: MetricValue<u64>,
    engram_input_tokens: MetricValue<u64>,
    source: MeasurementSource,
    measured_at: Option<DateTime<Utc>>,
) -> Result<(MetricRecord<i128>, RatioMetric), InsightsError> {
    match (baseline_input_tokens, engram_input_tokens) {
        (MetricValue::Available { value: base }, MetricValue::Available { value: eng }) => {
            let diff = (base as i128) - (eng as i128);
            let net = MetricRecord::available(
                diff,
                EvidenceLevel::CounterfactualBenchmark,
                source.clone(),
                measured_at,
            )?;
            let ratio = RatioMetric::from_percentage_parts(
                diff,
                base,
                EvidenceLevel::CounterfactualBenchmark,
                source,
                measured_at,
            )?;
            Ok((net, ratio))
        }
        (MetricValue::Unavailable { reason, detail }, _)
        | (_, MetricValue::Unavailable { reason, detail }) => {
            let net = MetricRecord::unavailable(
                reason,
                detail.clone(),
                EvidenceLevel::CounterfactualBenchmark,
                source.clone(),
                measured_at,
            );
            let ratio = RatioMetric::unavailable(
                reason,
                detail,
                None,
                None,
                EvidenceLevel::CounterfactualBenchmark,
                source,
                measured_at,
            );
            Ok((net, ratio))
        }
    }
}

/// Compute reduction percentage `100 * (baseline - engram) / baseline` for counts
/// (e.g., logical model requests or host-instrumented agent tool calls).
pub fn calculate_reduction_ratio(
    baseline: Option<u64>,
    engram: Option<u64>,
    missing_reason: UnavailableReason,
    evidence_level: EvidenceLevel,
    source: MeasurementSource,
    measured_at: Option<DateTime<Utc>>,
) -> Result<RatioMetric, InsightsError> {
    match (baseline, engram) {
        (Some(base), Some(eng)) => {
            let diff = (base as i128) - (eng as i128);
            RatioMetric::from_percentage_parts(diff, base, evidence_level, source, measured_at)
        }
        _ => Ok(RatioMetric::unavailable(
            missing_reason,
            Some("Both baseline and Engram counts are required for reduction ratio".into()),
            None,
            baseline,
            evidence_level,
            source,
            measured_at,
        )),
    }
}

/// Compute signed estimated cost savings in integer micro-dollars (`baseline - engram`).
/// Returns `Unavailable` if either estimate is missing, currencies differ, or pricing
/// schedules differ between baseline and Engram.
pub fn calculate_estimated_cost_savings(
    baseline: &CostBreakdown,
    engram: &CostBreakdown,
    source: MeasurementSource,
    measured_at: Option<DateTime<Utc>>,
) -> MetricRecord<i128> {
    if baseline.currency != engram.currency {
        return MetricRecord::unavailable(
            UnavailableReason::IncompatibleComparison,
            Some(format!(
                "Currency mismatch: {} vs {}",
                baseline.currency, engram.currency
            )),
            EvidenceLevel::CounterfactualBenchmark,
            source,
            measured_at,
        );
    }
    if baseline.pricing_snapshot.is_none()
        || engram.pricing_snapshot.is_none()
        || baseline.pricing_sha256.is_none()
        || engram.pricing_sha256.is_none()
        || baseline.pricing_snapshot != engram.pricing_snapshot
        || baseline.pricing_sha256 != engram.pricing_sha256
    {
        return MetricRecord::unavailable(
            UnavailableReason::IncompatibleComparison,
            Some(
                "Estimated cost savings requires matching present pricing_snapshot and pricing_sha256 on both sides"
                    .into(),
            ),
            EvidenceLevel::CounterfactualBenchmark,
            source,
            measured_at,
        );
    }
    if baseline.estimated_total_cost.cost_evidence != CostEvidenceKind::PricingTableEstimate
        || engram.estimated_total_cost.cost_evidence != CostEvidenceKind::PricingTableEstimate
        || !baseline.estimated_total_cost.is_estimate
        || !engram.estimated_total_cost.is_estimate
        || baseline.estimated_total_cost.invoice_verified
        || engram.estimated_total_cost.invoice_verified
        || baseline.estimated_total_cost.source.invoice_verified
        || engram.estimated_total_cost.source.invoice_verified
        || baseline.estimated_total_cost.input_usage_evidence_level
            != engram.estimated_total_cost.input_usage_evidence_level
    {
        return MetricRecord::unavailable(
            UnavailableReason::IncompatibleComparison,
            Some("Estimated cost savings requires valid PRICING_TABLE_ESTIMATE inputs with matching input_usage_evidence_level".into()),
            EvidenceLevel::CounterfactualBenchmark,
            source,
            measured_at,
        );
    }
    match (
        &baseline.estimated_total_cost.value,
        &engram.estimated_total_cost.value,
    ) {
        (MetricValue::Available { value: b }, MetricValue::Available { value: e }) => {
            let diff = (b.0 as i128) - (e.0 as i128);
            MetricRecord::available(
                diff,
                EvidenceLevel::CounterfactualBenchmark,
                source,
                measured_at,
            )
            .unwrap_or_else(|err| {
                MetricRecord::unavailable(
                    UnavailableReason::InvalidTokenTelemetry,
                    Some(err.to_string()),
                    EvidenceLevel::CounterfactualBenchmark,
                    MeasurementSource::unavailable("cost_savings"),
                    measured_at,
                )
            })
            .with_limitation("estimated_cost_savings: NOT provider-billed savings")
        }
        (MetricValue::Unavailable { reason, detail }, _)
        | (_, MetricValue::Unavailable { reason, detail }) => MetricRecord::unavailable(
            *reason,
            detail.clone(),
            EvidenceLevel::CounterfactualBenchmark,
            source,
            measured_at,
        ),
    }
}
