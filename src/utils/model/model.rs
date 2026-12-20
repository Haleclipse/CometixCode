//! Model identity helpers.
//! Maps to CC `utils/model/model.ts`.

use crate::utils::process_env::JsTruthy;

/// Maps to: CC `utils/model/configs.ts` `CLAUDE_HAIKU_4_5_CONFIG.firstParty`.
pub const DEFAULT_HAIKU_MODEL: &str = "claude-haiku-4-5-20251001";

/// Maps to: CC `utils/model/configs.ts` `CLAUDE_SONNET_4_6_CONFIG.firstParty`.
pub const DEFAULT_SONNET_MODEL: &str = "claude-sonnet-4-6";

/// Maps to: CC `utils/model/configs.ts` `CLAUDE_OPUS_4_6_CONFIG.firstParty`.
pub const DEFAULT_OPUS_MODEL: &str = "claude-opus-4-6";

/// Maps to: CC `utils/model/model.ts:36-38` `getSmallFastModel()`:
/// `process.env.ANTHROPIC_SMALL_FAST_MODEL || getDefaultHaikuModel()`.
pub fn get_small_fast_model() -> String {
    crate::utils::process_env::var("ANTHROPIC_SMALL_FAST_MODEL")
        .truthy()
        .unwrap_or_else(get_default_haiku_model)
}

/// Maps to: CC `utils/model/model.ts` `getDefaultSonnetModel()`.
/// TODO: Port provider-specific model string tables; first-party defaults are
/// kept in sync with CC `utils/model/configs.ts`.
pub fn get_default_sonnet_model() -> String {
    crate::utils::process_env::var("ANTHROPIC_DEFAULT_SONNET_MODEL")
        .truthy()
        .unwrap_or_else(|| DEFAULT_SONNET_MODEL.to_string())
}

/// Maps to: CC `utils/model/model.ts` `getDefaultOpusModel()`.
/// TODO: Port provider-specific model string tables; first-party defaults are
/// kept in sync with CC `utils/model/configs.ts`.
pub fn get_default_opus_model() -> String {
    crate::utils::process_env::var("ANTHROPIC_DEFAULT_OPUS_MODEL")
        .truthy()
        .unwrap_or_else(|| DEFAULT_OPUS_MODEL.to_string())
}

/// Maps to: CC `utils/model/model.ts:131-138` `getDefaultHaikuModel()`.
/// TODO: Port provider-specific model string tables; first-party defaults are
/// kept in sync with CC `utils/model/configs.ts`.
pub fn get_default_haiku_model() -> String {
    crate::utils::process_env::var("ANTHROPIC_DEFAULT_HAIKU_MODEL")
        .truthy()
        .unwrap_or_else(|| DEFAULT_HAIKU_MODEL.to_string())
}

/// Stub switch for CC's Max/Team Premium branches of
/// `getDefaultMainLoopModelSetting` (`utils/model/model.ts:187-195`). The
/// branches keep CC's calls, but stay off: their predicates read OAuth tokens,
/// and this default sits on hot paths and in every test that leaves the model
/// unset. Max/Team Premium subscribers with no model set get Sonnet where CC
/// sends Opus — a known deviation, kept (`docs/MODEL_PICKER_CENSUS.md` §5).
const SUBSCRIBER_DEFAULT_OPUS: bool = false;

/// Maps to: CC `utils/model/model.ts:178-200` `getDefaultMainLoopModelSetting()`.
///
/// The branches follow CC's order and calls; the Max/Team Premium ones are a
/// stub behind [`SUBSCRIBER_DEFAULT_OPUS`].
pub fn get_default_main_loop_model_setting_for_audience(
    audience: crate::utils::build_profile::BuildAudience,
) -> String {
    // Ants default to defaultModel from flag config, or Opus 1M if not configured
    if crate::utils::build_profile::audience_has_internal_capability(
        audience,
        crate::utils::build_profile::InternalCapability::Models,
    ) {
        return crate::utils::model::ant_models::get_ant_model_override_config()
            .and_then(|config| config.default_model)
            .unwrap_or_else(|| format!("{}[1m]", get_default_opus_model()));
    }

    // Max users get Opus as default
    if SUBSCRIBER_DEFAULT_OPUS && crate::utils::auth::is_max_subscriber() {
        return format!(
            "{}{}",
            get_default_opus_model(),
            if is_opus_1m_merge_enabled() {
                "[1m]"
            } else {
                ""
            }
        );
    }

    // Team Premium gets Opus (same as Max)
    if SUBSCRIBER_DEFAULT_OPUS && crate::utils::auth::is_team_premium_subscriber() {
        return format!(
            "{}{}",
            get_default_opus_model(),
            if is_opus_1m_merge_enabled() {
                "[1m]"
            } else {
                ""
            }
        );
    }

    // PAYG (1P and 3P), Enterprise, Team Standard, and Pro get Sonnet as default
    // Note that PAYG (3P) may default to an older Sonnet model
    get_default_sonnet_model()
}

pub fn get_default_main_loop_model_setting() -> String {
    get_default_main_loop_model_setting_for_audience(crate::utils::build_profile::build_audience())
}

/// Maps to: CC `utils/model/model.ts` `getDefaultMainLoopModel()`.
pub fn get_default_main_loop_model() -> String {
    parse_user_specified_model(&get_default_main_loop_model_setting())
}

/// Maps to: CC `utils/model/model.ts` `getUserSpecifiedModelSetting()`.
///
/// Official precedence is the runtime/startup bootstrap override,
/// `ANTHROPIC_MODEL`, then settings. The override's explicit-null value stops
/// lookup rather than falling through.
pub fn get_user_specified_model_setting() -> Option<String> {
    let specified_model =
        if let Some(model_override) = crate::bootstrap::state::get_main_loop_model_override() {
            model_override
        } else {
            crate::utils::process_env::var("ANTHROPIC_MODEL")
                .truthy()
                .or_else(|| crate::utils::settings::get_initial_settings().model)
        };

    // Ignore the user-specified model if it's not in the availableModels
    // allowlist. The source's truthiness guard also skips an empty setting.
    if let Some(model) = specified_model.as_deref() {
        if !model.is_empty() && !crate::utils::model::model_allowlist::is_model_allowed(model) {
            return None;
        }
    }

    specified_model
}

/// Maps to: CC `utils/model/model.ts` `parseUserSpecifiedModel(...)`.
pub fn parse_user_specified_model(model_input: &str) -> String {
    let trimmed = model_input.trim();
    let normalized = trimmed.to_ascii_lowercase();
    let has_1m_tag = normalized.ends_with("[1m]");
    let model_string = if has_1m_tag {
        normalized
            .strip_suffix("[1m]")
            .unwrap_or(&normalized)
            .trim()
            .to_string()
    } else {
        normalized.clone()
    };
    let suffix = if has_1m_tag { "[1m]" } else { "" };

    match model_string.as_str() {
        "opusplan" => return format!("{}{}", get_default_sonnet_model(), suffix),
        "sonnet" => return format!("{}{}", get_default_sonnet_model(), suffix),
        "haiku" => return format!("{}{}", get_default_haiku_model(), suffix),
        "opus" => return format!("{}{}", get_default_opus_model(), suffix),
        "best" => return get_default_opus_model(),
        _ => {}
    }

    // CC `model.ts:484-498`.
    if crate::utils::build_profile::has_internal_capability(
        crate::utils::build_profile::InternalCapability::Models,
    ) {
        use crate::utils::string_utils::JsTrim;
        let has_1m_ant_tag = crate::utils::context::has_1m_context(&normalized);
        let base_ant_model = normalized
            .strip_suffix("[1m]")
            .unwrap_or(&normalized)
            .js_trim();

        if let Some(ant_model) =
            crate::utils::model::ant_models::resolve_ant_model(Some(base_ant_model))
        {
            let suffix = if has_1m_ant_tag { "[1m]" } else { "" };
            return format!("{}{suffix}", ant_model.model);
        }

        // Fall through to the alias string if we cannot load the config. The API calls
        // will fail with this string, but we should hear about it through feedback and
        // can tell the user to restart/wait for flag cache refresh to get the latest values.
    }

    // Preserve original case for custom model names (e.g., Azure Foundry deployment IDs)
    // Only strip [1m] suffix if present, maintaining case of the base model
    if has_1m_tag {
        let without_tag = trimmed
            .strip_suffix("[1m]")
            .or_else(|| trimmed.strip_suffix("[1M]"))
            .unwrap_or(trimmed)
            .trim();
        return format!("{without_tag}[1m]");
    }
    trimmed.to_string()
}

/// Maps to: CC `utils/model/model.ts` `getMainLoopModel()`.
pub fn get_main_loop_model() -> String {
    if let Some(model) = get_user_specified_model_setting() {
        if !model.trim().is_empty() {
            return parse_user_specified_model(&model);
        }
    }
    get_default_main_loop_model()
}

/// Return the live session model without consulting settings or credentials.
///
/// Startup publishes the initial resolved setting and `/model` publishes an
/// explicit override into bootstrap state. Getter-backed command metadata can
/// therefore stay live without introducing filesystem or keychain I/O into
/// REPL render paths.
pub fn get_session_main_loop_model() -> String {
    let selected = match crate::bootstrap::state::get_main_loop_model_override() {
        Some(model) => model,
        None => crate::bootstrap::state::get_initial_main_loop_model(),
    };
    selected
        .filter(|model| !model.trim().is_empty())
        .map(|model| parse_user_specified_model(&model))
        .unwrap_or_else(get_default_main_loop_model)
}

/// Maps to: CC `utils/model/model.ts` `getRuntimeMainLoopModel(...)`.
pub fn get_runtime_main_loop_model(
    permission_mode: crate::types::permissions::PermissionMode,
    main_loop_model: String,
    exceeds_200k_tokens: bool,
) -> String {
    let user_setting = get_user_specified_model_setting()
        .map(|model| model.trim().to_ascii_lowercase())
        .unwrap_or_default();

    if user_setting == "opusplan"
        && permission_mode == crate::types::permissions::PermissionMode::Plan
        && !exceeds_200k_tokens
    {
        return get_default_opus_model();
    }

    if user_setting == "haiku" && permission_mode == crate::types::permissions::PermissionMode::Plan
    {
        return get_default_sonnet_model();
    }

    main_loop_model
}

/// Maps to: CC `utils/model/model.ts:217-269#firstPartyNameToCanonical`.
pub fn first_party_name_to_canonical(name: &str) -> String {
    let name = name.to_ascii_lowercase();
    for (needle, canonical) in [
        ("claude-opus-4-6", "claude-opus-4-6"),
        ("claude-opus-4-5", "claude-opus-4-5"),
        ("claude-opus-4-1", "claude-opus-4-1"),
        ("claude-opus-4", "claude-opus-4"),
        ("claude-sonnet-4-6", "claude-sonnet-4-6"),
        ("claude-sonnet-4-5", "claude-sonnet-4-5"),
        ("claude-sonnet-4", "claude-sonnet-4"),
        ("claude-haiku-4-5", "claude-haiku-4-5"),
        ("claude-3-7-sonnet", "claude-3-7-sonnet"),
        ("claude-3-5-sonnet", "claude-3-5-sonnet"),
        ("claude-3-5-haiku", "claude-3-5-haiku"),
        ("claude-3-opus", "claude-3-opus"),
        ("claude-3-sonnet", "claude-3-sonnet"),
        ("claude-3-haiku", "claude-3-haiku"),
    ] {
        if name.contains(needle) {
            return canonical.to_string();
        }
    }

    static FALLBACK: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(claude-(?:\d+-\d+-)?\w+)").expect("canonical model regex")
    });
    if let Some(matched) = FALLBACK
        .captures(&name)
        .and_then(|captures| captures.get(1))
    {
        return matched.as_str().to_string();
    }
    name
}

/// Maps to: CC `utils/model/model.ts:279-283#getCanonicalName`.
pub fn get_canonical_name(full_model_name: &str) -> String {
    first_party_name_to_canonical(
        &crate::utils::model::model_strings::resolve_overridden_model(full_model_name),
    )
}

/// Maps to: CC `utils/model/model.ts:616-618#normalizeModelStringForAPI`.
pub fn normalize_model_string_for_api(model: &str) -> String {
    model
        .replace("[1m]", "")
        .replace("[1M]", "")
        .replace("[2m]", "")
        .replace("[2M]", "")
}

// @[MODEL LAUNCH]: Add display name cases for the new model (base + [1m] variant if applicable).
/// Maps to: CC `utils/model/model.ts:349-384` `getPublicModelDisplayName`:
/// an exact match against the current provider's model strings, so aliases,
/// other providers' IDs and IDs that differ from the table (an undated
/// `claude-haiku-4-5` where first-party lists `claude-haiku-4-5-20251001`)
/// have no public name.
pub fn get_public_model_display_name(model: &str) -> Option<String> {
    let strings = crate::utils::model::model_strings::get_model_strings();
    let one_m = |id: &str| format!("{id}[1m]");
    let name = if model == strings.opus46 {
        "Opus 4.6"
    } else if model == one_m(&strings.opus46) {
        "Opus 4.6 (1M context)"
    } else if model == strings.opus45 {
        "Opus 4.5"
    } else if model == strings.opus41 {
        "Opus 4.1"
    } else if model == strings.opus40 {
        "Opus 4"
    } else if model == one_m(&strings.sonnet46) {
        "Sonnet 4.6 (1M context)"
    } else if model == strings.sonnet46 {
        "Sonnet 4.6"
    } else if model == one_m(&strings.sonnet45) {
        "Sonnet 4.5 (1M context)"
    } else if model == strings.sonnet45 {
        "Sonnet 4.5"
    } else if model == strings.sonnet40 {
        "Sonnet 4"
    } else if model == one_m(&strings.sonnet40) {
        "Sonnet 4 (1M context)"
    } else if model == strings.sonnet37 {
        "Sonnet 3.7"
    } else if model == strings.sonnet35 {
        "Sonnet 3.5"
    } else if model == strings.haiku45 {
        "Haiku 4.5"
    } else if model == strings.haiku35 {
        "Haiku 3.5"
    } else {
        return None;
    };
    Some(name.to_string())
}

/// Maps to: CC `utils/model/model.ts:386-393` `maskModelCodename`: the first
/// dash-separated segment keeps 3 UTF-16 units, the rest become `*`.
fn mask_model_codename(base_name: &str) -> String {
    let mut parts = base_name.split('-');
    let codename: Vec<u16> = parts.next().unwrap_or("").encode_utf16().collect();
    let kept = String::from_utf16_lossy(&codename[..codename.len().min(3)]);
    let masked = format!("{kept}{}", "*".repeat(codename.len().saturating_sub(3)));
    std::iter::once(masked.as_str())
        .chain(parts)
        .collect::<Vec<_>>()
        .join("-")
}

/// Maps to: CC `utils/model/model.ts` `getPublicModelName(...)` (:425).
pub fn get_public_model_name(model: &str) -> String {
    if let Some(public_name) = get_public_model_display_name(model) {
        return format!("Claude {public_name}");
    }
    format!("Claude ({model})")
}

/// Maps to: CC `utils/model/model.ts:334-342` `renderModelSetting`.
pub fn render_model_setting(setting: &str) -> String {
    if setting == "opusplan" {
        return "Opus Plan".to_string();
    }
    if crate::utils::model::aliases::is_model_alias(setting) {
        return crate::utils::string_utils::capitalize(setting);
    }
    render_model_name(setting)
}

/// Maps to: CC `utils/model/model.ts:395-415` `renderModelName`.
pub fn render_model_name(model: &str) -> String {
    if let Some(public) = get_public_model_display_name(model) {
        return public;
    }
    if crate::utils::build_profile::has_internal_capability(
        crate::utils::build_profile::InternalCapability::Models,
    ) {
        let resolved = parse_user_specified_model(model);
        if let Some(ant_model) = crate::utils::model::ant_models::resolve_ant_model(Some(model)) {
            let base_name = strip_1m_suffix(&ant_model.model);
            let masked = mask_model_codename(base_name);
            let suffix = if crate::utils::context::has_1m_context(&resolved) {
                "[1m]"
            } else {
                ""
            };
            return masked + suffix;
        }
        if resolved != model {
            return format!("{model} ({resolved})");
        }
        return resolved;
    }
    model.to_string()
}

/// `model.replace(/\[1m\]$/i, '')` (`model.ts:404`).
fn strip_1m_suffix(model: &str) -> &str {
    let len = model.len();
    if len >= 4 && model.is_char_boundary(len - 4) && model[len - 4..].eq_ignore_ascii_case("[1m]")
    {
        &model[..len - 4]
    } else {
        model
    }
}

/// Maps to: CC `utils/model/model.ts:556-567` `modelDisplayString`.
pub fn model_display_string(model: Option<&str>) -> String {
    let Some(model) = model else {
        if crate::utils::build_profile::has_internal_capability(
            crate::utils::build_profile::InternalCapability::Models,
        ) {
            return format!(
                "Default for Ants ({})",
                render_default_model_setting(&get_default_main_loop_model_setting())
            );
        } else if crate::utils::auth::is_claude_ai_subscriber() {
            return format!(
                "Default ({})",
                get_claude_ai_user_default_model_description(false)
            );
        }
        return format!("Default ({})", get_default_main_loop_model());
    };
    let resolved_model = parse_user_specified_model(model);
    if model == resolved_model {
        resolved_model
    } else {
        format!("{model} ({resolved_model})")
    }
}

/// Maps to: CC `utils/model/model.ts:40-47` `isNonCustomOpusModel(...)` —
/// strict equality with the active provider's Opus 4 model strings, so a
/// suffixed id (`claude-opus-4-6[1m]`) or a custom id does not match.
pub fn is_non_custom_opus_model(model: &str) -> bool {
    let strings = crate::utils::model::model_strings::get_model_strings();
    model == strings.opus40
        || model == strings.opus41
        || model == strings.opus45
        || model == strings.opus46
}

/// Maps to: CC `utils/model/model.ts` `isOpus1mMergeEnabled()` — a zero-argument
/// predicate over context disabling, subscription type, API provider, and a
/// fail-closed guard for subscribers whose subscription type cannot be read.
/// Performs no model migration, config writes, or network calls.
///
/// It previously took `config` and `get_env` parameters that the body never
/// read: every input is resolved from process state, exactly as at the source.
/// The signature implied the caller could steer the result, so its test built
/// an "unknown subscriber" config that had no effect and the assertion actually
/// depended on the developer's real credentials. Removed rather than wired up —
/// CC takes no arguments here, so adding real ones would be the deviation.
pub fn is_opus_1m_merge_enabled() -> bool {
    if crate::utils::context::is_1m_context_disabled()
        || crate::utils::model::providers::get_api_provider()
            != crate::utils::model::providers::ApiProvider::FirstParty
    {
        return false;
    }

    let subscription_type = crate::utils::auth::get_subscription_type();
    if subscription_type.as_deref() == Some("pro") {
        return false;
    }

    if crate::utils::auth::is_claude_ai_subscriber() && subscription_type.is_none() {
        return false;
    }

    true
}

// @[MODEL LAUNCH]: Update the default model description strings shown to users.
/// Maps to: CC `utils/model/model.ts:286-296#getClaudeAiUserDefaultModelDescription`.
pub fn get_claude_ai_user_default_model_description(fast_mode: bool) -> String {
    if crate::utils::auth::is_max_subscriber() || crate::utils::auth::is_team_premium_subscriber() {
        let suffix = if fast_mode {
            get_opus_46_pricing_suffix(true)
        } else {
            String::new()
        };
        if is_opus_1m_merge_enabled() {
            return format!("Opus 4.6 with 1M context · Most capable for complex work{suffix}");
        }
        return format!("Opus 4.6 · Most capable for complex work{suffix}");
    }
    "Sonnet 4.6 · Best for everyday tasks".to_string()
}

/// Maps to: CC `utils/model/model.ts:298-305#renderDefaultModelSetting`.
pub fn render_default_model_setting(setting: &str) -> String {
    if setting == "opusplan" {
        return "Opus 4.6 in plan mode, else Sonnet 4.6".to_string();
    }
    render_model_name(&parse_user_specified_model(setting))
}

/// Maps to: CC `utils/model/model.ts:307-312#getOpus46PricingSuffix`.
pub fn get_opus_46_pricing_suffix(fast_mode: bool) -> String {
    if crate::utils::model::providers::get_api_provider()
        != crate::utils::model::providers::ApiProvider::FirstParty
    {
        return String::new();
    }
    let pricing = crate::utils::model_cost::format_model_pricing(
        crate::utils::model_cost::get_opus_46_cost_tier(fast_mode),
    );
    let fast_mode_indicator = if fast_mode {
        format!(" ({})", crate::constants::figures::LIGHTNING_BOLT)
    } else {
        String::new()
    };
    format!(" ·{fast_mode_indicator} {pricing}")
}

/// Maps to: CC `utils/model/model.ts:508-536#resolveSkillModelOverride`.
///
/// Resolves a skill's `model:` frontmatter against the current model, carrying
/// the `[1m]` suffix over when the target family supports it.
///
/// A skill author writing `model: opus` means "use opus-class reasoning" — not
/// "downgrade to 200K". If the user is on `opus[1m]` at 230K tokens and invokes
/// a skill with `model: opus`, passing the bare alias through drops the
/// effective context window from 1M to 200K, which trips autocompact at 23%
/// apparent usage and surfaces "Context limit reached" even though nothing
/// overflowed.
///
/// The suffix only carries when the target actually supports it (sonnet/opus).
/// `model: haiku` on a 1M session still downgrades — haiku has no 1M variant, so
/// the autocompact that follows is correct. Skills that already specify `[1m]`
/// are left untouched.
///
/// CC's `currentModel` is typed `string` but the call sites pass
/// `options.mainLoopModel`, which can be undefined; `has1mContext(undefined)`
/// stringifies to a non-matching value, so the Rust `""` for an absent model
/// takes the same first branch.
pub fn resolve_skill_model_override(skill_model: &str, current_model: &str) -> String {
    if crate::utils::context::has_1m_context(skill_model)
        || !crate::utils::context::has_1m_context(current_model)
    {
        return skill_model.to_string();
    }
    // modelSupports1M matches on canonical IDs ('claude-opus-4-6',
    // 'claude-sonnet-4'); a bare 'opus' alias falls through unmatched. Resolve
    // first.
    if crate::utils::context::model_supports_1m(&parse_user_specified_model(skill_model)) {
        return format!("{skill_model}[1m]");
    }
    skill_model.to_string()
}

// @[MODEL LAUNCH]: Add a marketing name mapping for the new model below.
/// Maps to: CC `utils/model/model.ts:570-614#getMarketingNameForModel`.
pub fn get_marketing_name_for_model(model_id: &str) -> Option<String> {
    if crate::utils::model::providers::get_api_provider()
        == crate::utils::model::providers::ApiProvider::Foundry
    {
        // A Foundry deployment ID is user-defined, so it may bear no relation
        // to the actual model.
        return None;
    }

    let has_1m = model_id.to_ascii_lowercase().contains("[1m]");
    let canonical = get_canonical_name(model_id);
    let name = if canonical.contains("claude-opus-4-6") {
        if has_1m {
            "Opus 4.6 (with 1M context)"
        } else {
            "Opus 4.6"
        }
    } else if canonical.contains("claude-opus-4-5") {
        "Opus 4.5"
    } else if canonical.contains("claude-opus-4-1") {
        "Opus 4.1"
    } else if canonical.contains("claude-opus-4") {
        "Opus 4"
    } else if canonical.contains("claude-sonnet-4-6") {
        if has_1m {
            "Sonnet 4.6 (with 1M context)"
        } else {
            "Sonnet 4.6"
        }
    } else if canonical.contains("claude-sonnet-4-5") {
        if has_1m {
            "Sonnet 4.5 (with 1M context)"
        } else {
            "Sonnet 4.5"
        }
    } else if canonical.contains("claude-sonnet-4") {
        if has_1m {
            "Sonnet 4 (with 1M context)"
        } else {
            "Sonnet 4"
        }
    } else if canonical.contains("claude-3-7-sonnet") {
        "Claude 3.7 Sonnet"
    } else if canonical.contains("claude-3-5-sonnet") {
        "Claude 3.5 Sonnet"
    } else if canonical.contains("claude-haiku-4-5") {
        "Haiku 4.5"
    } else if canonical.contains("claude-3-5-haiku") {
        "Claude 3.5 Haiku"
    } else {
        return None;
    };
    Some(name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    /// CC reads exactly one env name per helper (`model.ts:36-38,131-138`),
    /// and `process.env.X || fallback` treats an empty value as unset.
    #[test]
    fn default_model_helpers_read_official_env_names_with_js_truthiness() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::set("ANTHROPIC_DEFAULT_SONNET_MODEL", "official-sonnet");
        crate::utils::process_env::set("ANTHROPIC_DEFAULT_OPUS_MODEL", "official-opus");
        crate::utils::process_env::set("ANTHROPIC_SMALL_FAST_MODEL", "official-haiku");

        assert_eq!(get_default_sonnet_model(), "official-sonnet");
        assert_eq!(get_default_opus_model(), "official-opus");
        assert_eq!(get_small_fast_model(), "official-haiku");

        crate::utils::process_env::set("ANTHROPIC_SMALL_FAST_MODEL", "");
        assert_eq!(
            get_small_fast_model(),
            DEFAULT_HAIKU_MODEL,
            "an empty env value is falsy in CC and must fall through"
        );

        crate::utils::process_env::remove("ANTHROPIC_DEFAULT_SONNET_MODEL");
        crate::utils::process_env::remove("ANTHROPIC_DEFAULT_OPUS_MODEL");
        crate::utils::process_env::remove("ANTHROPIC_SMALL_FAST_MODEL");
    }

    /// Maps to: CC `utils/model/model.ts:72-75` — a user-specified model that
    /// the `availableModels` allowlist forbids is dropped, so every consumer
    /// (main loop selection included) falls back to the default rather than
    /// pinning a model policy has ruled out. The source's truthiness guard
    /// leaves an empty setting alone.
    #[test]
    fn user_specified_model_setting_drops_models_the_allowlist_forbids() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let previous_override = crate::bootstrap::state::get_main_loop_model_override();
        let model = EnvVarGuard::unset("ANTHROPIC_MODEL");
        let root = std::env::temp_dir().join(format!(
            "cometix-model-allowlist-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("settings.json"),
            r#"{"availableModels":["haiku"]}"#,
        )
        .unwrap();
        let config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let haiku = EnvVarGuard::set("ANTHROPIC_DEFAULT_HAIKU_MODEL", "default-haiku");
        crate::utils::settings::settings_cache::reset_settings_cache();
        crate::bootstrap::state::set_main_loop_model_override(None);

        crate::utils::process_env::set("ANTHROPIC_MODEL", "haiku");
        assert_eq!(get_user_specified_model_setting().as_deref(), Some("haiku"));
        assert_eq!(get_main_loop_model(), "default-haiku");

        crate::utils::process_env::set("ANTHROPIC_MODEL", "opus");
        assert_eq!(get_user_specified_model_setting(), None);
        assert_eq!(get_main_loop_model(), get_default_main_loop_model());

        // An empty setting stays empty: the source guards the allowlist check
        // behind a truthiness test, so it never reaches `isModelAllowed`.
        crate::bootstrap::state::set_main_loop_model_override(Some(Some(String::new())));
        assert_eq!(get_user_specified_model_setting().as_deref(), Some(""));

        crate::bootstrap::state::set_main_loop_model_override(previous_override);
        drop((haiku, model, config));
        crate::utils::settings::settings_cache::reset_settings_cache();
        let _ = std::fs::remove_dir_all(&root);
    }
}
