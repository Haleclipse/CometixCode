//! Tool Search utilities.
//!
//! Maps to CC `utils/toolSearch.ts`. This module owns message-history scans and
//! request-time helpers for dynamic tool loading; tool metadata and prompts stay
//! in `tools/tool_search_tool/*`, and SDK projection stays in `utils/api.rs`.

use crate::types::message::{Message, ToolResultContentBlock, UserContent};
use std::collections::BTreeSet;

/// Maps to CC `utils/toolSearch.ts` `extractDiscoveredToolNames(...)`.
///
/// Scans user `tool_result` blocks and compact-boundary carry-forward metadata
/// so `services/api/claude.rs` can include only discovered deferred tools in
/// the next request.
pub fn extract_discovered_tool_names(messages: &[Message]) -> BTreeSet<String> {
    let mut discovered = BTreeSet::new();

    for message in messages {
        if let Message::System(crate::types::message::SystemMessage::CompactBoundary {
            compact_metadata,
            ..
        }) = message
        {
            if let Some(metadata) = compact_metadata {
                discovered.extend(metadata.pre_compact_discovered_tools.iter().cloned());
            }
            continue;
        }

        let Message::User(user) = message else {
            continue;
        };
        for content in &user.content {
            let UserContent::ToolResult(result) = content else {
                continue;
            };
            for block in &result.content_blocks {
                if let ToolResultContentBlock::ToolReference { tool_name } = block {
                    discovered.insert(tool_name.clone());
                }
            }
        }
    }

    discovered
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeferredToolsDelta {
    pub added_names: Vec<String>,
    pub added_lines: Vec<String>,
    pub removed_names: Vec<String>,
}

/// Maps to CC `utils/toolSearch.ts:646-706` `getDeferredToolsDelta(...)`.
pub fn get_deferred_tools_delta(
    tools: &[crate::types::tools::Tool],
    messages: &[Message],
) -> Option<DeferredToolsDelta> {
    let mut announced = BTreeSet::new();
    for message in messages {
        let Message::Attachment(crate::types::message::AttachmentMessage {
            attachment:
                crate::types::message::Attachment::DeferredToolsDelta {
                    added_names,
                    removed_names,
                    ..
                },
            ..
        }) = message
        else {
            continue;
        };
        for name in added_names {
            announced.insert(name.clone());
        }
        for name in removed_names {
            announced.remove(name);
        }
    }

    let deferred = tools
        .iter()
        .filter(|tool| crate::tools::tool_search_tool::prompt::is_deferred_tool(tool))
        .collect::<Vec<_>>();
    let deferred_names = deferred
        .iter()
        .map(|tool| tool.name.as_str())
        .collect::<BTreeSet<_>>();
    let pool_names = tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect::<BTreeSet<_>>();
    let added = deferred
        .iter()
        .filter(|tool| !announced.contains(&tool.name))
        .collect::<Vec<_>>();
    let mut added_names = added
        .iter()
        .map(|tool| tool.name.clone())
        .collect::<Vec<_>>();
    let mut added_lines = added
        .iter()
        .map(|tool| crate::tools::tool_search_tool::prompt::format_deferred_tool_line(tool))
        .collect::<Vec<_>>();
    let mut removed_names = announced
        .into_iter()
        .filter(|name| {
            !deferred_names.contains(name.as_str()) && !pool_names.contains(name.as_str())
        })
        .collect::<Vec<_>>();
    // Tool names are ASCII (MCP names go through `normalizeNameForMCP`), so
    // byte order is JS's default UTF-16 order.
    added_names.sort();
    added_lines.sort();
    removed_names.sort();
    if added_names.is_empty() && removed_names.is_empty() {
        return None;
    }
    Some(DeferredToolsDelta {
        added_names,
        added_lines,
        removed_names,
    })
}

/// Maps to CC `utils/toolSearch.ts:624-634` `isDeferredToolsDeltaEnabled()`:
/// deferred tools are announced through persisted `deferred_tools_delta`
/// attachments rather than the `<available-deferred-tools>` block prepended
/// to each request. Internal builds, or the `tengu_glacier_2xr` switch.
pub fn is_deferred_tools_delta_enabled() -> bool {
    crate::utils::build_profile::has_internal_capability(
        crate::utils::build_profile::InternalCapability::Prompts,
    ) || crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::DeferredToolsDelta,
    )
}

/// Maps to CC `utils/toolSearch.ts` `ToolSearchMode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolSearchMode {
    /// `'tst'`: deferred tools are always loaded through ToolSearch.
    Tst,
    /// `'tst-auto'`: deferred once their size passes the auto threshold.
    TstAuto,
    /// `'standard'`: every tool is sent inline.
    Standard,
}

impl ToolSearchMode {
    /// CC's mode is the string union itself.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tst => "tst",
            Self::TstAuto => "tst-auto",
            Self::Standard => "standard",
        }
    }
}

/// Maps to CC `utils/toolSearch.ts:55-70` `parseAutoPercentage(value)`.
fn parse_auto_percentage(value: &str) -> Option<f64> {
    let percent_str = value.strip_prefix("auto:")?;
    let percent = crate::utils::string_utils::js_parse_int(percent_str, Some(10));
    if percent.is_nan() {
        crate::utils::debug::log_for_debugging(&format!(
            "Invalid ENABLE_TOOL_SEARCH value \"{value}\": expected auto:N where N is a number."
        ));
        return None;
    }
    Some(percent.clamp(0.0, 100.0))
}

/// Maps to CC `utils/toolSearch.ts:75-78` `isAutoToolSearchMode(value)`.
fn is_auto_tool_search_mode(value: Option<&str>) -> bool {
    value.is_some_and(|value| value == "auto" || value.starts_with("auto:"))
}

/// Maps to CC `DEFAULT_AUTO_TOOL_SEARCH_PERCENTAGE`: of the context window.
const DEFAULT_AUTO_TOOL_SEARCH_PERCENTAGE: f64 = 10.0;

/// Maps to CC `CHARS_PER_TOKEN`, for tool definitions.
const CHARS_PER_TOKEN: f64 = 2.5;

/// Maps to CC `utils/toolSearch.ts:83-93` `getAutoToolSearchPercentage()`.
fn get_auto_tool_search_percentage() -> f64 {
    let value = crate::utils::process_env::var("ENABLE_TOOL_SEARCH");
    match value.as_deref() {
        None | Some("") | Some("auto") => DEFAULT_AUTO_TOOL_SEARCH_PERCENTAGE,
        Some(value) => parse_auto_percentage(value).unwrap_or(DEFAULT_AUTO_TOOL_SEARCH_PERCENTAGE),
    }
}

/// Maps to CC `utils/toolSearch.ts:104-109` `getAutoToolSearchTokenThreshold`.
fn get_auto_tool_search_token_threshold(model: &str) -> f64 {
    let betas = crate::utils::betas::get_merged_betas(model, false);
    let context_window = crate::utils::context::get_context_window_for_model(model, &betas) as f64;
    (context_window * (get_auto_tool_search_percentage() / 100.0)).floor()
}

/// Maps to CC `utils/toolSearch.ts:115-117` `getAutoToolSearchCharThreshold`.
pub fn get_auto_tool_search_char_threshold(model: &str) -> f64 {
    (get_auto_tool_search_token_threshold(model) * CHARS_PER_TOKEN).floor()
}

/// Maps to CC `utils/toolSearch.ts:340-365`
/// `calculateDeferredToolDescriptionChars`: name, prompt and input schema,
/// in UTF-16 units as JS counts them.
fn calculate_deferred_tool_description_chars(
    tools: &[crate::types::tools::Tool],
    tool_permission_context: &crate::tool::ToolPermissionContext,
    agents: &[crate::tools::agent_tool::load_agents_dir::AgentDefinition],
) -> usize {
    let length = |text: &str| text.encode_utf16().count();
    tools
        .iter()
        .filter(|tool| crate::tools::tool_search_tool::prompt::is_deferred_tool(tool))
        .map(|tool| {
            let description = tool.prompt(&crate::tool::ToolPromptOptions {
                tool_permission_context,
                tools,
                agents,
                allowed_agent_types: None,
            });
            let input_schema = crate::utils::slow_operations::json_stringify(&tool.input_schema, 0);
            length(&tool.name) + length(&description) + length(&input_schema)
        })
        .sum()
}

/// Maps to CC `utils/toolSearch.ts:712-756` `checkAutoThreshold`, its
/// character fallback: whether the deferred tools are worth deferring, and the
/// debug description.
///
/// @cometix offset: CC first counts the deferred tools' tokens with the token
/// counting API (`getDeferredToolTokenCount`), and falls back to characters
/// when that is unavailable (a provider or gateway without it). The decision
/// is made here while the request is built, synchronously, so the characters
/// decide.
fn check_auto_threshold(
    tools: &[crate::types::tools::Tool],
    tool_permission_context: &crate::tool::ToolPermissionContext,
    agents: &[crate::tools::agent_tool::load_agents_dir::AgentDefinition],
    model: &str,
) -> (bool, String) {
    let chars = calculate_deferred_tool_description_chars(tools, tool_permission_context, agents);
    let threshold = get_auto_tool_search_char_threshold(model);
    (
        chars as f64 >= threshold,
        format!(
            "{chars} chars (threshold: {threshold}, {}% of context) (char fallback)",
            get_auto_tool_search_percentage()
        ),
    )
}

/// Maps to CC `utils/toolSearch.ts:172-198` `getToolSearchMode()`.
pub fn get_tool_search_mode() -> ToolSearchMode {
    // The beta kill switch forces 'standard' even when ENABLE_TOOL_SEARCH is
    // set: tool search puts beta shapes on the wire.
    if crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS").as_deref(),
    ) {
        return ToolSearchMode::Standard;
    }
    let value = crate::utils::process_env::var("ENABLE_TOOL_SEARCH");
    let auto_percent = value
        .as_deref()
        .filter(|value| !value.is_empty())
        .and_then(parse_auto_percentage);
    if auto_percent == Some(0.0) {
        return ToolSearchMode::Tst;
    }
    if auto_percent == Some(100.0) {
        return ToolSearchMode::Standard;
    }
    if is_auto_tool_search_mode(value.as_deref()) {
        return ToolSearchMode::TstAuto;
    }
    if crate::utils::env_utils::is_env_truthy(value.as_deref()) {
        return ToolSearchMode::Tst;
    }
    if crate::utils::env_utils::is_env_defined_falsy(value.as_deref()) {
        return ToolSearchMode::Standard;
    }
    ToolSearchMode::Tst
}

/// Maps to CC `utils/toolSearch.ts:239-252` `modelSupportsToolReference(model)`:
/// models support `tool_reference` blocks unless they match an unsupported
/// pattern (`DEFAULT_UNSUPPORTED_MODEL_PATTERNS`, `:204`; the GrowthBook
/// override `tengu_tool_search_unsupported_models` is not consulted).
pub fn model_supports_tool_reference(model: &str) -> bool {
    !model.to_ascii_lowercase().contains("haiku")
}

/// CC `isToolSearchEnabledOptimistic` logs its decision once per process.
static LOGGED_OPTIMISTIC: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Maps to CC `utils/toolSearch.ts:268-312` `isToolSearchEnabledOptimistic()`:
/// tool search might be on — ToolSearch joins the tool pool and
/// `tool_reference` blocks are kept; the request-time check decides the rest.
///
/// Cometix-specific deviation: CC also turns tool search off when
/// ENABLE_TOOL_SEARCH is unset, the provider is first-party and
/// ANTHROPIC_BASE_URL is not an Anthropic host (`:298-311`), on the guess
/// that such a gateway rejects `tool_reference` blocks. Here the mode alone
/// decides, so tool search stays on behind a gateway that forwards it, and
/// `ENABLE_TOOL_SEARCH=false` (or the beta kill switch) turns it off.
pub fn is_tool_search_enabled_optimistic() -> bool {
    let mode = get_tool_search_mode();
    let enabled = mode != ToolSearchMode::Standard;
    if !LOGGED_OPTIMISTIC.swap(true, std::sync::atomic::Ordering::Relaxed) {
        crate::utils::debug::log_for_debugging(&format!(
            "[ToolSearch:optimistic] mode={}, ENABLE_TOOL_SEARCH={}, result={enabled}",
            mode.as_str(),
            crate::utils::process_env::var("ENABLE_TOOL_SEARCH")
                .unwrap_or_else(|| "undefined".to_string()),
        ));
    }
    enabled
}

/// Maps to CC `utils/toolSearch.ts` `isToolSearchToolAvailable(tools)`:
/// ToolSearch is in the pool (it can be disallowed).
pub fn is_tool_search_tool_available(tools: &[crate::types::tools::Tool]) -> bool {
    tools.iter().any(|tool| {
        crate::types::tools::tool_matches_name(
            tool,
            crate::tools::tool_search_tool::prompt::TOOL_SEARCH_TOOL_NAME,
        )
    })
}

/// Maps to CC `utils/toolSearch.ts:385-473` `isToolSearchEnabled(...)`, the
/// request-time check: the model supports `tool_reference`, ToolSearch is in
/// the pool, and the mode turns it on — 'tst-auto' once the deferred tools
/// pass the threshold.
pub fn is_tool_search_enabled_for_request(
    model: &str,
    tools: &[crate::types::tools::Tool],
    tool_permission_context: Option<&crate::tool::ToolPermissionContext>,
    agents: &[crate::tools::agent_tool::load_agents_dir::AgentDefinition],
) -> bool {
    use crate::utils::debug::log_for_debugging;
    if !model_supports_tool_reference(model) {
        log_for_debugging(&format!(
            "Tool search disabled for model '{model}': model does not support tool_reference blocks. This feature is only available on Claude Sonnet 4+, Opus 4+, and newer models."
        ));
        return false;
    }
    if !is_tool_search_tool_available(tools) {
        log_for_debugging(
            "Tool search disabled: ToolSearchTool is not available (may have been disallowed via disallowedTools).",
        );
        return false;
    }
    match get_tool_search_mode() {
        ToolSearchMode::Tst => true,
        ToolSearchMode::Standard => false,
        ToolSearchMode::TstAuto => {
            let default_context;
            let tool_permission_context = match tool_permission_context {
                Some(context) => context,
                None => {
                    default_context = crate::tool::ToolPermissionContext::default();
                    &default_context
                }
            };
            let (enabled, description) =
                check_auto_threshold(tools, tool_permission_context, agents, model);
            log_for_debugging(&format!(
                "Auto tool search {}: {description}",
                if enabled { "enabled" } else { "disabled" }
            ));
            enabled
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ids::ToolUseId;
    use crate::types::message::{ToolResult, UserMessage};
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    // `auto`: on once the deferred tools pass 10% of the context window, at
    // 2.5 characters a token; `auto:N` moves the threshold.
    #[test]
    fn auto_mode_defers_only_past_the_threshold() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _betas = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS");
        let model = "claude-sonnet-4-6";
        let mcp = |description_chars: usize| crate::types::tools::Tool {
            name: "mcp__srv__big".into(),
            description: "x".repeat(description_chars),
            is_mcp: true,
            ..Default::default()
        };
        let enabled = |mode: &str, description_chars: usize| {
            let _mode = EnvVarGuard::set("ENABLE_TOOL_SEARCH", mode);
            let tools = vec![
                crate::tools::tool_search_tool::tool_search_tool_schema(),
                mcp(description_chars),
            ];
            is_tool_search_enabled_for_request(model, &tools, None, &[])
        };
        let threshold = {
            let _mode = EnvVarGuard::set("ENABLE_TOOL_SEARCH", "auto");
            get_auto_tool_search_char_threshold(model) as usize
        };
        assert!(threshold > 1000, "{threshold}");
        assert!(!enabled("auto", 10));
        assert!(enabled("auto", threshold));
        assert!(enabled("auto:1", threshold / 5));
        assert!(enabled("true", 10));
        assert!(!enabled("false", threshold * 2));
        assert!(
            !enabled("auto", 10)
                && !is_tool_search_enabled_for_request(
                    "claude-haiku-4-5",
                    &[
                        crate::tools::tool_search_tool::tool_search_tool_schema(),
                        mcp(threshold * 2)
                    ],
                    None,
                    &[],
                )
        );
    }

    /// CC `utils/toolSearch.ts:172-198` `getToolSearchMode()`: ENABLE_TOOL_SEARCH
    /// picks the mode, `auto:N` is parsed and clamped, and the beta kill switch
    /// wins over all of it.
    #[test]
    fn tool_search_mode_follows_enable_tool_search_like_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _betas = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS");
        let mode = |value: Option<&str>| {
            let _value = match value {
                Some(value) => EnvVarGuard::set("ENABLE_TOOL_SEARCH", value),
                None => EnvVarGuard::unset("ENABLE_TOOL_SEARCH"),
            };
            get_tool_search_mode()
        };
        use ToolSearchMode::{Standard, Tst, TstAuto};
        let expected = [
            (None, Tst),
            (Some(""), Tst),
            (Some("true"), Tst),
            (Some("1"), Tst),
            (Some("something"), Tst),
            (Some("false"), Standard),
            (Some("0"), Standard),
            (Some("off"), Standard),
            (Some("auto"), TstAuto),
            (Some("auto:50"), TstAuto),
            (Some("auto:abc"), TstAuto),
            (Some("auto:0"), Tst),
            (Some("auto:-5"), Tst),
            (Some("auto:100"), Standard),
            (Some("auto:150"), Standard),
        ];
        assert_eq!(expected.map(|(value, _)| (value, mode(value))), expected);

        let _kill = EnvVarGuard::set("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS", "1");
        assert_eq!(mode(Some("true")), Standard);
    }

    /// A Cometix-specific deviation from CC `utils/toolSearch.ts:298-311`: a
    /// first-party provider behind a non-Anthropic base URL keeps tool search
    /// on unless ENABLE_TOOL_SEARCH turns it off.
    #[test]
    fn tool_search_behind_a_gateway_follows_enable_tool_search_alone() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _betas = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS");
        let _bedrock = EnvVarGuard::unset("CLAUDE_CODE_USE_BEDROCK");
        let _vertex = EnvVarGuard::unset("CLAUDE_CODE_USE_VERTEX");
        let _foundry = EnvVarGuard::unset("CLAUDE_CODE_USE_FOUNDRY");
        let _base_url = EnvVarGuard::set("ANTHROPIC_BASE_URL", "https://gateway.example");
        {
            let _unset = EnvVarGuard::unset("ENABLE_TOOL_SEARCH");
            assert!(is_tool_search_enabled_optimistic());
        }
        let _off = EnvVarGuard::set("ENABLE_TOOL_SEARCH", "false");
        assert!(!is_tool_search_enabled_optimistic());
    }

    #[test]
    fn extract_discovered_tool_names_reads_tool_reference_blocks_like_official() {
        let messages = vec![
            Message::User(UserMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![UserContent::Text("hello".to_string().into())],
                is_compact_summary: false,
                plan_content: None,
                image_paste_ids: None,
                is_visible_in_transcript_only: false,
                mcp_meta: None,
                source_tool_assistant_uuid: None,
                permission_mode: None,
                origin: None,
                summarize_metadata: None,
            }),
            Message::User(UserMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![UserContent::ToolResult(ToolResult {
                    tool_use_id: ToolUseId("toolu_search".to_string()),
                    content: "{}".to_string(),
                    is_error: false,
                    content_blocks: vec![
                        ToolResultContentBlock::ToolReference {
                            tool_name: "WebFetch".to_string(),
                        },
                        ToolResultContentBlock::ToolReference {
                            tool_name: "ReadMcpResourceTool".to_string(),
                        },
                    ],
                    tool_use_result: None,
                })],
                is_compact_summary: false,
                plan_content: None,
                image_paste_ids: None,
                is_visible_in_transcript_only: false,
                mcp_meta: None,
                source_tool_assistant_uuid: None,
                permission_mode: None,
                origin: None,
                summarize_metadata: None,
            }),
        ];

        let discovered = extract_discovered_tool_names(&messages);

        assert_eq!(
            discovered,
            ["ReadMcpResourceTool".to_string(), "WebFetch".to_string()]
                .into_iter()
                .collect()
        );
    }

    #[test]
    fn extract_discovered_tool_names_reads_compact_boundary_carry_forward() {
        let messages = vec![Message::System(
            crate::types::message::SystemMessage::compact_boundary(Some(
                crate::types::message::CompactMetadata {
                    pre_compact_discovered_tools: vec![
                        "WebFetch".to_string(),
                        "ReadMcpResourceTool".to_string(),
                    ],
                    ..Default::default()
                },
            )),
        )];

        let discovered = extract_discovered_tool_names(&messages);

        assert_eq!(
            discovered,
            ["ReadMcpResourceTool".to_string(), "WebFetch".to_string()]
                .into_iter()
                .collect()
        );
    }
}
