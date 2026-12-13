//! Per-model pricing tables and display formatting.
//! Maps to CC `utils/modelCost.ts`.
//!
//! CC prices a `BetaUsage`; the Rust usage carrier is the SDK's
//! `NonNullableUsage`, which the message stream accumulates.

use crate::entrypoints::sdk::sdk_utility_types::NonNullableUsage;
use crate::utils::model::configs::{
    CLAUDE_3_5_HAIKU_CONFIG, CLAUDE_3_5_V2_SONNET_CONFIG, CLAUDE_3_7_SONNET_CONFIG,
    CLAUDE_HAIKU_4_5_CONFIG, CLAUDE_OPUS_4_1_CONFIG, CLAUDE_OPUS_4_5_CONFIG,
    CLAUDE_OPUS_4_6_CONFIG, CLAUDE_OPUS_4_CONFIG, CLAUDE_SONNET_4_5_CONFIG,
    CLAUDE_SONNET_4_6_CONFIG, CLAUDE_SONNET_4_CONFIG,
};

/// Maps to: CC `utils/modelCost.ts:27-33` `ModelCosts`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModelCosts {
    pub input_tokens: f64,
    pub output_tokens: f64,
    pub prompt_cache_write_tokens: f64,
    pub prompt_cache_read_tokens: f64,
    pub web_search_requests: f64,
}

/// Maps to: CC `utils/modelCost.ts:36-42` `COST_TIER_3_15` — the standard
/// Sonnet tier, $3 input / $15 output per Mtok.
pub const COST_TIER_3_15: ModelCosts = ModelCosts {
    input_tokens: 3.0,
    output_tokens: 15.0,
    prompt_cache_write_tokens: 3.75,
    prompt_cache_read_tokens: 0.3,
    web_search_requests: 0.01,
};

/// Maps to: CC `utils/modelCost.ts:45-51` `COST_TIER_15_75` — Opus 4/4.1.
pub const COST_TIER_15_75: ModelCosts = ModelCosts {
    input_tokens: 15.0,
    output_tokens: 75.0,
    prompt_cache_write_tokens: 18.75,
    prompt_cache_read_tokens: 1.5,
    web_search_requests: 0.01,
};

/// Maps to: CC `utils/modelCost.ts:54-60` `COST_TIER_5_25` — Opus 4.5.
pub const COST_TIER_5_25: ModelCosts = ModelCosts {
    input_tokens: 5.0,
    output_tokens: 25.0,
    prompt_cache_write_tokens: 6.25,
    prompt_cache_read_tokens: 0.5,
    web_search_requests: 0.01,
};

/// Maps to: CC `utils/modelCost.ts:63-69` `COST_TIER_30_150` — Opus 4.6 in
/// fast mode.
pub const COST_TIER_30_150: ModelCosts = ModelCosts {
    input_tokens: 30.0,
    output_tokens: 150.0,
    prompt_cache_write_tokens: 37.5,
    prompt_cache_read_tokens: 3.0,
    web_search_requests: 0.01,
};

/// Maps to: CC `utils/modelCost.ts:72-78` `COST_HAIKU_35`.
pub const COST_HAIKU_35: ModelCosts = ModelCosts {
    input_tokens: 0.8,
    output_tokens: 4.0,
    prompt_cache_write_tokens: 1.0,
    prompt_cache_read_tokens: 0.08,
    web_search_requests: 0.01,
};

/// Maps to: CC `utils/modelCost.ts:81-87` `COST_HAIKU_45`.
pub const COST_HAIKU_45: ModelCosts = ModelCosts {
    input_tokens: 1.0,
    output_tokens: 5.0,
    prompt_cache_write_tokens: 1.25,
    prompt_cache_read_tokens: 0.1,
    web_search_requests: 0.01,
};

/// Maps to: CC `utils/modelCost.ts:94-99` `getOpus46CostTier`.
pub fn get_opus_46_cost_tier(fast_mode: bool) -> ModelCosts {
    if crate::utils::fast_mode::is_fast_mode_enabled() && fast_mode {
        return COST_TIER_30_150;
    }
    COST_TIER_5_25
}

/// Maps to: CC `utils/modelCost.ts:104-126` `MODEL_COSTS`, keyed by the
/// canonical name of each config's `firstParty` ID.
fn model_costs() -> [(String, ModelCosts); 11] {
    let canonical = crate::utils::model::model::first_party_name_to_canonical;
    [
        (
            canonical(CLAUDE_3_5_HAIKU_CONFIG.first_party),
            COST_HAIKU_35,
        ),
        (
            canonical(CLAUDE_HAIKU_4_5_CONFIG.first_party),
            COST_HAIKU_45,
        ),
        (
            canonical(CLAUDE_3_5_V2_SONNET_CONFIG.first_party),
            COST_TIER_3_15,
        ),
        (
            canonical(CLAUDE_3_7_SONNET_CONFIG.first_party),
            COST_TIER_3_15,
        ),
        (
            canonical(CLAUDE_SONNET_4_CONFIG.first_party),
            COST_TIER_3_15,
        ),
        (
            canonical(CLAUDE_SONNET_4_5_CONFIG.first_party),
            COST_TIER_3_15,
        ),
        (
            canonical(CLAUDE_SONNET_4_6_CONFIG.first_party),
            COST_TIER_3_15,
        ),
        (canonical(CLAUDE_OPUS_4_CONFIG.first_party), COST_TIER_15_75),
        (
            canonical(CLAUDE_OPUS_4_1_CONFIG.first_party),
            COST_TIER_15_75,
        ),
        (
            canonical(CLAUDE_OPUS_4_5_CONFIG.first_party),
            COST_TIER_5_25,
        ),
        (
            canonical(CLAUDE_OPUS_4_6_CONFIG.first_party),
            COST_TIER_5_25,
        ),
    ]
}

fn lookup_model_costs(short_name: &str) -> Option<ModelCosts> {
    model_costs()
        .into_iter()
        .find_map(|(key, costs)| (key == short_name).then_some(costs))
}

/// Maps to: CC `utils/modelCost.ts:89` `DEFAULT_UNKNOWN_MODEL_COST`.
const DEFAULT_UNKNOWN_MODEL_COST: ModelCosts = COST_TIER_5_25;

/// Maps to: CC `utils/modelCost.ts:131-142` `tokensToUSDCost`.
fn tokens_to_usd_cost(model_costs: ModelCosts, usage: &NonNullableUsage) -> f64 {
    (usage.input_tokens as f64 / 1_000_000.0) * model_costs.input_tokens
        + (usage.output_tokens as f64 / 1_000_000.0) * model_costs.output_tokens
        + (usage.cache_read_input_tokens as f64 / 1_000_000.0)
            * model_costs.prompt_cache_read_tokens
        + (usage.cache_creation_input_tokens as f64 / 1_000_000.0)
            * model_costs.prompt_cache_write_tokens
        + usage.server_tool_use.web_search_requests as f64 * model_costs.web_search_requests
}

/// Maps to: CC `utils/modelCost.ts:144-164` `getModelCosts`: Opus 4.6 by the
/// response's speed; a model with no entry is recorded as unknown and costed
/// as the default main-loop model, or Opus 4.5's tier.
pub fn get_model_costs(model: &str, usage: &NonNullableUsage) -> ModelCosts {
    let short_name = crate::utils::model::model::get_canonical_name(model);

    // Check if this is an Opus 4.6 model with fast mode active.
    if short_name
        == crate::utils::model::model::first_party_name_to_canonical(
            CLAUDE_OPUS_4_6_CONFIG.first_party,
        )
    {
        let is_fast_mode = usage.speed.as_deref() == Some("fast");
        return get_opus_46_cost_tier(is_fast_mode);
    }

    match lookup_model_costs(&short_name) {
        Some(costs) => costs,
        None => {
            track_unknown_model_cost(model, &short_name);
            lookup_model_costs(&crate::utils::model::model::get_canonical_name(
                &crate::utils::model::model::get_default_main_loop_model_setting(),
            ))
            .unwrap_or(DEFAULT_UNKNOWN_MODEL_COST)
        }
    }
}

/// Maps to: CC `utils/modelCost.ts:166-173` `trackUnknownModelCost`.
fn track_unknown_model_cost(model: &str, short_name: &str) {
    crate::services::analytics::log_event(
        "tengu_unknown_model_cost",
        serde_json::json!({ "model": model, "shortName": short_name }),
    );
    crate::bootstrap::state::set_has_unknown_model_cost();
}

/// Maps to: CC `utils/modelCost.ts:175-180` `calculateUSDCost`: the cost of a
/// query in US dollars, at the default model's prices when the model has none.
pub fn calculate_usd_cost(resolved_model: &str, usage: &NonNullableUsage) -> f64 {
    let model_costs = get_model_costs(resolved_model, usage);
    tokens_to_usd_cost(model_costs, usage)
}

/// Maps to: CC `utils/modelCost.ts:182-202` `calculateCostFromTokens`: the
/// cost of raw token counts (side queries such as the classifier count their
/// own), with no web search and no speed.
pub fn calculate_cost_from_tokens(
    model: &str,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_input_tokens: u64,
    cache_creation_input_tokens: u64,
) -> f64 {
    let usage = NonNullableUsage {
        input_tokens,
        output_tokens,
        cache_read_input_tokens,
        cache_creation_input_tokens,
        ..NonNullableUsage::default()
    };
    calculate_usd_cost(model, &usage)
}

/// Maps to: CC `utils/modelCost.ts:204-211` `formatPrice` — integers without
/// decimals, everything else to two places.
fn format_price(price: f64) -> String {
    if price.fract() == 0.0 {
        return format!("${}", price as i64);
    }
    format!("${price:.2}")
}

/// Maps to: CC `utils/modelCost.ts:217-219` `formatModelPricing`.
pub fn format_model_pricing(costs: ModelCosts) -> String {
    format!(
        "{}/{} per Mtok",
        format_price(costs.input_tokens),
        format_price(costs.output_tokens)
    )
}

/// Maps to: CC `utils/modelCost.ts:226-231` `getModelPricingString`.
pub fn get_model_pricing_string(model: &str) -> Option<String> {
    let short_name = crate::utils::model::model::get_canonical_name(model);
    lookup_model_costs(&short_name).map(format_model_pricing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::build_profile::BuildAudience;
    use crate::utils::test_env::{AudienceOverrideGuard, TEST_ENV_LOCK, audience_tests};

    /// Maps to: CC `utils/modelCost.ts:204-219`. The `$3`/`$0.80` split is what
    /// the model picker and ConfigTool prompt render, so pin the exact copy.
    #[test]
    fn pricing_strings_match_the_official_integer_and_two_decimal_split() {
        assert_eq!(format_model_pricing(COST_TIER_3_15), "$3/$15 per Mtok");
        assert_eq!(format_model_pricing(COST_TIER_5_25), "$5/$25 per Mtok");
        assert_eq!(format_model_pricing(COST_TIER_15_75), "$15/$75 per Mtok");
        assert_eq!(format_model_pricing(COST_TIER_30_150), "$30/$150 per Mtok");
        assert_eq!(format_model_pricing(COST_HAIKU_35), "$0.80/$4 per Mtok");
        assert_eq!(format_model_pricing(COST_HAIKU_45), "$1/$5 per Mtok");
    }

    /// Maps to: CC `utils/modelCost.ts:94-99` — fast pricing applies only when
    /// the caller asks for it *and* the feature gate is on.
    #[test]
    fn opus_46_cost_tier_follows_the_official_fast_mode_gate() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("CLAUDE_CODE_DISABLE_FAST_MODE");
        assert_eq!(get_opus_46_cost_tier(true), COST_TIER_30_150);
        assert_eq!(get_opus_46_cost_tier(false), COST_TIER_5_25);

        crate::utils::process_env::set("CLAUDE_CODE_DISABLE_FAST_MODE", "1");
        assert_eq!(get_opus_46_cost_tier(true), COST_TIER_5_25);
        crate::utils::process_env::remove("CLAUDE_CODE_DISABLE_FAST_MODE");
    }

    /// Maps to: CC `utils/modelCost.ts:104-126` — the table is keyed by
    /// canonical name, so full IDs and provider-prefixed IDs both resolve.
    #[test]
    fn model_cost_table_covers_every_official_config() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        assert_eq!(model_costs().len(), 11);
        assert_eq!(
            get_model_pricing_string("claude-opus-4-1-20250805").as_deref(),
            Some("$15/$75 per Mtok")
        );
        assert_eq!(
            get_model_pricing_string("us.anthropic.claude-haiku-4-5-20251001-v1:0").as_deref(),
            Some("$1/$5 per Mtok")
        );
        assert_eq!(get_model_pricing_string("gpt-4").as_deref(), None);
    }

    fn usage(input_tokens: u64, output_tokens: u64) -> NonNullableUsage {
        NonNullableUsage {
            input_tokens,
            output_tokens,
            ..NonNullableUsage::default()
        }
    }

    /// CC `utils/modelCost.ts:131-180`: tokens per million at the model's
    /// prices, cache and web search included — 10 in / 2 out on Sonnet 4.6
    /// is the `0.00006` CC reports for that reply.
    #[test]
    fn usd_cost_prices_the_tokens_like_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        assert_eq!(
            crate::utils::zod::javascript_number_to_string(calculate_usd_cost(
                "claude-sonnet-4-6",
                &usage(10, 2)
            )),
            "0.00006"
        );
        let full = NonNullableUsage {
            input_tokens: 1_000_000,
            output_tokens: 1_000_000,
            cache_read_input_tokens: 1_000_000,
            cache_creation_input_tokens: 1_000_000,
            server_tool_use: crate::entrypoints::sdk::sdk_utility_types::ServerToolUse {
                web_search_requests: 100,
                web_fetch_requests: 0,
            },
            ..NonNullableUsage::default()
        };
        // 3 + 15 + 0.3 + 3.75 + 100 × 0.01.
        assert_eq!(
            calculate_usd_cost("claude-sonnet-4-6", &full),
            3.0 + 15.0 + 0.3 + 3.75 + 1.0
        );
        assert_eq!(
            calculate_cost_from_tokens("claude-haiku-4-5", 1_000_000, 0, 0, 0),
            1.0
        );
    }

    audience_tests!(#[test] fn an_unknown_model_takes_the_default_models_prices_like_official);

    /// CC `utils/modelCost.ts:144-173`: a model with no entry is priced as the
    /// default main-loop model and marks the session's costs unknown. Logged
    /// out, CC's default (`model.ts:178-200`) is Sonnet — or, for ants without
    /// an override config, Opus 4.6 with 1M. (Max and Team Premium get Opus in
    /// CC and Sonnet here: `BILLING_CHAIN_CENSUS` §4.)
    fn an_unknown_model_takes_the_default_models_prices_like_official(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        let (_logged_out, _lock) = crate::utils::test_env::IsolatedModelOptions::locked();
        crate::bootstrap::state::reset_cost_state();
        assert!(!crate::bootstrap::state::has_unknown_model_cost());
        let expected = if crate::utils::build_profile::build_audience().is_internal() {
            COST_TIER_5_25
        } else {
            COST_TIER_3_15
        };

        assert_eq!(get_model_costs("my-gateway-model", &usage(1, 1)), expected);
        assert!(crate::bootstrap::state::has_unknown_model_cost());
        crate::bootstrap::state::reset_cost_state();
    }

    /// CC `utils/modelCost.ts:148-154`: Opus 4.6 is priced by the response's
    /// `speed`, at the fast tier only while fast mode is enabled.
    #[test]
    fn opus_46_is_priced_by_the_responses_speed() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _fast_mode =
            crate::utils::test_env::EnvVarGuard::unset("CLAUDE_CODE_DISABLE_FAST_MODE");
        let fast = NonNullableUsage {
            speed: Some("fast".to_string()),
            ..usage(1_000_000, 0)
        };
        assert_eq!(calculate_usd_cost("claude-opus-4-6", &fast), 30.0);
        assert_eq!(
            calculate_usd_cost("claude-opus-4-6", &usage(1_000_000, 0)),
            5.0
        );
    }
}
