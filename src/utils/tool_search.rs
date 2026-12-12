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

/// Maps to CC `utils/toolSearch.ts:385-460` `isToolSearchEnabled(...)`, the
/// request-time check: the model supports `tool_reference`, ToolSearch is in
/// the pool, and the mode is not 'standard'. The 'tst-auto' token threshold
/// (`checkAutoThreshold`) is not ported; that mode counts as on.
pub fn is_tool_search_enabled_for_request(
    model: &str,
    tools: &[crate::types::tools::Tool],
) -> bool {
    model_supports_tool_reference(model)
        && is_tool_search_tool_available(tools)
        && is_tool_search_enabled_optimistic()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ids::ToolUseId;
    use crate::types::message::{ToolResult, UserMessage};
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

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

    /// CC `utils/toolSearch.ts:385-460` `isToolSearchEnabled(...)`: the model
    /// must support `tool_reference` and ToolSearch must be in the pool.
    #[test]
    fn tool_search_request_gate_requires_model_support_and_tool_availability() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _betas = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS");
        let _mode = EnvVarGuard::unset("ENABLE_TOOL_SEARCH");
        let tools = vec![
            crate::tools::tool_search_tool::tool_search_tool_schema(),
            crate::tools::web_fetch_tool::web_fetch_tool_schema(),
        ];

        assert!(is_tool_search_enabled_for_request(
            "claude-sonnet-4-20250514",
            &tools
        ));
        assert!(!is_tool_search_enabled_for_request(
            "claude-3-5-haiku-latest",
            &tools
        ));
        assert!(!is_tool_search_enabled_for_request(
            "claude-sonnet-4-20250514",
            &[crate::tools::web_fetch_tool::web_fetch_tool_schema()],
        ));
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
