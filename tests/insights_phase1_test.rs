//! Deterministic Phase 1 test suite for Engram Efficiency Insights contracts
//! and regression tests for verified `empirical_live` accounting defects and
//! independent review findings.

use chrono::{TimeZone, Utc};
use engram::empirical_live::anthropic::from_anthropic_response;
use engram::empirical_live::budget::{BudgetError, BudgetGuard, MicroDollars, ModelPricing};
use engram::empirical_live::provider::ProviderError;
use engram::empirical_live::schema::{TokenTelemetryError, TokenUsage as LiveTokenUsage};
use engram::insights::{
    CacheRateFallbackPolicy, CanonicalTokenUsage, ComparisonDescriptor, CostBreakdown,
    CostEvidenceKind, CounterfactualPair, EvidenceLevel, IncompatibilityReason, InsightsError,
    InvoiceAuthorityVerifier, InvoiceVerificationEvidence, MeasurementSource, MetricRecord,
    MetricValue, PairEvaluationResult, PricingCategory, PricingSnapshot, ProviderKind, RatioMetric,
    RequestLifecycleCounts, SessionSnapshot, SessionStatus, ToolCallCounts, UnavailableReason,
    calculate_cost_breakdown, calculate_estimated_cost_savings, calculate_reduction_ratio,
    calculate_token_cost_ceil, calculate_token_savings, canonical_pricing_sha256,
    canonical_usage_sha256, normalize_anthropic_usage, normalize_openai_usage,
};
use serde_json::json;

fn fixed_time() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 27, 12, 0, 0).unwrap()
}

fn sonnet_pricing(policy: CacheRateFallbackPolicy) -> PricingSnapshot {
    PricingSnapshot {
        provider: ProviderKind::Anthropic,
        model_id: "claude-3-7-sonnet-20250219".to_string(),
        currency: "USD".to_string(),
        input_cost_per_million: MicroDollars::from_micros(3_000_000),
        output_cost_per_million: MicroDollars::from_micros(15_000_000),
        cache_read_cost_per_million: Some(MicroDollars::from_micros(300_000)),
        cache_write_cost_per_million: Some(MicroDollars::from_micros(3_750_000)),
        cache_rate_fallback: policy,
        source: "reference-test-schedule".to_string(),
        effective_date: "2025-02-19".to_string(),
        pricing_category: PricingCategory::Standard,
    }
}

fn anthropic_no_write_rate_pricing(policy: CacheRateFallbackPolicy) -> PricingSnapshot {
    PricingSnapshot {
        provider: ProviderKind::Anthropic,
        model_id: "claude-3-7-sonnet-20250219".to_string(),
        currency: "USD".to_string(),
        input_cost_per_million: MicroDollars::from_micros(2_500_000),
        output_cost_per_million: MicroDollars::from_micros(10_000_000),
        cache_read_cost_per_million: Some(MicroDollars::from_micros(1_250_000)),
        cache_write_cost_per_million: None,
        cache_rate_fallback: policy,
        source: "reference-test-schedule".to_string(),
        effective_date: "2025-02-19".to_string(),
        pricing_category: PricingCategory::Standard,
    }
}

fn gpt4o_pricing(policy: CacheRateFallbackPolicy) -> PricingSnapshot {
    PricingSnapshot {
        provider: ProviderKind::OpenAi,
        model_id: "gpt-4o".to_string(),
        currency: "USD".to_string(),
        input_cost_per_million: MicroDollars::from_micros(2_500_000),
        output_cost_per_million: MicroDollars::from_micros(10_000_000),
        cache_read_cost_per_million: Some(MicroDollars::from_micros(1_250_000)),
        cache_write_cost_per_million: None,
        cache_rate_fallback: policy,
        source: "reference-test-schedule".to_string(),
        effective_date: "2025-01-01".to_string(),
        pricing_category: PricingCategory::Standard,
    }
}

fn base_descriptor() -> ComparisonDescriptor {
    ComparisonDescriptor {
        task_id: "task-001".to_string(),
        repo_revision: "c5c630be4e1bcf1fd63aa9672a64788a1344650d".to_string(),
        model_id: "claude-3-7-sonnet-20250219".to_string(),
        config_digest: "cfg-sha256-abc".to_string(),
        measurement_protocol: "engram-insights/v1".to_string(),
        provider: Some(ProviderKind::Anthropic),
        tokenizer_id: None,
        tokenizer_version: None,
    }
}

fn make_session(
    session_id: &str,
    status: SessionStatus,
    usage: CanonicalTokenUsage,
    descriptor: ComparisonDescriptor,
    logical_requests: Option<u64>,
    host_tools: ToolCallCounts,
    task_passed: Option<bool>,
) -> SessionSnapshot {
    let pricing = sonnet_pricing(CacheRateFallbackPolicy::RequireExplicitRate);
    let cost = Some(calculate_cost_breakdown(
        &usage,
        &pricing,
        Some(fixed_time()),
    ));
    SessionSnapshot {
        session_id: session_id.to_string(),
        adapter_id: "test-harness".to_string(),
        descriptor,
        status,
        token_usage: usage,
        lifecycle: RequestLifecycleCounts {
            conversation_turns: Some(1),
            logical_model_requests: logical_requests,
            network_attempts: logical_requests,
            retries: Some(0),
            failed_requests: Some(0),
            model_round_trips: logical_requests,
        },
        tools: host_tools,
        context_breakdown: None,
        cost,
        task_passed,
        measured_at: Some(fixed_time()),
    }
}

// 1. Token usage serialization and deserialization
#[test]
fn test_canonical_token_usage_serde_roundtrip() {
    let usage = normalize_anthropic_usage(
        &json!({
            "input_tokens": 1500,
            "cache_read_input_tokens": 500,
            "cache_creation_input_tokens": 100,
            "output_tokens": 250
        }),
        "claude-3-7-sonnet-20250219",
        Some("msg_001".to_string()),
        Some(fixed_time()),
    )
    .unwrap();
    let encoded = serde_json::to_string(&usage).unwrap();
    assert!(encoded.contains("\"PROVIDER_VERIFIED\""));
    let decoded: CanonicalTokenUsage = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded, usage);

    // Omitted fields stay absent in serialized JSON and deserialize as None.
    let minimal = normalize_anthropic_usage(
        &json!({ "input_tokens": 42, "output_tokens": 7 }),
        "claude-3-7-sonnet-20250219",
        None,
        None,
    )
    .unwrap();
    let min_json = serde_json::to_string(&minimal).unwrap();
    assert!(!min_json.contains("cache_read_input_tokens"));
    assert!(!min_json.contains("cache_write_input_tokens"));
    let min_decoded: CanonicalTokenUsage = serde_json::from_str(&min_json).unwrap();
    assert_eq!(min_decoded.cache_read_input_tokens, None);
    assert_eq!(min_decoded.cache_write_input_tokens, None);
}

// 2. Missing provider fields remain unavailable (never fabricated as zero)
#[test]
fn test_missing_provider_fields_remain_unavailable() {
    let usage =
        normalize_anthropic_usage(&json!({}), "claude-3-7-sonnet-20250219", None, None).unwrap();
    assert_eq!(usage.uncached_input_tokens, None);
    assert_eq!(usage.cache_read_input_tokens, None);
    assert_eq!(usage.cache_write_input_tokens, None);
    assert_eq!(usage.output_tokens, None);
    assert_eq!(usage.derived_total_input_tokens, None);
    assert_eq!(
        usage.effective_total_input_tokens().unavailable_reason(),
        Some(UnavailableReason::MissingProviderTelemetry)
    );

    let cost = calculate_cost_breakdown(
        &usage,
        &sonnet_pricing(CacheRateFallbackPolicy::RequireExplicitRate),
        None,
    );
    assert_eq!(
        cost.estimated_total_cost.value.unavailable_reason(),
        Some(UnavailableReason::MissingProviderTelemetry)
    );
    assert_eq!(
        cost.provider_billed_cost.value.unavailable_reason(),
        Some(UnavailableReason::MissingProviderTelemetry)
    );
    assert_eq!(
        cost.provider_reported_cost.value.unavailable_reason(),
        Some(UnavailableReason::MissingProviderTelemetry)
    );

    // Explicit JSON null on Anthropic cache buckets must be rejected (Finding 7).
    let null_cache = normalize_anthropic_usage(
        &json!({ "input_tokens": 800, "cache_read_input_tokens": null, "output_tokens": 120 }),
        "claude-3-7-sonnet-20250219",
        None,
        None,
    );
    assert!(matches!(
        null_cache,
        Err(InsightsError::InvalidTokenTelemetry(_))
    ));
}

// 3. Anthropic disjoint input-bucket normalization (+ regression on empirical_live::anthropic)
#[test]
fn test_anthropic_disjoint_input_bucket_normalization() {
    let raw = json!({
        "input_tokens": 1500,
        "cache_read_input_tokens": 500,
        "cache_creation_input_tokens": 100,
        "output_tokens": 250
    });
    let canon = normalize_anthropic_usage(&raw, "claude-3-7-sonnet-20250219", None, None).unwrap();
    assert_eq!(canon.uncached_input_tokens, Some(1500));
    assert_eq!(canon.cache_read_input_tokens, Some(500));
    assert_eq!(canon.cache_write_input_tokens, Some(100));
    assert_eq!(canon.output_tokens, Some(250));
    assert_eq!(canon.derived_total_input_tokens, Some(2100));
    assert_eq!(
        canon.effective_total_input_tokens().as_option(),
        Some(&2100)
    );
    assert_eq!(
        canon.effective_total_billed_tokens().as_option(),
        Some(&2350)
    );

    // Omitted cache buckets remain None while input_tokens drives total input.
    let no_cache = normalize_anthropic_usage(
        &json!({ "input_tokens": 800, "output_tokens": 120 }),
        "claude-3-7-sonnet-20250219",
        None,
        None,
    )
    .unwrap();
    assert_eq!(no_cache.cache_read_input_tokens, None);
    assert_eq!(no_cache.cache_write_input_tokens, None);
    assert_eq!(no_cache.derived_total_input_tokens, Some(800));

    // Regression: empirical_live::anthropic::from_anthropic_response must include cache_creation
    // and reject malformed non-integer cache fields (Finding 6).
    let msg = json!({
        "id": "msg_reg_001",
        "type": "message",
        "role": "assistant",
        "model": "claude-3-7-sonnet-20250219",
        "content": [{ "type": "text", "text": "ok" }],
        "stop_reason": "end_turn",
        "usage": raw
    });
    let resp = from_anthropic_response(&msg).unwrap();
    assert_eq!(resp.usage.prompt_tokens, Some(2100));
    assert_eq!(resp.usage.cached_input_tokens, Some(500));
    assert_eq!(resp.usage.cache_write_tokens, Some(100));
    assert_eq!(resp.usage.total_tokens, Some(2350));
    assert_eq!(resp.usage.billed_tokens(), Some(2350));

    for bad_val in [json!("100"), json!(-50), json!(12.5), json!(true)] {
        let bad_msg = json!({
            "id": "msg_bad_cache",
            "type": "message",
            "role": "assistant",
            "model": "claude-3-7-sonnet-20250219",
            "content": [{ "type": "text", "text": "ok" }],
            "stop_reason": "end_turn",
            "usage": {
                "input_tokens": 100,
                "cache_creation_input_tokens": bad_val,
                "output_tokens": 10
            }
        });
        assert!(matches!(
            from_anthropic_response(&bad_msg),
            Err(ProviderError::MalformedResponse(_))
        ));
    }

    // Missing input_tokens stays None in CanonicalTokenUsage even if cache fields are present.
    let missing_in = normalize_anthropic_usage(
        &json!({ "cache_read_input_tokens": 300, "output_tokens": 20 }),
        "claude-3-7-sonnet-20250219",
        None,
        None,
    )
    .unwrap();
    assert_eq!(missing_in.uncached_input_tokens, None);
    assert_eq!(missing_in.cache_read_input_tokens, Some(300));
    assert_eq!(missing_in.derived_total_input_tokens, None);
}

// 4. OpenAI cached-token normalization (non-additive subset rule)
#[test]
fn test_openai_cached_token_normalization() {
    let raw = json!({
        "prompt_tokens": 10000,
        "completion_tokens": 1000,
        "total_tokens": 11000,
        "prompt_tokens_details": { "cached_tokens": 4000 }
    });
    let canon = normalize_openai_usage(&raw, "gpt-4o", Some("chatcmpl_1".into()), None).unwrap();
    assert_eq!(canon.uncached_input_tokens, Some(6000));
    assert_eq!(canon.cache_read_input_tokens, Some(4000));
    assert_eq!(canon.cache_write_input_tokens, None);
    assert_eq!(canon.output_tokens, Some(1000));
    assert_eq!(canon.provider_reported_total_input_tokens, Some(10000));
    assert_eq!(canon.derived_total_input_tokens, Some(10000));
    assert_eq!(canon.provider_reported_total_tokens, Some(11000));

    // Cost must NOT double-count the 4,000 cached tokens:
    // 6,000 * $2.50/MTok = 15,000 + 4,000 * $1.25/MTok = 5,000 + 1,000 * $10.00/MTok = 10,000 => 30,000 micros.
    let cost = calculate_cost_breakdown(
        &canon,
        &gpt4o_pricing(CacheRateFallbackPolicy::RequireExplicitRate),
        None,
    );
    assert_eq!(
        cost.estimated_total_cost.value.as_option(),
        Some(&MicroDollars::from_micros(30_000))
    );

    // Regression (Finding 3): adapted OpenAI LiveTokenUsage with cached_input_tokens = Some(4000)
    // and cache_write_tokens = None must calculate exact 30,000 micros instead of poisoning to Unavailable.
    let live_openai = LiveTokenUsage {
        prompt_tokens: Some(10_000),
        completion_tokens: Some(1_000),
        cached_input_tokens: Some(4_000),
        cache_write_tokens: None,
        total_tokens: Some(11_000),
    };
    let adapted_openai = CanonicalTokenUsage::from_empirical_live_usage(
        &live_openai,
        ProviderKind::OpenAi,
        "gpt-4o",
        None,
        None,
    )
    .unwrap();
    let adapted_cost = calculate_cost_breakdown(
        &adapted_openai,
        &gpt4o_pricing(CacheRateFallbackPolicy::RequireExplicitRate),
        None,
    );
    assert_eq!(
        adapted_cost.estimated_total_cost.value.as_option(),
        Some(&MicroDollars::from_micros(30_000))
    );

    // Absent prompt_tokens_details keeps uncached & cache_read None while preserving prompt_tokens.
    let no_details = normalize_openai_usage(
        &json!({ "prompt_tokens": 1000, "completion_tokens": 200, "total_tokens": 1200 }),
        "gpt-4o",
        None,
        None,
    )
    .unwrap();
    assert_eq!(no_details.uncached_input_tokens, None);
    assert_eq!(no_details.cache_read_input_tokens, None);
    assert_eq!(no_details.provider_reported_total_input_tokens, Some(1000));
    assert_eq!(
        no_details.effective_total_input_tokens().as_option(),
        Some(&1000)
    );

    // Reject impossible cached_tokens > prompt_tokens.
    let bad = normalize_openai_usage(
        &json!({
            "prompt_tokens": 500,
            "completion_tokens": 10,
            "prompt_tokens_details": { "cached_tokens": 600 }
        }),
        "gpt-4o",
        None,
        None,
    );
    assert!(matches!(bad, Err(InsightsError::InvalidTokenTelemetry(_))));

    // Reject inconsistent total_tokens.
    let bad_total = normalize_openai_usage(
        &json!({ "prompt_tokens": 500, "completion_tokens": 10, "total_tokens": 599 }),
        "gpt-4o",
        None,
        None,
    );
    assert!(matches!(
        bad_total,
        Err(InsightsError::InvalidTokenTelemetry(_))
    ));
}

// 5 & 6 & 7. Cache-write pricing inclusion, cache-read pricing inclusion, no double counting
// (+ regression test for empirical_live::budget::BudgetGuard::reconcile_turn)
#[test]
fn test_cache_write_and_read_pricing_and_budget_guard_regression() {
    // 1500 * $3.00/MTok = 4500; 500 * $0.30/MTok = 150; 100 * $3.75/MTok = 375; 250 * $15.00/MTok = 3750.
    // Total = 8775 micros (before fix: 8400 micros when cache_write was omitted).
    let usage = normalize_anthropic_usage(
        &json!({
            "input_tokens": 1500,
            "cache_read_input_tokens": 500,
            "cache_creation_input_tokens": 100,
            "output_tokens": 250
        }),
        "claude-3-7-sonnet-20250219",
        None,
        None,
    )
    .unwrap();
    let cost = calculate_cost_breakdown(
        &usage,
        &sonnet_pricing(CacheRateFallbackPolicy::RequireExplicitRate),
        None,
    );
    assert_eq!(
        cost.input_cost_micros.as_option(),
        Some(&MicroDollars::from_micros(4500))
    );
    assert_eq!(
        cost.cache_read_cost_micros.as_option(),
        Some(&MicroDollars::from_micros(150))
    );
    assert_eq!(
        cost.cache_write_cost_micros.as_option(),
        Some(&MicroDollars::from_micros(375))
    );
    assert_eq!(
        cost.output_cost_micros.as_option(),
        Some(&MicroDollars::from_micros(3750))
    );
    assert_eq!(
        cost.estimated_total_cost.value.as_option(),
        Some(&MicroDollars::from_micros(8775))
    );
    assert_eq!(
        cost.estimated_total_cost.cost_evidence,
        CostEvidenceKind::PricingTableEstimate
    );
    assert!(cost.estimated_total_cost.is_estimate);
    assert!(!cost.estimated_total_cost.invoice_verified);
    assert!(
        !cost.estimated_total_cost.source.invoice_verified,
        "Pricing estimate must never claim invoice verification"
    );
    assert_eq!(
        cost.estimated_total_cost.input_usage_evidence_level,
        EvidenceLevel::ProviderVerified
    );
    // Pricing-table estimate source must NOT pass PROVIDER_VERIFIED validation.
    assert!(
        cost.estimated_total_cost
            .source
            .validate_for_level(EvidenceLevel::ProviderVerified)
            .is_err()
    );
    assert!(cost.validate_against(&usage).is_ok());
    assert_eq!(
        cost.provider_billed_cost.value.unavailable_reason(),
        Some(UnavailableReason::MissingProviderTelemetry)
    );

    // Regression: partial input buckets must never silently drop residual tokens (Finding 2).
    let partial_drop = CanonicalTokenUsage {
        provider: Some(ProviderKind::Anthropic),
        model_id: Some("claude-3-7-sonnet-20250219".to_string()),
        response_id: None,
        evidence_level: EvidenceLevel::ProviderVerified,
        tokenizer_id: None,
        tokenizer_version: None,
        tokenizer_is_exact: None,
        uncached_input_tokens: Some(100),
        cache_read_input_tokens: None,
        cache_write_input_tokens: None,
        output_tokens: Some(50),
        provider_reported_total_input_tokens: Some(10_000),
        derived_total_input_tokens: None,
        provider_reported_total_tokens: None,
        raw_usage_metadata: None,
        measured_at: None,
    };
    let drop_cost = calculate_cost_breakdown(
        &partial_drop,
        &sonnet_pricing(CacheRateFallbackPolicy::RequireExplicitRate),
        None,
    );
    assert_eq!(
        drop_cost.estimated_total_cost.value.unavailable_reason(),
        Some(UnavailableReason::MissingProviderTelemetry)
    );

    // Regression: partial bucket exceeding reported total fails validate() (Finding 2).
    let mut bad_partial = partial_drop;
    bad_partial.uncached_input_tokens = Some(1000);
    bad_partial.cache_read_input_tokens = Some(4000);
    bad_partial.provider_reported_total_input_tokens = Some(2000);
    assert!(matches!(
        bad_partial.validate(),
        Err(InsightsError::InvalidTokenTelemetry(_))
    ));

    // Regression: ModelPricing::calculate_actual_cost_with_cache_write and reconcile_turn
    let pricing = ModelPricing::claude_3_7_sonnet();
    let actual_with_write = pricing
        .calculate_actual_cost_with_cache_write(2100, 250, Some(500), Some(100))
        .unwrap();
    assert_eq!(actual_with_write, MicroDollars::from_micros(8775));

    // Joint cache overflow check: 600 read + 500 write = 1100 > 1000 prompt must fail.
    let joint_err = pricing
        .calculate_actual_cost_with_cache_write(1000, 50, Some(600), Some(500))
        .unwrap_err();
    assert!(matches!(joint_err, BudgetError::InvalidTokenTelemetry(_)));

    // TokenUsage::validate also enforces combined read + write <= prompt_tokens.
    let invalid_live = LiveTokenUsage {
        prompt_tokens: Some(1000),
        completion_tokens: Some(50),
        cached_input_tokens: Some(600),
        cache_write_tokens: Some(500),
        total_tokens: Some(1050),
    };
    assert_eq!(
        invalid_live.validate(),
        Err(TokenTelemetryError::CacheExceedsPrompt {
            cached_tokens: 1100,
            prompt_tokens: 1000
        })
    );

    // BudgetGuard::reconcile_turn must charge cache_write_tokens exactly once.
    let guard = BudgetGuard::new(MicroDollars::ONE_DOLLAR);
    guard.register_pricing(pricing.clone()).unwrap();
    let worst = pricing.calculate_worst_case_cost(2100, 250).unwrap();
    let ticket = guard
        .reserve(worst, &pricing.model_id)
        .expect("reservation should succeed");
    let live_usage = LiveTokenUsage {
        prompt_tokens: Some(2100),
        completion_tokens: Some(250),
        cached_input_tokens: Some(500),
        cache_write_tokens: Some(100),
        total_tokens: Some(2350),
    };
    let receipt = guard.reconcile_turn(&ticket, &live_usage).unwrap();
    assert_eq!(receipt.actual_cost, MicroDollars::from_micros(8775));
}

// 8. Zero token usage
#[test]
fn test_zero_token_usage() {
    let usage = normalize_anthropic_usage(
        &json!({
            "input_tokens": 0,
            "cache_read_input_tokens": 0,
            "cache_creation_input_tokens": 0,
            "output_tokens": 0
        }),
        "claude-3-7-sonnet-20250219",
        None,
        None,
    )
    .unwrap();
    assert_eq!(usage.derived_total_input_tokens, Some(0));
    let cost = calculate_cost_breakdown(
        &usage,
        &sonnet_pricing(CacheRateFallbackPolicy::RequireExplicitRate),
        None,
    );
    assert_eq!(
        cost.estimated_total_cost.value.as_option(),
        Some(&MicroDollars::ZERO)
    );
}

// 9. Large token counts and arithmetic overflow handling
#[test]
fn test_large_token_counts_and_overflow() {
    // Realistic very large count (10B tokens @ $3.00/MTok = $30,000.00 = 30_000_000_000 micros)
    let cost =
        calculate_token_cost_ceil(10_000_000_000, MicroDollars::from_micros(3_000_000)).unwrap();
    assert_eq!(cost, MicroDollars::from_micros(30_000_000_000));

    // Regression (Finding 8): ModelPricing u128 intermediate handles 2T tokens @ $15/MTok ($30M)
    // without spurious u64 multiplication overflow.
    let model = ModelPricing::claude_3_7_sonnet();
    let large_model_cost = model
        .calculate_actual_cost(0, 2_000_000_000_000, None)
        .unwrap();
    assert_eq!(
        large_model_cost,
        MicroDollars::from_micros(30_000_000_000_000)
    );

    // True overflow beyond u64::MAX micro-dollars must fail cleanly.
    let overflow = calculate_token_cost_ceil(u64::MAX, MicroDollars::from_micros(15_000_000));
    assert_eq!(
        overflow,
        Err(InsightsError::ArithmeticOverflow("token cost"))
    );

    // Anthropic bucket overflow.
    let bucket_ovf = normalize_anthropic_usage(
        &json!({
            "input_tokens": u64::MAX,
            "cache_read_input_tokens": 1,
            "output_tokens": 0
        }),
        "claude-3-7-sonnet-20250219",
        None,
        None,
    );
    assert_eq!(
        bucket_ovf,
        Err(InsightsError::ArithmeticOverflow("Anthropic total input"))
    );
}

// 10. Micro-dollar rounding and ceiling behavior
#[test]
fn test_micro_dollar_ceiling_rounding() {
    assert_eq!(
        calculate_token_cost_ceil(1, MicroDollars::from_micros(3_750_000)).unwrap(),
        MicroDollars::from_micros(4)
    );
    assert_eq!(
        calculate_token_cost_ceil(1, MicroDollars::from_micros(300_000)).unwrap(),
        MicroDollars::from_micros(1)
    );
    assert_eq!(
        calculate_token_cost_ceil(100, MicroDollars::from_micros(3_750_000)).unwrap(),
        MicroDollars::from_micros(375)
    );
    assert_eq!(
        calculate_token_cost_ceil(0, MicroDollars::from_micros(15_000_000)).unwrap(),
        MicroDollars::ZERO
    );
}

// 11. Missing pricing rates & provider/model mismatch rejection
#[test]
fn test_missing_pricing_rates_fail_closed_unless_policy_allows() {
    let usage = normalize_anthropic_usage(
        &json!({
            "input_tokens": 1000,
            "cache_read_input_tokens": 0,
            "cache_creation_input_tokens": 500,
            "output_tokens": 100
        }),
        "claude-3-7-sonnet-20250219",
        None,
        None,
    )
    .unwrap();

    // Mismatched pricing provider/model (Anthropic usage vs GPT-4o pricing) must fail closed (Finding 5).
    let mismatch = calculate_cost_breakdown(
        &usage,
        &gpt4o_pricing(CacheRateFallbackPolicy::RequireExplicitRate),
        None,
    );
    assert_eq!(
        mismatch.estimated_total_cost.value.unavailable_reason(),
        Some(UnavailableReason::IncompatibleComparison)
    );

    // RequireExplicitRate (default) must return Unavailable(MissingPricingRate) when cache write rate is absent.
    let strict_cost = calculate_cost_breakdown(
        &usage,
        &anthropic_no_write_rate_pricing(CacheRateFallbackPolicy::RequireExplicitRate),
        None,
    );
    assert_eq!(
        strict_cost.cache_write_cost_micros.unavailable_reason(),
        Some(UnavailableReason::MissingPricingRate)
    );
    assert_eq!(
        strict_cost.estimated_total_cost.value.unavailable_reason(),
        Some(UnavailableReason::MissingPricingRate)
    );

    // Explicit UseInputRate bills the 500 cache-write tokens at $2.50/MTok (1250 micros).
    // 1000 * 2.5 = 2500 + 500 * 2.5 = 1250 + 100 * 10.0 = 1000 => 4750 micros.
    let fallback_cost = calculate_cost_breakdown(
        &usage,
        &anthropic_no_write_rate_pricing(CacheRateFallbackPolicy::UseInputRate),
        None,
    );
    assert_eq!(
        fallback_cost.estimated_total_cost.value.as_option(),
        Some(&MicroDollars::from_micros(4750))
    );
}

// 12. Zero-denominator ratios
#[test]
fn test_zero_denominator_ratios() {
    let src = MeasurementSource::counterfactual("pair_zero");
    let (net, ratio) = calculate_token_savings(
        MetricValue::available(0),
        MetricValue::available(120),
        src.clone(),
        None,
    )
    .unwrap();
    assert_eq!(net.value.as_option(), Some(&-120));
    assert_eq!(ratio.numerator, Some(-120));
    assert_eq!(ratio.denominator, Some(0));
    assert_eq!(
        ratio.percent.unavailable_reason(),
        Some(UnavailableReason::ZeroDenominator)
    );

    let req_ratio = calculate_reduction_ratio(
        Some(0),
        Some(2),
        UnavailableReason::UnsupportedMetric,
        EvidenceLevel::CounterfactualBenchmark,
        src,
        None,
    )
    .unwrap();
    assert_eq!(
        req_ratio.percent.unavailable_reason(),
        Some(UnavailableReason::ZeroDenominator)
    );
}

// 13. Negative savings and overhead remain negative
#[test]
fn test_negative_savings_preserved_as_overhead() {
    let src = MeasurementSource::counterfactual("pair_overhead");
    let (net, ratio) = calculate_token_savings(
        MetricValue::available(26_241),
        MetricValue::available(30_563),
        src,
        None,
    )
    .unwrap();
    assert_eq!(net.value.as_option(), Some(&-4_322));
    assert_eq!(ratio.numerator, Some(-4_322));
    assert_eq!(ratio.denominator, Some(26_241));
    let pct = *ratio.percent.as_option().unwrap();
    assert!(pct < -16.47 && pct > -16.48, "unexpected pct: {pct}");

    // Negative estimated cost savings also stay negative.
    let base_u = normalize_anthropic_usage(
        &json!({ "input_tokens": 1000, "output_tokens": 100 }),
        "claude-3-7-sonnet-20250219",
        None,
        None,
    )
    .unwrap();
    let eng_u = normalize_anthropic_usage(
        &json!({ "input_tokens": 2000, "output_tokens": 100 }),
        "claude-3-7-sonnet-20250219",
        None,
        None,
    )
    .unwrap();
    let pricing = sonnet_pricing(CacheRateFallbackPolicy::RequireExplicitRate);
    let base_c = calculate_cost_breakdown(&base_u, &pricing, None);
    let eng_c = calculate_cost_breakdown(&eng_u, &pricing, None);
    let delta = calculate_estimated_cost_savings(
        &base_c,
        &eng_c,
        MeasurementSource::counterfactual("pair_overhead"),
        None,
    );
    assert_eq!(delta.value.as_option(), Some(&-3000));

    // Pricing snapshot mismatch rejected in cost savings (Finding 10).
    let other_pricing =
        anthropic_no_write_rate_pricing(CacheRateFallbackPolicy::RequireExplicitRate);
    let other_c = calculate_cost_breakdown(&eng_u, &other_pricing, None);
    let bad_delta = calculate_estimated_cost_savings(
        &base_c,
        &other_c,
        MeasurementSource::counterfactual("pair_mismatch"),
        None,
    );
    assert_eq!(
        bad_delta.value.unavailable_reason(),
        Some(UnavailableReason::IncompatibleComparison)
    );
}

// 14. Incomplete counterfactual pairs
#[test]
fn test_incomplete_counterfactual_pair_excluded() {
    let usage = normalize_anthropic_usage(
        &json!({ "input_tokens": 1000, "output_tokens": 100 }),
        "claude-3-7-sonnet-20250219",
        None,
        None,
    )
    .unwrap();
    let desc = base_descriptor();
    let tools = ToolCallCounts {
        engram_mcp_calls: Some(2),
        other_mcp_calls: Some(0),
        non_mcp_tool_calls: Some(3),
        host_instrumented: true,
        ..Default::default()
    };
    let pair = CounterfactualPair {
        pair_id: "pair_inc".to_string(),
        control: make_session(
            "c",
            SessionStatus::Completed,
            usage.clone(),
            desc.clone(),
            Some(4),
            tools.clone(),
            Some(true),
        ),
        treatment: make_session(
            "t",
            SessionStatus::Incomplete,
            usage,
            desc,
            Some(3),
            tools,
            None,
        ),
    };
    assert!(!pair.is_complete_pair());
    assert_eq!(pair.acceptance_parity(), None);
    match pair.evaluate().unwrap() {
        PairEvaluationResult::Incomplete {
            excluded_from_primary,
            reason,
            ..
        } => {
            assert!(excluded_from_primary);
            assert_eq!(reason, UnavailableReason::IncompleteSession);
        }
        other => panic!("Expected Incomplete, got {other:?}"),
    }
}

// 15. Incompatible repository revisions
#[test]
fn test_incompatible_repo_revision_rejected() {
    let usage = normalize_anthropic_usage(
        &json!({ "input_tokens": 1000, "output_tokens": 100 }),
        "claude-3-7-sonnet-20250219",
        None,
        None,
    )
    .unwrap();
    let c_desc = base_descriptor();
    let mut t_desc = base_descriptor();
    t_desc.repo_revision = "0b59f3a650f7144d4bf4c7d729652fcfff970ff8".to_string();
    let pair = CounterfactualPair {
        pair_id: "pair_rev".to_string(),
        control: make_session(
            "c",
            SessionStatus::Completed,
            usage.clone(),
            c_desc,
            Some(2),
            ToolCallCounts::default(),
            Some(true),
        ),
        treatment: make_session(
            "t",
            SessionStatus::Completed,
            usage,
            t_desc,
            Some(2),
            ToolCallCounts::default(),
            Some(true),
        ),
    };
    match pair.evaluate().unwrap() {
        PairEvaluationResult::Incompatible {
            reasons,
            excluded_from_primary,
            ..
        } => {
            assert!(excluded_from_primary);
            assert_eq!(reasons, vec![IncompatibilityReason::RevisionMismatch]);
        }
        other => panic!("Expected Incompatible, got {other:?}"),
    }
}

// 16. Incompatible model/config/descriptor/usage comparisons + valid pair + billed vs input savings
#[test]
fn test_incompatible_model_config_and_valid_pair() {
    let usage_c = normalize_anthropic_usage(
        &json!({ "input_tokens": 1000, "output_tokens": 100 }),
        "claude-3-7-sonnet-20250219",
        None,
        None,
    )
    .unwrap();
    let usage_t = normalize_anthropic_usage(
        &json!({ "input_tokens": 600, "output_tokens": 100 }),
        "claude-3-7-sonnet-20250219",
        None,
        None,
    )
    .unwrap();
    let c_desc = base_descriptor();
    let mut t_desc = base_descriptor();
    t_desc.model_id = "gpt-4o".to_string();
    t_desc.config_digest = "cfg-different".to_string();

    let bad_pair = CounterfactualPair {
        pair_id: "pair_cfg".to_string(),
        control: make_session(
            "c",
            SessionStatus::Completed,
            usage_c.clone(),
            c_desc.clone(),
            Some(4),
            ToolCallCounts::default(),
            Some(true),
        ),
        treatment: make_session(
            "t",
            SessionStatus::Completed,
            usage_t.clone(),
            t_desc,
            Some(2),
            ToolCallCounts::default(),
            Some(true),
        ),
    };
    let err_reasons = bad_pair.check_compatibility().unwrap_err();
    assert!(err_reasons.contains(&IncompatibilityReason::ModelMismatch));
    assert!(err_reasons.contains(&IncompatibilityReason::ConfigDigestMismatch));

    // Regression (Finding 4): spoofed descriptor matching sibling while token_usage carries gpt-4o must fail.
    let spoofed_usage = normalize_openai_usage(
        &json!({ "prompt_tokens": 600, "completion_tokens": 100 }),
        "gpt-4o",
        None,
        None,
    )
    .unwrap();
    let spoofed_pair = CounterfactualPair {
        pair_id: "pair_spoof".to_string(),
        control: make_session(
            "c",
            SessionStatus::Completed,
            usage_c.clone(),
            c_desc.clone(),
            Some(4),
            ToolCallCounts::default(),
            Some(true),
        ),
        treatment: make_session(
            "t",
            SessionStatus::Completed,
            spoofed_usage,
            c_desc.clone(),
            Some(2),
            ToolCallCounts::default(),
            Some(true),
        ),
    };
    let spoof_reasons = spoofed_pair.check_compatibility().unwrap_err();
    assert!(spoof_reasons.contains(&IncompatibilityReason::ModelMismatch));
    assert!(spoof_reasons.contains(&IncompatibilityReason::ProviderMismatch));

    // Empty descriptor fields must be rejected (Finding 4).
    let mut empty_desc = base_descriptor();
    empty_desc.task_id = "".to_string();
    let empty_pair = CounterfactualPair {
        pair_id: "pair_empty".to_string(),
        control: make_session(
            "c",
            SessionStatus::Completed,
            usage_c.clone(),
            empty_desc.clone(),
            Some(1),
            ToolCallCounts::default(),
            Some(true),
        ),
        treatment: make_session(
            "t",
            SessionStatus::Completed,
            usage_t.clone(),
            empty_desc,
            Some(1),
            ToolCallCounts::default(),
            Some(true),
        ),
    };
    assert!(
        empty_pair
            .check_compatibility()
            .unwrap_err()
            .contains(&IncompatibilityReason::MissingDescriptorField)
    );

    // Uninstrumented MCP-only counts must NOT pretend to know total agent tool calls.
    let mcp_only = ToolCallCounts {
        engram_mcp_calls: Some(2),
        other_mcp_calls: None,
        non_mcp_tool_calls: None,
        host_instrumented: false,
        ..Default::default()
    };
    assert_eq!(
        mcp_only
            .total_agent_tool_calls("mcp-stdio", None)
            .value
            .unavailable_reason(),
        Some(UnavailableReason::UnsupportedMetric)
    );

    // Valid compatible pair with full host tool instrumentation.
    let c_tools = ToolCallCounts {
        engram_mcp_calls: Some(0),
        other_mcp_calls: Some(2),
        non_mcp_tool_calls: Some(6),
        host_instrumented: true,
        ..Default::default()
    };
    let t_tools = ToolCallCounts {
        engram_mcp_calls: Some(2),
        other_mcp_calls: Some(0),
        non_mcp_tool_calls: Some(2),
        host_instrumented: true,
        ..Default::default()
    };
    let ok_pair = CounterfactualPair {
        pair_id: "pair_ok".to_string(),
        control: make_session(
            "c",
            SessionStatus::Completed,
            usage_c,
            c_desc.clone(),
            Some(5),
            c_tools,
            Some(true),
        ),
        treatment: make_session(
            "t",
            SessionStatus::Completed,
            usage_t,
            c_desc.clone(),
            Some(3),
            t_tools,
            Some(true),
        ),
    };
    match ok_pair.evaluate().unwrap() {
        PairEvaluationResult::Valid(v) => {
            assert_eq!(v.net_input_tokens_saved.value.as_option(), Some(&400));
            assert_eq!(
                v.input_token_savings_percent.percent.as_option(),
                Some(&40.0)
            );
            // Total billed = (1000+100)=1100 vs (600+100)=700 => saved 400 (36.3636...%).
            assert_eq!(v.net_billed_tokens_saved.value.as_option(), Some(&400));
            assert_eq!(
                v.model_request_reduction_percent.percent.as_option(),
                Some(&40.0)
            );
            assert_eq!(
                v.tool_call_reduction_percent.percent.as_option(),
                Some(&50.0)
            );
            assert_eq!(
                v.estimated_cost_savings_micros.value.as_option(),
                Some(&1200)
            );
            assert_eq!(v.acceptance_parity, Some(true));
        }
        other => panic!("Expected Valid, got {other:?}"),
    }

    // Regression (Finding 1): input drops 1000->800 (+200 input saved), output spikes 500->2000
    // so total billed regresses 1500->2800 (-1300 billed tokens).
    let spike_c = normalize_anthropic_usage(
        &json!({ "input_tokens": 1000, "output_tokens": 500 }),
        "claude-3-7-sonnet-20250219",
        None,
        None,
    )
    .unwrap();
    let spike_t = normalize_anthropic_usage(
        &json!({ "input_tokens": 800, "output_tokens": 2000 }),
        "claude-3-7-sonnet-20250219",
        None,
        None,
    )
    .unwrap();
    let spike_pair = CounterfactualPair {
        pair_id: "pair_spike".to_string(),
        control: make_session(
            "c",
            SessionStatus::Completed,
            spike_c,
            c_desc.clone(),
            Some(2),
            ToolCallCounts::default(),
            Some(true),
        ),
        treatment: make_session(
            "t",
            SessionStatus::Completed,
            spike_t,
            c_desc,
            Some(2),
            ToolCallCounts::default(),
            Some(true),
        ),
    };
    let spike_mpi = spike_pair
        .to_matched_pair_input(0, 10_000)
        .unwrap()
        .unwrap();
    assert_eq!(spike_mpi.control_billed_tokens, 1500);
    assert_eq!(spike_mpi.treatment_billed_tokens, 2800);
    match spike_pair.evaluate().unwrap() {
        PairEvaluationResult::Valid(v) => {
            assert_eq!(v.net_input_tokens_saved.value.as_option(), Some(&200));
            assert_eq!(v.net_billed_tokens_saved.value.as_option(), Some(&-1300));
        }
        other => panic!("Expected Valid, got {other:?}"),
    }

    // Lifecycle retry validation: 1 logical request with 3 network attempts => 2 retries.
    let lc = RequestLifecycleCounts {
        conversation_turns: Some(1),
        logical_model_requests: Some(1),
        network_attempts: Some(3),
        retries: Some(2),
        failed_requests: Some(1),
        model_round_trips: Some(1),
    };
    assert!(lc.validate().is_ok());
    assert_eq!(lc.derived_retries(), Some(2));
    let bad_lc = RequestLifecycleCounts {
        logical_model_requests: Some(3),
        network_attempts: Some(2),
        ..Default::default()
    };
    assert!(bad_lc.validate().is_err());
    let bad_failed = RequestLifecycleCounts {
        network_attempts: Some(1),
        failed_requests: Some(2),
        ..Default::default()
    };
    assert!(bad_failed.validate().is_err());

    // Projection to existing empirical_live::stats::MatchedPairInput includes output_tokens.
    let mpi = ok_pair.to_matched_pair_input(0, 5000).unwrap().unwrap();
    assert_eq!(mpi.control_billed_tokens, 1100);
    assert_eq!(mpi.treatment_billed_tokens, 700);
}

// 17. Evidence-level preservation and rejection of invalid conversions
#[test]
fn test_evidence_level_coercion_rejected() {
    let tok_src =
        MeasurementSource::local_tokenizer("cl100k_conservative_byte_ratio_3.5", "1.0", false)
            .unwrap();
    let local_rec = MetricRecord::available(
        1200u64,
        EvidenceLevel::LocallyTokenized,
        tok_src.clone(),
        Some(fixed_time()),
    )
    .unwrap();
    assert_eq!(
        local_rec.try_require_evidence(EvidenceLevel::LocallyTokenized),
        Ok(&1200)
    );
    assert_eq!(
        local_rec.try_require_evidence(EvidenceLevel::ProviderVerified),
        Err(InsightsError::EvidenceLevelMismatch {
            expected: EvidenceLevel::ProviderVerified,
            actual: EvidenceLevel::LocallyTokenized,
        })
    );

    // ProviderVerified rejects tokenizer metadata masquerading as provider usage.
    let coerced = MetricRecord::available(
        1200u64,
        EvidenceLevel::ProviderVerified,
        tok_src.clone(),
        None,
    );
    assert_eq!(
        coerced,
        Err(InsightsError::EvidenceLevelMismatch {
            expected: EvidenceLevel::ProviderVerified,
            actual: EvidenceLevel::LocallyTokenized,
        })
    );

    // RatioMetric::from_percentage_parts must also reject mismatched provenance (Finding 5).
    let coerced_ratio = RatioMetric::from_percentage_parts(
        400,
        1000,
        EvidenceLevel::ProviderVerified,
        tok_src,
        None,
    );
    assert_eq!(
        coerced_ratio,
        Err(InsightsError::EvidenceLevelMismatch {
            expected: EvidenceLevel::ProviderVerified,
            actual: EvidenceLevel::LocallyTokenized,
        })
    );

    // CounterfactualBenchmark rejects missing pair_id provenance (Finding 5).
    let bad_cf = MeasurementSource::unavailable("fake");
    assert_eq!(
        bad_cf.validate_for_level(EvidenceLevel::CounterfactualBenchmark),
        Err(InsightsError::MissingProvenanceField("pair_id"))
    );

    // Legacy adapters preserve missing cache buckets as None instead of fabricating 0.
    let live_without_cache = LiveTokenUsage {
        prompt_tokens: Some(500),
        completion_tokens: Some(100),
        cached_input_tokens: None,
        cache_write_tokens: None,
        total_tokens: Some(600),
    };
    let adapted = CanonicalTokenUsage::from_empirical_live_usage(
        &live_without_cache,
        ProviderKind::Anthropic,
        "claude-3-7-sonnet-20250219",
        None,
        None,
    )
    .unwrap();
    assert_eq!(adapted.uncached_input_tokens, None);
    assert_eq!(adapted.cache_read_input_tokens, None);
    assert_eq!(adapted.cache_write_input_tokens, None);
    assert_eq!(adapted.provider_reported_total_input_tokens, Some(500));
    assert_eq!(
        adapted.effective_total_input_tokens().as_option(),
        Some(&500)
    );
}

// ============================================================================
// Phase 1.1 Adversarial Regression Tests
// ============================================================================

#[test]
fn test_phase1_1_manual_canonical_token_usage_invariants() {
    // 1. Exact reported invalid state: uncached=Some(u), reported=None, derived=Some(d > u).
    let invalid_derived_gt = CanonicalTokenUsage {
        provider: Some(ProviderKind::Anthropic),
        model_id: Some("claude-3-7-sonnet-20250219".to_string()),
        response_id: None,
        evidence_level: EvidenceLevel::ProviderVerified,
        tokenizer_id: None,
        tokenizer_version: None,
        tokenizer_is_exact: None,
        uncached_input_tokens: Some(100),
        cache_read_input_tokens: None,
        cache_write_input_tokens: None,
        output_tokens: Some(20),
        provider_reported_total_input_tokens: None,
        derived_total_input_tokens: Some(500),
        provider_reported_total_tokens: None,
        raw_usage_metadata: None,
        measured_at: None,
    };
    assert!(matches!(
        invalid_derived_gt.validate(),
        Err(InsightsError::InvalidTokenTelemetry(_))
    ));
    let invalid_cost = calculate_cost_breakdown(
        &invalid_derived_gt,
        &sonnet_pricing(CacheRateFallbackPolicy::RequireExplicitRate),
        None,
    );
    assert_eq!(
        invalid_cost.estimated_total_cost.value.unavailable_reason(),
        Some(UnavailableReason::InvalidTokenTelemetry)
    );

    // 2. Contradictory derived < uncached.
    let mut invalid_derived_lt = invalid_derived_gt.clone();
    invalid_derived_lt.derived_total_input_tokens = Some(50);
    assert!(matches!(
        invalid_derived_lt.validate(),
        Err(InsightsError::InvalidTokenTelemetry(_))
    ));

    // 3. derived_total_input_tokens set while uncached_input_tokens is None.
    let mut invalid_derived_no_uncached = invalid_derived_gt.clone();
    invalid_derived_no_uncached.uncached_input_tokens = None;
    invalid_derived_no_uncached.cache_read_input_tokens = Some(500);
    invalid_derived_no_uncached.cache_write_input_tokens = Some(100);
    invalid_derived_no_uncached.derived_total_input_tokens = Some(600);
    assert!(matches!(
        invalid_derived_no_uncached.validate(),
        Err(InsightsError::InvalidTokenTelemetry(_))
    ));

    // 4. Legitimate omitted Anthropic cache fields where derived == uncached remain valid.
    let mut valid_omitted_cache = invalid_derived_gt;
    valid_omitted_cache.derived_total_input_tokens = Some(100);
    assert!(valid_omitted_cache.validate().is_ok());

    // 5. Explicit zero buckets are distinct from None and validate cleanly.
    let explicit_zeros = CanonicalTokenUsage {
        cache_read_input_tokens: Some(0),
        cache_write_input_tokens: Some(0),
        derived_total_input_tokens: Some(100),
        ..valid_omitted_cache
    };
    assert!(explicit_zeros.validate().is_ok());

    // 6. LocallyTokenized must reject provider-reported total fields.
    let mut bad_local = CanonicalTokenUsage::locally_tokenized(
        "cl100k_conservative_byte_ratio_3.5",
        "1.0",
        false,
        Some(100),
        Some(20),
        None,
    )
    .unwrap();
    bad_local.provider_reported_total_input_tokens = Some(100);
    assert_eq!(
        bad_local.validate(),
        Err(InsightsError::EvidenceLevelMismatch {
            expected: EvidenceLevel::LocallyTokenized,
            actual: EvidenceLevel::ProviderVerified,
        })
    );
}

#[test]
fn test_phase1_1_estimated_cost_evidence_and_invoice_verification() {
    let pricing = sonnet_pricing(CacheRateFallbackPolicy::RequireExplicitRate);
    let usage = normalize_anthropic_usage(
        &json!({
            "input_tokens": 1000,
            "cache_read_input_tokens": 0,
            "cache_creation_input_tokens": 0,
            "output_tokens": 100
        }),
        "claude-3-7-sonnet-20250219",
        Some("msg_ev_001".to_string()),
        Some(fixed_time()),
    )
    .unwrap();

    // 1. Provider-verified usage + estimated cost: machine-readable separation in JSON.
    let mut cost = calculate_cost_breakdown(&usage, &pricing, Some(fixed_time()));
    let json_val: serde_json::Value = serde_json::to_value(&cost).unwrap();
    let est_json = &json_val["estimated_total_cost"];
    assert_eq!(est_json["cost_evidence"], "PRICING_TABLE_ESTIMATE");
    assert_eq!(est_json["is_estimate"], true);
    assert_eq!(est_json["invoice_verified"], false);
    assert_eq!(est_json["input_usage_evidence_level"], "PROVIDER_VERIFIED");
    assert!(est_json.get("evidence_level").is_none());

    // 2. Locally tokenized usage + pricing estimate carries LocallyTokenized input level.
    let local_usage = CanonicalTokenUsage::locally_tokenized(
        "cl100k_conservative_byte_ratio_3.5",
        "1.0",
        false,
        Some(1000),
        Some(100),
        Some(fixed_time()),
    )
    .unwrap();
    let local_cost = calculate_cost_breakdown(&local_usage, &pricing, Some(fixed_time()));
    assert_eq!(
        local_cost.estimated_total_cost.cost_evidence,
        CostEvidenceKind::PricingTableEstimate
    );
    assert_eq!(
        local_cost.estimated_total_cost.input_usage_evidence_level,
        EvidenceLevel::LocallyTokenized
    );
    assert!(local_cost.estimated_total_cost.is_estimate);
    assert!(!local_cost.estimated_total_cost.invoice_verified);
    assert!(local_cost.validate_against(&local_usage).is_ok());

    // 3. Authoritative InvoiceAuthorityVerifier is required — bare struct literals cannot self-verify.
    struct TestAllowVerifier(&'static str);
    impl InvoiceAuthorityVerifier for TestAllowVerifier {
        fn verify_invoice(
            &self,
            evidence: &InvoiceVerificationEvidence,
            amount: MicroDollars,
            currency: &str,
        ) -> Result<(), InsightsError> {
            if evidence.authority_source == self.0
                && evidence.billed_amount_micros == amount
                && currency == "USD"
            {
                Ok(())
            } else {
                Err(InsightsError::CostProvenanceMismatch(
                    "Authoritative verifier rejected invoice".into(),
                ))
            }
        }
    }
    struct TestRejectVerifier;
    impl InvoiceAuthorityVerifier for TestRejectVerifier {
        fn verify_invoice(
            &self,
            _evidence: &InvoiceVerificationEvidence,
            _amount: MicroDollars,
            _currency: &str,
        ) -> Result<(), InsightsError> {
            Err(InsightsError::CostProvenanceMismatch(
                "No authoritative invoice source".into(),
            ))
        }
    }

    let valid_sha = "a".repeat(64);
    let invoice = InvoiceVerificationEvidence {
        provider: ProviderKind::Anthropic,
        invoice_id: "inv_2026_12_001".to_string(),
        authority_source: "billing-export://anthropic/2026-12".to_string(),
        billing_period_start: "2026-12-01".to_string(),
        billing_period_end: "2026-12-31".to_string(),
        document_sha256: valid_sha,
        usage_sha256: canonical_usage_sha256(&usage),
        pricing_sha256: canonical_pricing_sha256(&pricing),
        billed_amount_micros: MicroDollars::from_micros(4500),
        verified_at: fixed_time(),
    };
    let reject_verifier = TestRejectVerifier;
    let allow_verifier = TestAllowVerifier("billing-export://anthropic/2026-12");

    // Reject verifier must leave cost unverified / unavailable.
    assert!(
        cost.clone()
            .attach_invoice_verified_cost(
                MicroDollars::from_micros(4500),
                "USD",
                invoice.clone(),
                &reject_verifier,
            )
            .is_err()
    );

    cost.attach_invoice_verified_cost(
        MicroDollars::from_micros(4500),
        "USD",
        invoice.clone(),
        &allow_verifier,
    )
    .unwrap();
    assert_eq!(
        cost.provider_billed_cost.value.as_option(),
        Some(&MicroDollars::from_micros(4500))
    );
    assert!(cost.provider_billed_cost.source.invoice_verified);
    assert!(cost.validate_against(&usage).is_ok());

    // 4. Reject invalid invoice evidence (bad sha256, reversed dates, wrong currency, wrong provider, wrong amount, wrong usage hash).
    let mut bad_sha = invoice.clone();
    bad_sha.document_sha256 = "not-a-sha256".to_string();
    assert!(
        cost.clone()
            .attach_invoice_verified_cost(
                MicroDollars::from_micros(4500),
                "USD",
                bad_sha,
                &allow_verifier,
            )
            .is_err()
    );
    let mut bad_dates = invoice.clone();
    bad_dates.billing_period_start = "2026-12-31".to_string();
    bad_dates.billing_period_end = "2026-12-01".to_string();
    assert!(
        cost.clone()
            .attach_invoice_verified_cost(
                MicroDollars::from_micros(4500),
                "USD",
                bad_dates,
                &allow_verifier,
            )
            .is_err()
    );
    assert!(
        cost.clone()
            .attach_invoice_verified_cost(
                MicroDollars::from_micros(4500),
                "EUR",
                invoice.clone(),
                &allow_verifier,
            )
            .is_err()
    );
    let mut wrong_prov = invoice.clone();
    wrong_prov.provider = ProviderKind::OpenAi;
    assert!(
        cost.clone()
            .attach_invoice_verified_cost(
                MicroDollars::from_micros(4500),
                "USD",
                wrong_prov,
                &allow_verifier,
            )
            .is_err()
    );
    assert!(
        cost.clone()
            .attach_invoice_verified_cost(
                MicroDollars::from_micros(4501),
                "USD",
                invoice.clone(),
                &allow_verifier,
            )
            .is_err()
    );
    let mut replayed_usage = invoice;
    replayed_usage.usage_sha256 = "b".repeat(64);
    assert!(
        cost.clone()
            .attach_invoice_verified_cost(
                MicroDollars::from_micros(4500),
                "USD",
                replayed_usage,
                &allow_verifier,
            )
            .is_err()
    );

    // 5. Reject forging invoice_verified on a pricing estimate or provider_billed_cost without evidence.
    let mut forged_est = calculate_cost_breakdown(&usage, &pricing, Some(fixed_time()));
    forged_est.estimated_total_cost.invoice_verified = true;
    assert!(matches!(
        forged_est.validate_against(&usage),
        Err(InsightsError::CostProvenanceMismatch(_))
    ));

    let mut forged_billed = calculate_cost_breakdown(&usage, &pricing, Some(fixed_time()));
    forged_billed.provider_billed_cost = cost.provider_billed_cost.clone();
    forged_billed.invoice_evidence = None;
    assert!(matches!(
        forged_billed.validate_against(&usage),
        Err(InsightsError::CostProvenanceMismatch(_))
    ));

    // 6. provider_response() never produces invoice_verified = true, and pricing_estimate fails PROVIDER_VERIFIED.
    let prov_src =
        MeasurementSource::provider_response("anthropic", "claude-3-7-sonnet-20250219", None)
            .unwrap();
    assert!(!prov_src.invoice_verified);
    let mut forged_prov_src = prov_src;
    forged_prov_src.invoice_verified = true;
    forged_prov_src.response_id = Some("msg_1".to_string());
    assert!(
        forged_prov_src
            .validate_for_level(EvidenceLevel::ProviderVerified)
            .is_err()
    );

    let est_src = MeasurementSource::pricing_estimate(
        "anthropic",
        "claude-3-7-sonnet-20250219",
        "ref",
        "2025-02-19",
    );
    assert!(
        est_src
            .validate_for_level(EvidenceLevel::ProviderVerified)
            .is_err()
    );
}

#[test]
fn test_phase1_1_counterfactual_cost_provenance_and_serde_tamper() {
    let pricing = sonnet_pricing(CacheRateFallbackPolicy::RequireExplicitRate);
    let desc = base_descriptor();
    let usage_c = normalize_anthropic_usage(
        &json!({ "input_tokens": 1000, "output_tokens": 100 }),
        "claude-3-7-sonnet-20250219",
        Some("msg_c".to_string()),
        Some(fixed_time()),
    )
    .unwrap();
    let usage_t = normalize_anthropic_usage(
        &json!({ "input_tokens": 600, "output_tokens": 100 }),
        "claude-3-7-sonnet-20250219",
        Some("msg_t".to_string()),
        Some(fixed_time()),
    )
    .unwrap();

    let control = SessionSnapshot::new_with_pricing(
        "c",
        "harness",
        desc.clone(),
        SessionStatus::Completed,
        usage_c.clone(),
        RequestLifecycleCounts::default(),
        ToolCallCounts::default(),
        None,
        Some(&pricing),
        Some(true),
        Some(fixed_time()),
    )
    .unwrap();
    let treatment = SessionSnapshot::new_with_pricing(
        "t",
        "harness",
        desc,
        SessionStatus::Completed,
        usage_t.clone(),
        RequestLifecycleCounts::default(),
        ToolCallCounts::default(),
        None,
        Some(&pricing),
        Some(true),
        Some(fixed_time()),
    )
    .unwrap();

    // Valid pair passes via evaluate() and via JSON round-trip validation.
    let valid_pair = CounterfactualPair {
        pair_id: "pair_p11_ok".to_string(),
        control: control.clone(),
        treatment: treatment.clone(),
    };
    let roundtrip_json = serde_json::to_string(&valid_pair).unwrap();
    assert!(matches!(
        CounterfactualPair::from_json_validated(&roundtrip_json).unwrap(),
        PairEvaluationResult::Valid(_)
    ));

    // 1. Reused cost record (control cost attached to treatment with different usage) is rejected.
    let mut reused_treatment = treatment.clone();
    reused_treatment.cost = control.cost.clone();
    let reused_pair = CounterfactualPair {
        pair_id: "pair_reused".to_string(),
        control: control.clone(),
        treatment: reused_treatment,
    };
    assert_eq!(
        reused_pair.check_compatibility(),
        Err(vec![IncompatibilityReason::CostProvenanceMismatch])
    );

    // 2. Stripped usage_sha256 or pricing_sha256 is rejected.
    let mut stripped_usage_hash = treatment.clone();
    stripped_usage_hash.cost.as_mut().unwrap().usage_sha256 = None;
    let stripped_pair = CounterfactualPair {
        pair_id: "pair_no_uhash".to_string(),
        control: control.clone(),
        treatment: stripped_usage_hash,
    };
    assert_eq!(
        stripped_pair.check_compatibility(),
        Err(vec![IncompatibilityReason::CostProvenanceMismatch])
    );

    let mut stripped_pricing_hash = treatment.clone();
    stripped_pricing_hash.cost.as_mut().unwrap().pricing_sha256 = None;
    let stripped_p_pair = CounterfactualPair {
        pair_id: "pair_no_phash".to_string(),
        control: control.clone(),
        treatment: stripped_pricing_hash,
    };
    assert_eq!(
        stripped_p_pair.check_compatibility(),
        Err(vec![
            IncompatibilityReason::PricingSnapshotMismatch,
            IncompatibilityReason::CostProvenanceMismatch
        ])
    );

    // 3. Tampered serialized JSON dollar amount WITH valid hashes is caught by recalculation.
    let mut tampered_val: serde_json::Value = serde_json::to_value(&valid_pair).unwrap();
    tampered_val["treatment"]["cost"]["estimated_total_cost"]["value"]["value"] = json!(1);
    let tampered_json = serde_json::to_string(&tampered_val).unwrap();
    match CounterfactualPair::from_json_validated(&tampered_json).unwrap() {
        PairEvaluationResult::Incompatible { reasons, .. } => {
            assert!(reasons.contains(&IncompatibilityReason::CostProvenanceMismatch));
        }
        other => panic!("Expected Incompatible on tampered JSON, got {other:?}"),
    }

    // CostBreakdown::from_json_validated directly rejects tampered cost JSON.
    let mut tampered_cost_val = serde_json::to_value(control.cost.as_ref().unwrap()).unwrap();
    tampered_cost_val["input_cost_micros"]["value"] = json!(999);
    let tampered_cost_json = serde_json::to_string(&tampered_cost_val).unwrap();
    assert!(matches!(
        CostBreakdown::from_json_validated(&tampered_cost_json, &usage_c),
        Err(InsightsError::CostProvenanceMismatch(_))
    ));

    // 4. Different pricing snapshots rejected even if each side matches its own snapshot.
    let alt_pricing = anthropic_no_write_rate_pricing(CacheRateFallbackPolicy::RequireExplicitRate);
    let mut alt_treatment = treatment.clone();
    alt_treatment.cost = Some(calculate_cost_breakdown(
        &usage_t,
        &alt_pricing,
        Some(fixed_time()),
    ));
    let mismatch_pricing_pair = CounterfactualPair {
        pair_id: "pair_alt_price".to_string(),
        control: control.clone(),
        treatment: alt_treatment,
    };
    assert!(
        mismatch_pricing_pair
            .check_compatibility()
            .unwrap_err()
            .contains(&IncompatibilityReason::PricingSnapshotMismatch)
    );

    // 5. Forged case-variant `PRICING_ESTIMATE:...` kind rejected on PROVIDER_VERIFIED (Finding #1).
    let mut forged_kind_cost = control.cost.clone().unwrap();
    forged_kind_cost.provider_reported_cost = MetricRecord {
        value: MetricValue::available(MicroDollars::from_micros(100)),
        evidence_level: EvidenceLevel::ProviderVerified,
        source: MeasurementSource {
            kind: "PRICING_ESTIMATE:ref:2025-01-01".to_string(),
            provider: Some("anthropic".to_string()),
            model_id: Some("claude-3-7-sonnet-20250219".to_string()),
            tokenizer_id: None,
            tokenizer_version: None,
            is_exact: None,
            response_id: None,
            adapter_id: None,
            invoice_verified: false,
        },
        measured_at: Some(fixed_time()),
        limitations: Vec::new(),
    };
    assert!(forged_kind_cost.validate_against(&usage_c).is_err());

    // 6. Tampered estimated_total_cost.source rejected by validate_against (Finding #2b).
    let mut tampered_est_src = control.cost.clone().unwrap();
    tampered_est_src.estimated_total_cost.source =
        MeasurementSource::provider_response("openai", "gpt-4o", Some("msg_fake".to_string()))
            .unwrap();
    assert!(matches!(
        tampered_est_src.validate_against(&usage_c),
        Err(InsightsError::CostProvenanceMismatch(_))
    ));

    // 7. LocallyTokenized pair with mismatched descriptor vs pricing model rejected (Finding #2c).
    let local_desc = ComparisonDescriptor {
        task_id: "task-local".to_string(),
        repo_revision: "c5c630be4e1bcf1fd63aa9672a64788a1344650d".to_string(),
        model_id: "claude-3-7-sonnet-20250219".to_string(),
        config_digest: "cfg-local".to_string(),
        measurement_protocol: "engram-insights/v1".to_string(),
        provider: Some(ProviderKind::Anthropic),
        tokenizer_id: Some("cl100k_conservative_byte_ratio_3.5".to_string()),
        tokenizer_version: Some("1.0".to_string()),
    };
    let local_u = CanonicalTokenUsage::locally_tokenized(
        "cl100k_conservative_byte_ratio_3.5",
        "1.0",
        false,
        Some(1000),
        Some(100),
        Some(fixed_time()),
    )
    .unwrap();
    let wrong_pricing = gpt4o_pricing(CacheRateFallbackPolicy::RequireExplicitRate);
    let lc = SessionSnapshot::new_with_pricing(
        "lc",
        "harness",
        local_desc.clone(),
        SessionStatus::Completed,
        local_u.clone(),
        RequestLifecycleCounts::default(),
        ToolCallCounts::default(),
        None,
        Some(&wrong_pricing),
        Some(true),
        Some(fixed_time()),
    )
    .unwrap();
    let lt = SessionSnapshot::new_with_pricing(
        "lt",
        "harness",
        local_desc,
        SessionStatus::Completed,
        local_u,
        RequestLifecycleCounts::default(),
        ToolCallCounts::default(),
        None,
        Some(&wrong_pricing),
        Some(true),
        Some(fixed_time()),
    )
    .unwrap();
    let local_bad_pair = CounterfactualPair {
        pair_id: "pair_local_wrong_price".to_string(),
        control: lc,
        treatment: lt,
    };
    let local_errs = local_bad_pair.check_compatibility().unwrap_err();
    assert!(local_errs.contains(&IncompatibilityReason::ProviderMismatch));
    assert!(local_errs.contains(&IncompatibilityReason::ModelMismatch));

    // 8. Direct calculate_estimated_cost_savings rejects stripped None pricing snapshots (Finding #3).
    let mut stripped_a = control.cost.clone().unwrap();
    let mut stripped_b = treatment.cost.unwrap();
    stripped_a.pricing_snapshot = None;
    stripped_a.pricing_sha256 = None;
    stripped_b.pricing_snapshot = None;
    stripped_b.pricing_sha256 = None;
    assert_eq!(
        calculate_estimated_cost_savings(
            &stripped_a,
            &stripped_b,
            MeasurementSource::counterfactual("pair_stripped"),
            None
        )
        .value
        .unavailable_reason(),
        Some(UnavailableReason::IncompatibleComparison)
    );

    // 9. CanonicalTokenUsage::from_json_validated rejects invalid manual JSON (Finding #4).
    assert!(matches!(
        CanonicalTokenUsage::from_json_validated(
            r#"{"evidence_level":"PROVIDER_VERIFIED","uncached_input_tokens":100,"derived_total_input_tokens":500}"#
        ),
        Err(InsightsError::MissingProvenanceField(_) | InsightsError::InvalidTokenTelemetry(_))
    ));
}
