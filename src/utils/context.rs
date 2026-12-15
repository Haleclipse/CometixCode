//! Context window helpers.
//! Maps to CC `utils/context.ts`.

use crate::utils::process_env::JsTruthy;

pub const MODEL_CONTEXT_WINDOW_DEFAULT: i64 = 200_000;
pub const COMPACT_MAX_OUTPUT_TOKENS: i64 = 20_000;
pub const MAX_OUTPUT_TOKENS_DEFAULT: u32 = 32_000;
pub const MAX_OUTPUT_TOKENS_UPPER_LIMIT: u32 = 64_000;

/// Maps to CC `utils/context.ts` `CAPPED_DEFAULT_MAX_TOKENS`.
pub const CAPPED_DEFAULT_MAX_TOKENS: u32 = 8_000;

/// Maps to CC `utils/context.ts` `ESCALATED_MAX_TOKENS`.
pub const ESCALATED_MAX_TOKENS: u32 = 64_000;

/// Maps to CC `utils/context.ts` `getModelMaxOutputTokens(...)` return shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelMaxOutputTokens {
    pub default: u32,
    pub upper_limit: u32,
}

/// Maps to CC `utils/context.ts` `getModelMaxOutputTokens(...)`.
pub fn get_model_max_output_tokens(model: &str) -> ModelMaxOutputTokens {
    let m = model.to_ascii_lowercase();
    let (default, upper_limit) = if m.contains("opus-4-6") {
        (64_000, 128_000)
    } else if m.contains("sonnet-4-6") {
        (32_000, 128_000)
    } else if m.contains("opus-4-5") || m.contains("sonnet-4") || m.contains("haiku-4") {
        (32_000, 64_000)
    } else if m.contains("opus-4-1") || m.contains("opus-4") {
        (32_000, 32_000)
    } else if m.contains("claude-3-opus") {
        (4_096, 4_096)
    } else if m.contains("claude-3-sonnet") {
        (8_192, 8_192)
    } else if m.contains("claude-3-haiku") {
        (4_096, 4_096)
    } else if m.contains("3-5-sonnet") || m.contains("3-5-haiku") {
        (8_192, 8_192)
    } else if m.contains("3-7-sonnet") {
        (32_000, 64_000)
    } else {
        (MAX_OUTPUT_TOKENS_DEFAULT, MAX_OUTPUT_TOKENS_UPPER_LIMIT)
    };

    ModelMaxOutputTokens {
        default,
        upper_limit,
    }
}

/// Maps to CC `utils/context.ts:219-221` `getMaxThinkingTokensForModel`: the
/// model's output ceiling, less one. The ceiling is
/// [`get_model_max_output_tokens`]'s, with its registered gaps (no
/// `getCanonicalName` lookup through `modelOverrides`, no ant model ceiling,
/// no `getModelCapability` override; `docs/MODULE_MAP.tsv`,
/// `docs/BILLING_CHAIN_CENSUS.md`).
pub fn get_max_thinking_tokens_for_model(model: &str) -> i64 {
    i64::from(get_model_max_output_tokens(model).upper_limit) - 1
}

/// Maps to CC `utils/context.ts` `is1mContextDisabled()`.
pub fn is_1m_context_disabled() -> bool {
    crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_DISABLE_1M_CONTEXT").as_deref(),
    )
}

/// Maps to CC `utils/context.ts` `has1mContext(...)`.
pub fn has_1m_context(model: &str) -> bool {
    !is_1m_context_disabled() && model.to_ascii_lowercase().contains("[1m]")
}

/// Maps to CC `utils/context.ts` `modelSupports1M(...)` for the public model
/// patterns Cometix currently supports.
pub fn model_supports_1m(model: &str) -> bool {
    if is_1m_context_disabled() {
        return false;
    }
    let canonical = model.to_ascii_lowercase();
    canonical.contains("claude-sonnet-4") || canonical.contains("opus-4-6")
}

/// Maps to CC `utils/context.ts` `calculateContextPercentages(...)`.
pub fn calculate_context_percentages(
    current_usage: Option<&crate::types::message::TokenUsage>,
    context_window_size: i64,
) -> (Option<u8>, Option<u8>) {
    let Some(usage) = current_usage else {
        return (None, None);
    };
    if context_window_size <= 0 {
        return (None, None);
    }
    let total_input_tokens =
        usage.input_tokens + usage.cache_creation_input_tokens + usage.cache_read_input_tokens;
    let used_percentage =
        ((total_input_tokens as f64 / context_window_size as f64) * 100.0).round() as i64;
    let clamped_used = used_percentage.clamp(0, 100) as u8;
    (Some(clamped_used), Some(100 - clamped_used))
}

/// Maps to CC `utils/context.ts:51-80` `getContextWindowForModel`. CC's
/// `USER_TYPE === 'ant'` gate is the build's internal `Context` capability.
pub fn get_context_window_for_model(model: &str, betas: &[String]) -> i64 {
    if crate::utils::build_profile::has_internal_capability(
        crate::utils::build_profile::InternalCapability::Context,
    ) {
        if let Some(value) =
            crate::utils::process_env::var("CLAUDE_CODE_MAX_CONTEXT_TOKENS").truthy()
        {
            let tokens = crate::utils::string_utils::js_parse_int(&value, Some(10));
            if !tokens.is_nan() && tokens > 0.0 {
                // A token count; past i64 it saturates.
                return tokens as i64;
            }
        }
    }

    if has_1m_context(model) {
        return 1_000_000;
    }

    if betas
        .iter()
        .any(|beta| beta.to_ascii_lowercase().contains("1m"))
        && model_supports_1m(model)
    {
        return 1_000_000;
    }

    MODEL_CONTEXT_WINDOW_DEFAULT
}
