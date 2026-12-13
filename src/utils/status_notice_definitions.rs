//! Maps to: CC `utils/statusNoticeDefinitions.tsx`.
//!
//! The definitions read the auth sources, the JetBrains state and the cwd
//! themselves, as CC's `isActive`/`render` do; the context carries only what
//! `StatusNotices` hands them.

use std::sync::Arc;

use iocraft::prelude::*;

use super::status_notice_helpers::{
    AGENT_DESCRIPTIONS_THRESHOLD, get_agent_descriptions_total_tokens,
};
use crate::constants::figures::figures;
use crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult;
use crate::utils::auth::{
    ApiKeySource, AuthTokenSource, GetAnthropicApiKeyOptions, get_anthropic_api_key_with_source,
    get_api_key_from_config_or_macos_keychain, get_auth_token_source, is_claude_ai_subscriber,
};
use crate::utils::claudemd::{ClaudeMdFile, MAX_MEMORY_CHARACTER_COUNT, get_large_memory_files};
use crate::utils::config::GlobalConfig;
use crate::utils::format::format_number;
use crate::utils::ide::{
    get_terminal_ide_type, is_supported_jetbrains_terminal, to_ide_display_name,
};
use crate::utils::jetbrains::is_jetbrains_plugin_installed_cached_sync;
use crate::utils::theme::Theme;

/// Maps to: CC `StatusNoticeType` (`:33`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatusNoticeType {
    Warning,
    Info,
}

/// Maps to: CC `StatusNoticeContext` (`:35-39`).
#[derive(Clone, Debug)]
pub struct StatusNoticeContext {
    pub config: GlobalConfig,
    pub agent_definitions: Option<Arc<AgentDefinitionsResult>>,
    pub memory_files: Vec<ClaudeMdFile>,
}

/// Maps to: CC `StatusNoticeDefinition` (`:41-46`). `render` takes the theme
/// CC's `<Text color>` reads from its provider.
pub struct StatusNoticeDefinition {
    pub id: &'static str,
    pub notice_type: StatusNoticeType,
    pub is_active: fn(&StatusNoticeContext) -> bool,
    pub render: fn(&StatusNoticeContext, Theme) -> AnyElement<'static>,
}

/// `<Text color={color}>{text}</Text>` nested in a parent `<Text>`.
fn segment(text: impl ToString, color: Option<Color>) -> StyledSegment {
    let mut segment = StyledSegment::new(text);
    segment.styles.color = color;
    segment
}

fn warning_figure(theme: Theme) -> AnyElement<'static> {
    element! { Text(content: figures().warning, color: theme.warning) }.into_any()
}

fn api_key_source() -> ApiKeySource {
    get_anthropic_api_key_with_source(GetAnthropicApiKeyOptions {
        skip_retrieving_key_from_api_key_helper: true,
    })
    .source
}

/// The source's name as CC writes it (`'none'` included).
fn api_key_source_name(source: ApiKeySource) -> &'static str {
    source.status_label().unwrap_or("none")
}

fn auth_token_source_name(source: AuthTokenSource) -> &'static str {
    source.status_label().unwrap_or("none")
}

/// Maps to: CC `largeMemoryFilesNotice` (`:49-77`).
static LARGE_MEMORY_FILES_NOTICE: StatusNoticeDefinition = StatusNoticeDefinition {
    id: "large-memory-files",
    notice_type: StatusNoticeType::Warning,
    is_active: |context| !get_large_memory_files(&context.memory_files).is_empty(),
    render: |context, theme| {
        let cwd = crate::utils::cwd::get_cwd();
        let cwd_string = cwd.to_string_lossy();
        let rows = get_large_memory_files(&context.memory_files)
            .into_iter()
            .map(|file| {
                let path = file.path.to_string_lossy();
                let display_path = if path.starts_with(cwd_string.as_ref()) {
                    crate::utils::path::node_path_relative(&cwd, &file.path)
                } else {
                    path.into_owned()
                };
                let mut display_path_segment = segment(display_path, None);
                display_path_segment.styles.bold = Some(true);
                let length = file.content.encode_utf16().count() as u64;
                element! {
                    View(key: file.path.to_string_lossy().into_owned(), flex_direction: FlexDirection::Row) {
                        #(warning_figure(theme))
                        Text(
                            color: theme.warning,
                            segments: Some(vec![
                                segment("Large ", None),
                                display_path_segment,
                                segment(
                                    format!(
                                        " will impact performance ({} chars > {})",
                                        format_number(length),
                                        format_number(MAX_MEMORY_CHARACTER_COUNT as u64)
                                    ),
                                    None,
                                ),
                                segment(" · /memory to edit", Some(theme.inactive)),
                            ]),
                            wrap: TextWrap::Wrap,
                        )
                    }
                }
                .into_any()
            })
            .collect::<Vec<_>>();
        element! { Fragment { #(rows) } }.into_any()
    },
};

/// Maps to: CC `claudeAiSubscriberExternalTokenNotice` (`:79-103`).
static CLAUDE_AI_SUBSCRIBER_EXTERNAL_TOKEN_NOTICE: StatusNoticeDefinition =
    StatusNoticeDefinition {
        id: "claude-ai-external-token",
        notice_type: StatusNoticeType::Warning,
        is_active: |_| {
            let auth_token_info = get_auth_token_source();
            is_claude_ai_subscriber()
                && matches!(
                    auth_token_info.source,
                    AuthTokenSource::AnthropicAuthToken | AuthTokenSource::ApiKeyHelper
                )
        },
        render: |_, theme| {
            let source = auth_token_source_name(get_auth_token_source().source);
            element! {
                View(flex_direction: FlexDirection::Row, margin_top: 1u32) {
                    #(warning_figure(theme))
                    Text(
                        content: format!("Auth conflict: Using {source} instead of Claude account subscription token. Either unset {source}, or run `claude /logout`."),
                        color: theme.warning,
                        wrap: TextWrap::Wrap,
                    )
                }
            }
            .into_any()
        },
    };

/// Maps to: CC `apiKeyConflictNotice` (`:105-131`).
static API_KEY_CONFLICT_NOTICE: StatusNoticeDefinition = StatusNoticeDefinition {
    id: "api-key-conflict",
    notice_type: StatusNoticeType::Warning,
    is_active: |_| {
        let api_key_source = api_key_source();
        get_api_key_from_config_or_macos_keychain().is_some()
            && matches!(
                api_key_source,
                ApiKeySource::AnthropicApiKey | ApiKeySource::ApiKeyHelper
            )
    },
    render: |_, theme| {
        let source = api_key_source_name(api_key_source());
        element! {
            View(flex_direction: FlexDirection::Row, margin_top: 1u32) {
                #(warning_figure(theme))
                Text(
                    content: format!("Auth conflict: Using {source} instead of Anthropic Console key. Either unset {source}, or run `claude /logout`."),
                    color: theme.warning,
                    wrap: TextWrap::Wrap,
                )
            }
        }
        .into_any()
    },
};

/// Maps to: CC `bothAuthMethodsNotice` (`:133-187`).
static BOTH_AUTH_METHODS_NOTICE: StatusNoticeDefinition = StatusNoticeDefinition {
    id: "both-auth-methods",
    notice_type: StatusNoticeType::Warning,
    is_active: |_| {
        let api_key_source = api_key_source();
        let auth_token_info = get_auth_token_source();
        api_key_source != ApiKeySource::None
            && auth_token_info.source != AuthTokenSource::None
            && !(api_key_source == ApiKeySource::ApiKeyHelper
                && auth_token_info.source == AuthTokenSource::ApiKeyHelper)
    },
    render: |_, theme| {
        let api_key_source = api_key_source_name(api_key_source());
        let auth_token_source = auth_token_source_name(get_auth_token_source().source);
        let token_action = match api_key_source {
            "ANTHROPIC_API_KEY" => "Unset the ANTHROPIC_API_KEY environment variable, or claude /logout then say \"No\" to the API key approval before login.".to_string(),
            "apiKeyHelper" => "Unset the apiKeyHelper setting.".to_string(),
            _ => "claude /logout".to_string(),
        };
        let api_key_action = if auth_token_source == "claude.ai" {
            "claude /logout to sign out of claude.ai.".to_string()
        } else {
            format!("Unset the {auth_token_source} environment variable.")
        };
        element! {
            View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                View(flex_direction: FlexDirection::Row) {
                    #(warning_figure(theme))
                    Text(
                        content: format!("Auth conflict: Both a token ({auth_token_source}) and an API key ({api_key_source}) are set. This may lead to unexpected behavior."),
                        color: theme.warning,
                        wrap: TextWrap::Wrap,
                    )
                }
                View(flex_direction: FlexDirection::Column, margin_left: 3u32) {
                    Text(
                        content: format!("· Trying to use {auth_token_source}? {token_action}"),
                        color: theme.warning,
                        wrap: TextWrap::Wrap,
                    )
                    Text(
                        content: format!("· Trying to use {api_key_source}? {api_key_action}"),
                        color: theme.warning,
                        wrap: TextWrap::Wrap,
                    )
                }
            }
        }
        .into_any()
    },
};

/// Maps to: CC `largeAgentDescriptionsNotice` (`:189-214`).
static LARGE_AGENT_DESCRIPTIONS_NOTICE: StatusNoticeDefinition = StatusNoticeDefinition {
    id: "large-agent-descriptions",
    notice_type: StatusNoticeType::Warning,
    is_active: |context| {
        get_agent_descriptions_total_tokens(context.agent_definitions.as_deref())
            > AGENT_DESCRIPTIONS_THRESHOLD
    },
    render: |context, theme| {
        let total_tokens =
            get_agent_descriptions_total_tokens(context.agent_definitions.as_deref());
        element! {
            View(flex_direction: FlexDirection::Row) {
                #(warning_figure(theme))
                Text(
                    color: theme.warning,
                    segments: Some(vec![
                        segment(
                            format!(
                                "Large cumulative agent descriptions will impact performance (~{} tokens > {})",
                                format_number(total_tokens),
                                format_number(AGENT_DESCRIPTIONS_THRESHOLD)
                            ),
                            None,
                        ),
                        segment(" · /agents to manage", Some(theme.inactive)),
                    ]),
                    wrap: TextWrap::Wrap,
                )
            }
        }
        .into_any()
    },
};

/// Maps to: CC `jetbrainsPluginNotice` (`:216-247`).
static JETBRAINS_PLUGIN_NOTICE: StatusNoticeDefinition = StatusNoticeDefinition {
    id: "jetbrains-plugin-install",
    notice_type: StatusNoticeType::Info,
    is_active: |context| {
        // Only show if running in JetBrains built-in terminal
        if !is_supported_jetbrains_terminal() {
            return false;
        }
        // Don't show if auto-install is disabled
        let should_auto_install = context.config.auto_install_ide_extension.unwrap_or(true);
        if !should_auto_install {
            return false;
        }
        // Check if plugin is already installed (cached to avoid repeated filesystem checks)
        get_terminal_ide_type()
            .is_some_and(|ide_type| !is_jetbrains_plugin_installed_cached_sync(&ide_type))
    },
    render: |_, theme| {
        let ide_name = to_ide_display_name(get_terminal_ide_type().as_deref());
        let ide_name_segment = segment(ide_name, Some(theme.ide));
        let mut url_segment = segment("https://docs.claude.com/s/claude-code-jetbrains", None);
        url_segment.styles.bold = Some(true);
        element! {
            View(flex_direction: FlexDirection::Row, gap: 1u32, margin_left: 1u32) {
                Text(content: figures().arrow_up, color: theme.ide)
                Text(
                    segments: Some(vec![
                        segment("Install the ", None),
                        ide_name_segment,
                        segment(" plugin from the JetBrains Marketplace: ", None),
                        url_segment,
                    ]),
                    wrap: TextWrap::Wrap,
                )
            }
        }
        .into_any()
    },
};

/// Maps to: CC `statusNoticeDefinitions` (`:251-258`), in its order.
pub static STATUS_NOTICE_DEFINITIONS: [&StatusNoticeDefinition; 6] = [
    &LARGE_MEMORY_FILES_NOTICE,
    &LARGE_AGENT_DESCRIPTIONS_NOTICE,
    &CLAUDE_AI_SUBSCRIBER_EXTERNAL_TOKEN_NOTICE,
    &API_KEY_CONFLICT_NOTICE,
    &BOTH_AUTH_METHODS_NOTICE,
    &JETBRAINS_PLUGIN_NOTICE,
];

/// Maps to: CC `getActiveNotices` (`:261-265`).
pub fn get_active_notices(context: &StatusNoticeContext) -> Vec<&'static StatusNoticeDefinition> {
    STATUS_NOTICE_DEFINITIONS
        .iter()
        .copied()
        .filter(|notice| (notice.is_active)(context))
        .collect()
}
