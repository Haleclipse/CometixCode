//! Maps to: CC `constants/system.ts`.
//!
//! Critical system constants extracted to break circular dependencies
//! (CC file header). Used by side queries and main API attribution.

const DEFAULT_PREFIX: &str = "You are Claude Code, Anthropic's official CLI for Claude.";
const AGENT_SDK_CLAUDE_CODE_PRESET_PREFIX: &str = "You are Claude Code, Anthropic's official CLI for Claude, running within the Claude Agent SDK.";
const AGENT_SDK_PREFIX: &str = "You are a Claude agent, built on Anthropic's Claude Agent SDK.";

/// Maps to: CC `constants/system.ts:14-18` `CLI_SYSPROMPT_PREFIX_VALUES`.
const CLI_SYSPROMPT_PREFIX_VALUES: [&str; 3] = [
    DEFAULT_PREFIX,
    AGENT_SDK_CLAUDE_CODE_PRESET_PREFIX,
    AGENT_SDK_PREFIX,
];

/// Maps to: CC `CLISyspromptPrefix` / values in `CLI_SYSPROMPT_PREFIXES`.
pub type CliSyspromptPrefix = &'static str;

/// Maps to: CC `constants/system.ts:26-28` `CLI_SYSPROMPT_PREFIXES`.
///
/// All possible CLI sysprompt prefix values, used by `splitSysPromptPrefix`
/// (`utils/api.rs`) to identify prefix blocks by content rather than position.
pub static CLI_SYSPROMPT_PREFIXES: std::sync::LazyLock<std::collections::HashSet<&'static str>> =
    std::sync::LazyLock::new(|| CLI_SYSPROMPT_PREFIX_VALUES.into_iter().collect());

/// Maps to: CC `getCLISyspromptPrefix(options?)`.
///
/// - Vertex: always DEFAULT_PREFIX
/// - Non-interactive + append system prompt: Agent SDK Claude Code preset
/// - Non-interactive: Agent SDK prefix
/// - Interactive: DEFAULT_PREFIX
pub fn get_cli_sysprompt_prefix(
    is_non_interactive: bool,
    has_append_system_prompt: bool,
) -> CliSyspromptPrefix {
    // Maps to: CC `if (apiProvider === 'vertex') return DEFAULT_PREFIX`.
    if matches!(
        crate::utils::model::providers::get_api_provider(),
        crate::utils::model::providers::ApiProvider::Vertex
    ) {
        return DEFAULT_PREFIX;
    }
    if is_non_interactive {
        if has_append_system_prompt {
            return AGENT_SDK_CLAUDE_CODE_PRESET_PREFIX;
        }
        return AGENT_SDK_PREFIX;
    }
    DEFAULT_PREFIX
}

/// Check if attribution header is enabled.
/// Maps to: CC `isAttributionHeaderEnabled()` — env falsy gate, then
/// `getFeatureValue_CACHED_MAY_BE_STALE('tengu_attribution_header', true)`.
/// The GrowthBook read is the source-controlled
/// `FeatureFlag::AttributionHeader` switch, not a live GrowthBook client.
///
/// @cometix offset: default `CLAUDE_CODE_ATTRIBUTION_HEADER` to `0` when unset
/// so the official gate skips assembling the header on production requests.
fn is_attribution_header_enabled() -> bool {
    let value = crate::utils::process_env::var("CLAUDE_CODE_ATTRIBUTION_HEADER")
        .unwrap_or_else(|| "0".to_string());
    if crate::utils::env_utils::is_env_defined_falsy(Some(&value)) {
        return false;
    }
    crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::AttributionHeader,
    )
}

/// Get attribution header for API requests.
/// Returns a header string with `cc_version` (including fingerprint) and
/// `cc_entrypoint`. Empty string when disabled.
///
/// Maps to: CC `getAttributionHeader(fingerprint)`.
///
/// Format:
/// `x-anthropic-billing-header: cc_version={VERSION}.{fp}; cc_entrypoint={ep};[ cc_workload={w};]`
///
/// `cc_workload` is the turn's workload tag (`utils/workload_context.rs`,
/// CC `constants/system.ts:83-91`), absent outside a tagged turn. CC may
/// also inject `cch=00000` (NATIVE_CLIENT_ATTESTATION, Bun-only), not
/// ported.
pub fn get_attribution_header(fingerprint: &str) -> String {
    if !is_attribution_header_enabled() {
        return String::new();
    }
    // Maps to: CC `const version = \`${MACRO.VERSION}.${fingerprint}\``
    let version = format!("{}.{}", crate::constants::product::VERSION, fingerprint);
    // Maps to: CC `process.env.CLAUDE_CODE_ENTRYPOINT ?? 'unknown'`
    let entrypoint = crate::utils::process_env::var("CLAUDE_CODE_ENTRYPOINT")
        .unwrap_or_else(|| "unknown".to_string());
    // cch=00000 placeholder is Bun-native attestation — omitted in Cometix.
    // `workload ? … : ''`: an empty tag adds nothing.
    let workload_pair = crate::utils::workload_context::get_workload()
        .filter(|workload| !workload.is_empty())
        .map(|workload| format!(" cc_workload={workload};"))
        .unwrap_or_default();
    let header = format!(
        "x-anthropic-billing-header: cc_version={version}; cc_entrypoint={entrypoint};{workload_pair}"
    );
    crate::utils::debug::log_for_debugging(&format!("attribution header {header}"));
    header
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    #[test]
    fn cli_sysprompt_prefix_interactive_is_default() {
        assert_eq!(
            get_cli_sysprompt_prefix(false, false),
            "You are Claude Code, Anthropic's official CLI for Claude."
        );
    }

    #[test]
    fn cli_sysprompt_prefix_print_mode_matches_official_agent_sdk_variants() {
        let _env = TEST_ENV_LOCK.lock().unwrap();
        let _vertex = EnvVarGuard::unset("CLAUDE_CODE_USE_VERTEX");
        // CC `getCLISyspromptPrefix({ isNonInteractive: true })` — `-p` / SDK.
        assert_eq!(
            get_cli_sysprompt_prefix(true, false),
            "You are a Claude agent, built on Anthropic's Claude Agent SDK."
        );
        // CC `hasAppendSystemPrompt: true` — `-p --append-system-prompt`.
        assert_eq!(
            get_cli_sysprompt_prefix(true, true),
            "You are Claude Code, Anthropic's official CLI for Claude, running within the Claude Agent SDK."
        );
    }

    #[test]
    fn cli_sysprompt_prefixes_contains_every_official_variant() {
        assert!(CLI_SYSPROMPT_PREFIXES.contains(get_cli_sysprompt_prefix(false, false)));
        assert!(CLI_SYSPROMPT_PREFIXES.contains(get_cli_sysprompt_prefix(true, false)));
        assert!(CLI_SYSPROMPT_PREFIXES.contains(get_cli_sysprompt_prefix(true, true)));
        assert_eq!(CLI_SYSPROMPT_PREFIXES.len(), 3);
        assert!(!CLI_SYSPROMPT_PREFIXES.contains("You are Claude Code."));
    }

    #[test]
    fn attribution_header_includes_fingerprint_when_enabled() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::set("CLAUDE_CODE_ATTRIBUTION_HEADER", "1");
        let header = get_attribution_header("abc");
        assert!(header.contains("cc_version="), "header={header:?}");
        assert!(header.contains(".abc"));
        assert!(header.contains("cc_entrypoint="));
    }

    /// CC `constants/system.ts:83-93`: inside a tagged turn the header ends
    /// with `cc_workload=<tag>;`; an empty tag, or none, adds nothing.
    #[test]
    fn attribution_header_carries_the_turns_workload_like_official() {
        use crate::utils::workload_context::WORKLOAD_STORAGE;
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _enabled = EnvVarGuard::set("CLAUDE_CODE_ATTRIBUTION_HEADER", "1");
        let _entrypoint = EnvVarGuard::set("CLAUDE_CODE_ENTRYPOINT", "sdk-cli");
        let base = format!(
            "x-anthropic-billing-header: cc_version={}.abc; cc_entrypoint=sdk-cli;",
            crate::constants::product::VERSION
        );
        assert_eq!(
            WORKLOAD_STORAGE.sync_scope(Some("cron".to_string()), || get_attribution_header("abc")),
            format!("{base} cc_workload=cron;")
        );
        assert_eq!(
            WORKLOAD_STORAGE.sync_scope(Some(String::new()), || get_attribution_header("abc")),
            base
        );
        assert_eq!(get_attribution_header("abc"), base);
    }

    #[test]
    fn attribution_header_defaults_to_disabled_when_env_unset() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("CLAUDE_CODE_ATTRIBUTION_HEADER");
        assert!(get_attribution_header("abc").is_empty());
    }
}
