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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::agent_tool::built_in::general_purpose_agent::general_purpose_agent;
    use crate::tools::agent_tool::load_agents_dir::{AgentDefinition, AgentDefinitionSource};
    use crate::utils::claudemd::{ClaudeMdKind, ClaudeMdSource};
    use crate::utils::config::CustomApiKeyResponses;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK, TempProjectDir};

    /// No auth source of the host's: a scratch config home and managed root,
    /// a project of its own, and none of the auth variables the definitions
    /// read. The test global config is this thread's.
    struct IsolatedAuth {
        _guards: Vec<EnvVarGuard>,
        _project: TempProjectDir,
        home: std::path::PathBuf,
        previous: Option<GlobalConfig>,
    }

    impl IsolatedAuth {
        fn new(config: GlobalConfig) -> Self {
            let home = crate::utils::node_os::tmpdir().join(format!(
                "cometix-status-notices-{}",
                uuid::Uuid::new_v4().simple()
            ));
            std::fs::create_dir_all(home.join("config")).unwrap();
            std::fs::create_dir_all(home.join("managed")).unwrap();
            let mut guards = vec![
                EnvVarGuard::set("CLAUDE_CONFIG_DIR", home.join("config")),
                EnvVarGuard::set("CLAUDE_CODE_MANAGED_SETTINGS_PATH", home.join("managed")),
            ];
            for key in [
                "ANTHROPIC_API_KEY",
                "ANTHROPIC_AUTH_TOKEN",
                "CLAUDE_CODE_OAUTH_TOKEN",
                "CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR",
                "CLAUDE_CODE_API_KEY_FILE_DESCRIPTOR",
                "CLAUDE_CODE_USE_BEDROCK",
                "CLAUDE_CODE_USE_VERTEX",
                "CLAUDE_CODE_USE_FOUNDRY",
                "CLAUDE_CODE_SIMPLE",
                "NODE_ENV",
                "CI",
                // A JetBrains host terminal, for a process whose
                // `env.terminal` has not been read yet.
                "TERMINAL_EMULATOR",
                "__CFBundleIdentifier",
            ] {
                guards.push(EnvVarGuard::unset(key));
            }
            let project = TempProjectDir::with_files(&[]);
            crate::utils::settings::settings_cache::reset_settings_cache();
            let previous = crate::utils::config::replace_test_global_config(Some(config));
            Self {
                _guards: guards,
                _project: project,
                home,
                previous,
            }
        }
    }

    impl Drop for IsolatedAuth {
        fn drop(&mut self) {
            crate::utils::config::replace_test_global_config(self.previous.take());
            crate::utils::settings::settings_cache::reset_settings_cache();
            let _ = std::fs::remove_dir_all(&self.home);
        }
    }

    fn context() -> StatusNoticeContext {
        StatusNoticeContext {
            config: crate::utils::config::load_global_config(),
            agent_definitions: None,
            memory_files: Vec::new(),
        }
    }

    fn active_ids(context: &StatusNoticeContext) -> Vec<&'static str> {
        get_active_notices(context)
            .into_iter()
            .map(|notice| notice.id)
            .collect()
    }

    fn render(notice: &StatusNoticeDefinition, context: &StatusNoticeContext) -> String {
        let theme = *crate::utils::theme::current();
        let element = (notice.render)(context, theme);
        element! {
            ContextProvider(value: Context::owned(theme)) {
                View(flex_direction: FlexDirection::Column) { #(element) }
            }
        }
        .render(Some(200))
        .to_string()
    }

    fn memory_file(path: std::path::PathBuf, content: String) -> ClaudeMdFile {
        ClaudeMdFile {
            path,
            source: ClaudeMdSource::Project,
            kind: ClaudeMdKind::Project,
            content,
            parent: None,
            is_nested: false,
        }
    }

    /// CC `:251-258`, `:261-265`: the table's order, and each definition's
    /// `isActive` on what the context carries — memory files over the limit
    /// (UTF-16 units: 20,001 emoji count) and custom agents' descriptions
    /// over the threshold — with no auth source set.
    #[test]
    fn context_notices_follow_the_table_order() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _auth = IsolatedAuth::new(GlobalConfig::default());
        assert_eq!(
            STATUS_NOTICE_DEFINITIONS.map(|notice| notice.id),
            [
                "large-memory-files",
                "large-agent-descriptions",
                "claude-ai-external-token",
                "api-key-conflict",
                "both-auth-methods",
                "jetbrains-plugin-install",
            ]
        );
        assert!(active_ids(&context()).is_empty());

        let mut context = context();
        context.memory_files = vec![memory_file(
            crate::utils::cwd::get_cwd().join("CLAUDE.md"),
            "😀".repeat(20_001),
        )];
        context.agent_definitions = Some(Arc::new(AgentDefinitionsResult {
            active_agents: vec![AgentDefinition {
                agent_type: "reviewer".to_string(),
                when_to_use: "x".repeat((AGENT_DESCRIPTIONS_THRESHOLD as usize + 1) * 4),
                source: AgentDefinitionSource::UserSettings,
                ..general_purpose_agent()
            }],
            ..AgentDefinitionsResult::default()
        }));
        assert_eq!(
            active_ids(&context),
            vec!["large-memory-files", "large-agent-descriptions"]
        );
    }

    /// CC `:49-77`: a file under the cwd is named relative to it, one
    /// elsewhere by its full path, each with its `content.length`.
    #[test]
    fn large_memory_file_rows_name_the_file_relative_to_the_cwd() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _auth = IsolatedAuth::new(GlobalConfig::default());
        let outside = crate::utils::node_os::tmpdir()
            .join("elsewhere")
            .join("CLAUDE.md");
        let mut context = context();
        context.memory_files = vec![
            memory_file(
                crate::utils::cwd::get_cwd()
                    .join(".claude")
                    .join("CLAUDE.md"),
                "x".repeat(MAX_MEMORY_CHARACTER_COUNT + 1),
            ),
            memory_file(outside.clone(), "😀".repeat(20_001)),
        ];

        let text = render(&LARGE_MEMORY_FILES_NOTICE, &context);
        assert!(
            text.contains(
                "Large .claude/CLAUDE.md will impact performance (40.0k chars > 40.0k) · /memory to edit"
            ),
            "canvas=\n{text}"
        );
        assert!(
            text.contains(&format!(
                "Large {} will impact performance (40.0k chars > 40.0k)",
                outside.display()
            )),
            "canvas=\n{text}"
        );
    }

    /// CC `:216-247` with `ide.ts:275-292` and `jetbrains.ts:187-191`: in a
    /// JetBrains terminal the notice shows unless auto-install is off. The
    /// plugin cache is empty — nothing ported fills it — so
    /// `isJetBrainsPluginInstalledCachedSync` is false.
    #[test]
    fn jetbrains_notice_shows_in_a_jetbrains_terminal_unless_auto_install_is_off() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // `env.terminal` is worked out once, on its first read in the
        // process; set the terminal before anything reads it, with none of
        // the variables `detectTerminal` checks earlier.
        let _terminal = [
            EnvVarGuard::set("TERMINAL_EMULATOR", "JetBrains-JediTerm"),
            EnvVarGuard::unset("CURSOR_TRACE_ID"),
            EnvVarGuard::unset("VSCODE_GIT_ASKPASS_MAIN"),
            EnvVarGuard::unset("__CFBundleIdentifier"),
            EnvVarGuard::unset("VisualStudioVersion"),
        ];
        assert_eq!(
            crate::utils::env::get().terminal.as_deref(),
            Some("pycharm"),
            "env.terminal was read before this test set the terminal"
        );
        let _auth = IsolatedAuth::new(GlobalConfig::default());

        assert_eq!(active_ids(&context()), vec!["jetbrains-plugin-install"]);
        let text = render(&JETBRAINS_PLUGIN_NOTICE, &context());
        assert!(
            text.contains(
                "Install the PyCharm plugin from the JetBrains Marketplace: https://docs.claude.com/s/claude-code-jetbrains"
            ),
            "canvas=\n{text}"
        );

        crate::utils::config::replace_test_global_config(Some(GlobalConfig {
            auto_install_ide_extension: Some(false),
            ..GlobalConfig::default()
        }));
        assert!(active_ids(&context()).is_empty());
    }

    /// CC `:105-131`: an `ANTHROPIC_API_KEY` beside a Console key conflicts
    /// only once it is the source — approved in `customApiKeyResponses` —
    /// and the notice names it; `:133-187` then sees a token and a key.
    #[test]
    fn api_key_conflict_follows_the_approved_key_source() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let console = GlobalConfig {
            primary_api_key: Some("sk-console".to_string()),
            ..GlobalConfig::default()
        };
        let _auth = IsolatedAuth::new(console.clone());
        let _api_key = EnvVarGuard::set("ANTHROPIC_API_KEY", "sk-ant-test");
        // Not approved: the source is the Console key itself.
        assert!(!(API_KEY_CONFLICT_NOTICE.is_active)(&context()));

        crate::utils::config::replace_test_global_config(Some(GlobalConfig {
            custom_api_key_responses: Some(CustomApiKeyResponses {
                approved: Some(vec![
                    crate::utils::auth_portable::normalize_api_key_for_config("sk-ant-test"),
                ]),
                rejected: None,
            }),
            ..console
        }));
        assert_eq!(active_ids(&context()), vec!["api-key-conflict"]);
        let text = render(&API_KEY_CONFLICT_NOTICE, &context());
        assert!(
            text.contains(
                "Auth conflict: Using ANTHROPIC_API_KEY instead of Anthropic Console key. Either unset ANTHROPIC_API_KEY, or run `claude /logout`."
            ),
            "canvas=\n{text}"
        );

        let _token = EnvVarGuard::set("ANTHROPIC_AUTH_TOKEN", "token");
        assert_eq!(
            active_ids(&context()),
            vec!["api-key-conflict", "both-auth-methods"]
        );
        let text = render(&BOTH_AUTH_METHODS_NOTICE, &context());
        for line in [
            "Auth conflict: Both a token (ANTHROPIC_AUTH_TOKEN) and an API key (ANTHROPIC_API_KEY) are set. This may lead to unexpected behavior.",
            "· Trying to use ANTHROPIC_AUTH_TOKEN? Unset the ANTHROPIC_API_KEY environment variable, or claude /logout then say \"No\" to the API key approval before login.",
            "· Trying to use ANTHROPIC_API_KEY? Unset the ANTHROPIC_AUTH_TOKEN environment variable.",
        ] {
            assert!(text.contains(line), "{line}\ncanvas=\n{text}");
        }
    }
}
