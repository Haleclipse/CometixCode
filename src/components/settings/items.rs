use crate::utils::config::GlobalConfig;
use crate::utils::settings::types::SettingsJson;
use crate::utils::theme;

#[derive(Debug, Clone)]
pub enum SettingValue {
    Bool(bool),
    Enum {
        options: Vec<String>,
        current: usize,
    },
    Display(String),
}

#[derive(Debug, Clone)]
pub struct SettingItem {
    pub id: &'static str,
    pub label: &'static str,
    pub value: SettingValue,
    pub search_text: &'static str,
    pub visible: bool,
}

impl SettingItem {
    pub fn display_value(&self) -> String {
        match &self.value {
            SettingValue::Bool(v) => v.to_string(),
            SettingValue::Enum { options, current } => {
                options.get(*current).cloned().unwrap_or_default()
            }
            SettingValue::Display(s) => s.clone(),
        }
    }

    pub fn is_managed(&self) -> bool {
        matches!(self.value, SettingValue::Display(_))
    }

    pub fn toggle(&mut self) {
        match &mut self.value {
            SettingValue::Bool(v) => *v = !*v,
            SettingValue::Enum { options, current } => {
                if !options.is_empty() {
                    *current = (*current + 1) % options.len();
                }
            }
            SettingValue::Display(_) => {}
        }
    }

    pub fn next_value(&mut self) {
        match &mut self.value {
            SettingValue::Bool(v) => *v = true,
            SettingValue::Enum { options, current } => {
                if !options.is_empty() && *current + 1 < options.len() {
                    *current += 1;
                }
            }
            SettingValue::Display(_) => {}
        }
    }

    pub fn prev_value(&mut self) {
        match &mut self.value {
            SettingValue::Bool(v) => *v = false,
            SettingValue::Enum { options, current } => {
                if !options.is_empty() && *current > 0 {
                    *current -= 1;
                }
            }
            SettingValue::Display(_) => {}
        }
    }
}

fn auto_updates_are_disabled(config: &GlobalConfig) -> bool {
    config.auto_updates == Some(false)
        || crate::utils::env_utils::is_env_truthy(
            crate::utils::process_env::var("DISABLE_AUTOUPDATER").as_deref(),
        )
        || crate::utils::env_utils::is_env_truthy(
            crate::utils::process_env::var("CLAUDE_CODE_DISABLE_AUTOUPDATER")
                .as_deref(),
        )
        // CC `config.ts:1742` `getEssentialTrafficOnlyReason()`.
        || crate::utils::privacy_level::get_essential_traffic_only_reason().is_some()
}

fn auto_updates_channel_display(config: &GlobalConfig, settings: &SettingsJson) -> String {
    if auto_updates_are_disabled(config) {
        "disabled".to_string()
    } else {
        settings
            .auto_updates_channel
            .as_deref()
            .unwrap_or("latest")
            .to_string()
    }
}

/// CC `Config.tsx:1179-1184` and `:1314-1328`: whether the normalized
/// `ANTHROPIC_API_KEY` is among `customApiKeyResponses.approved`. On
/// homespace the key is preserved for child processes but ignored by Claude
/// Code (`:1312-1316`), so it counts as absent.
pub fn custom_api_key_approved(config: &GlobalConfig) -> bool {
    use crate::utils::process_env::JsTruthy as _;
    if crate::utils::env_utils::is_running_on_homespace() {
        return false;
    }
    let Some(key) = crate::utils::process_env::var("ANTHROPIC_API_KEY").truthy() else {
        return false;
    };
    let normalized = crate::utils::config::normalize_api_key_for_config(&key);
    config
        .custom_api_key_responses
        .as_ref()
        .and_then(|responses| responses.approved.as_ref())
        .is_some_and(|approved| approved.contains(&normalized))
}

/// CC `Config.tsx:2302-2308`: `undefined` (unset, the outer `None`) shows the
/// hard-coded fallback teammates get; `null` (`Some(None)`) follows the
/// leader's model.
pub fn teammate_model_display_string(value: Option<Option<&str>>) -> String {
    match value {
        None => crate::utils::model::model::model_display_string(Some(
            &crate::utils::swarm::teammate_model::get_hardcoded_teammate_model_fallback(),
        )),
        Some(None) => "Default (leader's model)".to_string(),
        Some(Some(model)) => crate::utils::model::model::model_display_string(Some(model)),
    }
}

pub fn notification_channel_display(value: &str) -> String {
    match value.trim() {
        "auto" | "Auto" | "" => "Auto".to_string(),
        "iterm2" | "iTerm2" | "ITerm2" => "iTerm2 (OSC 9)".to_string(),
        "terminal_bell" | "Terminal bell" | "Terminal Bell" | "Bell" => {
            "Terminal Bell (\\a)".to_string()
        }
        "iterm2_with_bell" | "iTerm2 with bell" | "ITerm2 with bell" => {
            "iTerm2 w/ Bell".to_string()
        }
        "kitty" | "Kitty" => "Kitty (OSC 99)".to_string(),
        "ghostty" | "Ghostty" => "Ghostty (OSC 777)".to_string(),
        "notifications_disabled" | "Disabled" | "disabled" => "Disabled".to_string(),
        other => other.to_string(),
    }
}

/// What `Config.tsx` builds its rows from on every render: the component's
/// `globalConfig` and `settingsData` state (`:182-185`), the AppState slices
/// it reads (`:205-211`), and its `currentOutputStyle`/`currentLanguage`
/// state (`:186-193`).
#[derive(Debug, Clone, Copy)]
pub struct RowSources<'a> {
    pub config: &'a GlobalConfig,
    pub settings: &'a SettingsJson,
    /// `useAppState(s => s.verbose)` (`:206`).
    pub verbose: bool,
    /// `useAppState(s => s.thinkingEnabled)` (`:207`), shown `?? true`.
    pub thinking_enabled: Option<bool>,
    /// `isFastModeEnabled() ? s.fastMode : false` (`:208-210`).
    pub fast_mode: bool,
    /// `useAppState(s => s.promptSuggestionEnabled)` (`:211`).
    pub prompt_suggestion_enabled: bool,
    /// `useAppState(s => s.mainLoopModel)` (`:205`).
    pub main_loop_model: Option<&'a str>,
    /// `currentOutputStyle` (`:186-188`).
    pub output_style: &'a str,
    /// `currentLanguage` (`:190-192`).
    pub language: Option<&'a str>,
    /// `hasExternalClaudeMdIncludes(memoryFiles)` over the memory files
    /// read at mount with external includes forced in (`:303-305`).
    pub has_external_claude_md_includes: bool,
}

impl<'a> RowSources<'a> {
    /// Rows for a config and settings alone, with AppState at its defaults
    /// and the output style and language taken from the settings, as at a
    /// fresh mount.
    pub fn from_config_and_settings(config: &'a GlobalConfig, settings: &'a SettingsJson) -> Self {
        Self {
            config,
            settings,
            verbose: false,
            thinking_enabled: None,
            fast_mode: false,
            prompt_suggestion_enabled: false,
            main_loop_model: None,
            output_style: settings
                .output_style
                .as_deref()
                .filter(|style| !style.is_empty())
                .unwrap_or(crate::constants::output_styles::DEFAULT_OUTPUT_STYLE_NAME),
            language: settings.language.as_deref(),
            has_external_claude_md_includes: false,
        }
    }
}

pub fn build_items(sources: &RowSources<'_>) -> Vec<SettingItem> {
    let config = sources.config;
    let settings = sources.settings;
    // CC builds the gated rows inside `cond ? [...] : []` spreads, so a hidden
    // row's value is never computed; the rows below that read beyond the
    // sources (the teammate fallback model, the project config) do the same.
    let agent_swarms_enabled = crate::utils::agent_swarms_enabled::is_agent_swarms_enabled();
    vec![
        // ════════════════════════════════════════════════════
        // ════════════════════════════════════════════════════
        SettingItem {
            id: "autoCompactEnabled",
            label: "Auto-compact",
            value: SettingValue::Bool(config.auto_compact_enabled.unwrap_or(true)),
            search_text: "compact context window auto",
            visible: true,
        },
        SettingItem {
            id: "spinnerTipsEnabled",
            label: "Show tips",
            value: SettingValue::Bool(settings.spinner_tips_enabled.unwrap_or(true)),
            search_text: "tips hints help spinner",
            visible: true,
        },
        SettingItem {
            id: "prefersReducedMotion",
            label: "Reduce motion",
            value: SettingValue::Bool(settings.prefers_reduced_motion.unwrap_or(false)),
            search_text: "animation motion reduce accessibility",
            visible: true,
        },
        // @cometix offset: not an official setting. CC previews only completed
        // lines while streaming; Cometix also offers character streaming.
        // Reduce motion hides the preview regardless (CC REPL.tsx:1987).
        SettingItem {
            id: "streamingTextDisplay",
            label: "Streaming text",
            value: {
                let options = vec!["character".to_string(), "line".to_string()];
                let current = settings
                    .streaming_text_display
                    .as_deref()
                    .and_then(|mode| options.iter().position(|o| o == mode))
                    .unwrap_or(0);
                SettingValue::Enum { options, current }
            },
            search_text: "streaming text character line typewriter preview",
            visible: true,
        },
        SettingItem {
            id: "thinkingEnabled",
            label: "Thinking mode",
            // CC `:416` `thinkingEnabled ?? true`, from AppState.
            value: SettingValue::Bool(sources.thinking_enabled.unwrap_or(true)),
            search_text: "thinking extended",
            visible: true,
        },
        // condition: isFastModeEnabled() && isFastModeAvailable()
        SettingItem {
            id: "fastMode",
            label: "Fast mode (Opus 4.6 only)",
            // CC `:432` `!!isFastMode`, from AppState.
            value: SettingValue::Bool(sources.fast_mode),
            search_text: "fast mode speed opus",
            // CC `:427`: the row exists only where fast mode is enabled and
            // available (not on Bedrock/Vertex/Foundry or when an org turns
            // it off); toggling it rewrites the main-loop model.
            visible: crate::utils::fast_mode::is_fast_mode_enabled()
                && crate::utils::fast_mode::is_fast_mode_available(),
        },
        // condition: tengu_chomp_inflection feature
        SettingItem {
            id: "promptSuggestionEnabled",
            label: "Prompt suggestions",
            // CC `:467`, from AppState.
            value: SettingValue::Bool(sources.prompt_suggestion_enabled),
            search_text: "prompt suggestion inflection",
            visible: false,
        },
        // condition: ant-only (never in external builds)
        SettingItem {
            id: "speculationEnabled",
            label: "Speculative execution",
            // CC `:487` `globalConfig.speculationEnabled ?? true`.
            value: SettingValue::Bool(config.speculation_enabled.unwrap_or(true)),
            search_text: "speculation speculative execution",
            visible: false, // ant-only
        },
        SettingItem {
            id: "fileCheckpointingEnabled",
            label: "Rewind code (checkpoints)",
            value: SettingValue::Bool(config.file_checkpointing_enabled.unwrap_or(true)),
            search_text: "rewind checkpoint undo file",
            // CC `:299-301`, `:508`.
            visible: !crate::utils::env_utils::is_env_truthy(
                crate::utils::process_env::var("CLAUDE_CODE_DISABLE_FILE_CHECKPOINTING").as_deref(),
            ),
        },
        SettingItem {
            id: "verbose",
            label: "Verbose output",
            // CC `:534` `verbose`, from AppState.
            value: SettingValue::Bool(sources.verbose),
            search_text: "verbose debug output log",
            visible: true,
        },
        SettingItem {
            id: "expandThinking",
            label: "Expand thinking blocks",
            value: SettingValue::Bool(config.expand_thinking.unwrap_or(true)),
            search_text: "thinking expand collapse ctrl+o reasoning",
            visible: true,
        },
        SettingItem {
            id: "expandCollapsedReadSearch",
            label: "Expand read/search groups",
            value: SettingValue::Bool(config.expand_collapsed_read_search.unwrap_or(true)),
            search_text: "read search collapsed expand tool group ctrl+o",
            visible: true,
        },
        SettingItem {
            id: "terminalProgressBarEnabled",
            label: "Terminal progress bar",
            // CC default `terminalProgressBarEnabled: true` (`config.ts:616`).
            value: SettingValue::Bool(config.terminal_progress_bar_enabled.unwrap_or(true)),
            search_text: "terminal progress bar osc",
            visible: true,
        },
        // condition: tengu_terminal_sidebar feature
        SettingItem {
            id: "showStatusInTerminalTab",
            label: "Show status in terminal tab",
            // CC `:559` `?? false`.
            value: SettingValue::Bool(config.show_status_in_terminal_tab.unwrap_or(false)),
            search_text: "status terminal tab sidebar",
            visible: false, // feature-gated
        },
        SettingItem {
            id: "showTurnDuration",
            label: "Show turn duration",
            // CC default `showTurnDuration: true` (`config.ts:595`).
            value: SettingValue::Bool(config.show_turn_duration.unwrap_or(true)),
            search_text: "turn duration time",
            visible: true,
        },
        SettingItem {
            id: "defaultPermissionMode",
            label: "Default permission mode",
            value: {
                let mode = settings
                    .permissions
                    .as_ref()
                    .and_then(|p| p.default_mode.as_deref())
                    .or(settings.default_permission_mode.as_deref())
                    .unwrap_or("default");
                let options = vec![
                    "default".to_string(),
                    "plan".to_string(),
                    "acceptEdits".to_string(),
                    "dontAsk".to_string(),
                ];
                let current = options.iter().position(|o| o == mode).unwrap_or(0);
                SettingValue::Enum { options, current }
            },
            search_text: "permission mode auto plan accept default",
            visible: true,
        },
        // condition: TRANSCRIPT_CLASSIFIER feature
        SettingItem {
            id: "useAutoModeDuringPlan",
            label: "Use auto mode during plan",
            value: SettingValue::Bool(settings.use_auto_mode_during_plan.unwrap_or(true)),
            search_text: "auto mode plan",
            visible: false, // feature-gated (TRANSCRIPT_CLASSIFIER)
        },
        SettingItem {
            id: "respectGitignore",
            label: "Respect .gitignore in file picker",
            // CC `:688` `globalConfig.respectGitignore` — the global config,
            // not the settings key the file picker also consults.
            value: SettingValue::Bool(config.respect_gitignore.unwrap_or(true)),
            search_text: "gitignore ignore file filter picker",
            visible: true,
        },
        SettingItem {
            id: "copyFullResponse",
            label: "Always copy full response",
            value: SettingValue::Bool(config.copy_full_response.unwrap_or(false)),
            search_text: "copy full response clipboard",
            visible: true,
        },
        // Hidden until in-app selection support is implemented.
        SettingItem {
            id: "copyOnSelect",
            label: "Copy on select",
            // CC `:722` `?? true`.
            value: SettingValue::Bool(config.copy_on_select.unwrap_or(true)),
            search_text: "copy select clipboard",
            visible: false,
        },
        SettingItem {
            id: "autoUpdatesChannel",
            label: "Auto-update channel",
            value: SettingValue::Display(auto_updates_channel_display(config, settings)),
            search_text: "auto update channel version",
            visible: true,
        },
        // ════════════════════════════════════════════════════
        // ════════════════════════════════════════════════════
        SettingItem {
            id: "theme",
            label: "Theme",
            value: SettingValue::Display(
                theme::theme_display_label(config.theme.as_deref()).to_string(),
            ),
            search_text: "theme color appearance dark light ansi daltonized",
            visible: true,
        },
        SettingItem {
            id: "notifChannel",
            label: "Notifications",
            value: {
                let channel = config.preferred_notif_channel.as_deref().unwrap_or("auto");
                let options = vec![
                    "auto".to_string(),
                    "iterm2".to_string(),
                    "terminal_bell".to_string(),
                    "iterm2_with_bell".to_string(),
                    "kitty".to_string(),
                    "ghostty".to_string(),
                    "notifications_disabled".to_string(),
                ];
                let current = options
                    .iter()
                    .position(|option| option == channel)
                    .unwrap_or(0);
                SettingValue::Enum { options, current }
            },
            search_text: "notification bell sound alert iterm kitty ghostty",
            visible: true,
        },
        // condition: KAIROS || KAIROS_PUSH_NOTIFICATION
        SettingItem {
            id: "taskCompleteNotifEnabled",
            label: "Push when idle",
            // CC `:796` `?? false`.
            value: SettingValue::Bool(config.task_complete_notif_enabled.unwrap_or(false)),
            search_text: "push notification idle complete",
            visible: false, // feature-gated
        },
        // condition: KAIROS || KAIROS_PUSH_NOTIFICATION
        SettingItem {
            id: "inputNeededNotifEnabled",
            label: "Push when input needed",
            // CC `:812` `?? false`.
            value: SettingValue::Bool(config.input_needed_notif_enabled.unwrap_or(false)),
            search_text: "push notification input needed",
            visible: false, // feature-gated
        },
        // condition: KAIROS || KAIROS_PUSH_NOTIFICATION
        SettingItem {
            id: "agentPushNotifEnabled",
            label: "Push when Claude decides",
            // CC `:828` `?? false`.
            value: SettingValue::Bool(config.agent_push_notif_enabled.unwrap_or(false)),
            search_text: "push notification agent decides",
            visible: false, // feature-gated
        },
        SettingItem {
            id: "outputStyle",
            label: "Output style",
            // CC `:846` `currentOutputStyle`, seeded from `settingsData?.outputStyle
            // || DEFAULT_OUTPUT_STYLE_NAME` (`:186-188`), shown as is.
            value: SettingValue::Display(sources.output_style.to_string()),
            search_text: "output style format",
            visible: true,
        },
        // condition: KAIROS || KAIROS_BRIEF
        SettingItem {
            id: "defaultView",
            label: "What you see by default",
            // CC `:858-862`: unset shows as 'default', one of the options.
            value: {
                let view = settings.default_view.as_deref().unwrap_or("default");
                let options = vec![
                    "transcript".to_string(),
                    "chat".to_string(),
                    "default".to_string(),
                ];
                let current = options.iter().position(|o| o == view).unwrap_or(0);
                SettingValue::Enum { options, current }
            },
            search_text: "default view transcript chat",
            visible: false, // feature-gated (KAIROS)
        },
        SettingItem {
            id: "language",
            label: "Language",
            // CC `:893` `currentLanguage ?? 'Default (English)'`.
            value: SettingValue::Display(
                sources.language.unwrap_or("Default (English)").to_string(),
            ),
            search_text: "language locale chinese japanese",
            visible: true,
        },
        SettingItem {
            id: "editorMode",
            label: "Editor mode",
            value: {
                let mode = config.editor_mode.as_deref().unwrap_or("normal");
                let effective = if mode == "emacs" { "normal" } else { mode };
                let options = vec!["normal".to_string(), "vim".to_string()];
                let current = options.iter().position(|o| o == effective).unwrap_or(0);
                SettingValue::Enum { options, current }
            },
            search_text: "editor vim keybinding emacs",
            visible: true,
        },
        SettingItem {
            id: "prStatusFooterEnabled",
            label: "Show PR status footer",
            value: SettingValue::Bool(config.pr_status_footer_enabled.unwrap_or(true)),
            search_text: "pr pull request status footer badge",
            visible: true,
        },
        SettingItem {
            id: "model",
            label: "Model",
            // CC `:949` `mainLoopModel === null ? 'Default (recommended)' :
            // mainLoopModel`, from AppState.
            value: SettingValue::Display(
                sources
                    .main_loop_model
                    .unwrap_or("Default (recommended)")
                    .to_string(),
            ),
            search_text: "model ai claude sonnet opus haiku",
            visible: true,
        },
        // condition: hasAccessToIDEExtensionDiffFeature()
        SettingItem {
            id: "diffTool",
            label: "Diff tool",
            // CC `:958-959` `globalConfig.diffTool ?? 'auto'` over
            // `['terminal', 'auto']`, the order a toggle cycles through.
            value: {
                let tool = config.diff_tool.as_deref().unwrap_or("auto");
                let options = vec!["terminal".to_string(), "auto".to_string()];
                let current = options.iter().position(|o| o == tool).unwrap_or(1);
                SettingValue::Enum { options, current }
            },
            search_text: "diff tool ide terminal",
            visible: false,
        },
        // condition: !isSupportedTerminal()
        SettingItem {
            id: "autoConnectIde",
            label: "Auto-connect to IDE (external terminal)",
            value: SettingValue::Bool(config.auto_connect_ide.unwrap_or(false)),
            search_text: "auto connect ide extension external terminal",
            visible: false,
        },
        // condition: isSupportedTerminal()
        SettingItem {
            id: "autoInstallIdeExtension",
            label: "Auto-install IDE extension",
            value: SettingValue::Bool(config.auto_install_ide_extension.unwrap_or(true)),
            search_text: "auto install ide extension",
            visible: false,
        },
        SettingItem {
            id: "claudeInChromeDefaultEnabled",
            label: "Claude in Chrome enabled by default",
            // CC `:1026` `?? true`.
            value: SettingValue::Bool(config.claude_in_chrome_default_enabled.unwrap_or(true)),
            search_text: "chrome browser extension default",
            visible: true,
        },
        // condition: isAgentSwarmsEnabled()
        SettingItem {
            id: "teammateMode",
            label: "Teammate mode",
            // CC `:1053-1054` `globalConfig.teammateMode ?? 'auto'`.
            value: {
                let mode = config.teammate_mode.as_deref().unwrap_or("auto");
                let options = vec![
                    "auto".to_string(),
                    "tmux".to_string(),
                    "in-process".to_string(),
                ];
                let current = options.iter().position(|o| o == mode).unwrap_or(0);
                SettingValue::Enum { options, current }
            },
            search_text: "teammate mode swarm agent tmux",
            // CC `:1043`. The "[overridden: …]" label (`:1045-1048`) needs a
            // label built at render time, registered for later.
            visible: agent_swarms_enabled,
        },
        SettingItem {
            id: "teammateDefaultModel",
            label: "Default teammate model",
            // CC `:1082-1084`.
            value: SettingValue::Display(if agent_swarms_enabled {
                teammate_model_display_string(
                    config
                        .teammate_default_model
                        .as_ref()
                        .map(|model| model.as_deref()),
                )
            } else {
                String::new()
            }),
            search_text: "teammate default model",
            // CC `:1043`.
            visible: agent_swarms_enabled,
        },
        // condition: BRIDGE_MODE && isBridgeEnabled()
        SettingItem {
            id: "remoteControlAtStartup",
            label: "Enable Remote Control for all sessions",
            // CC `:1097-1101`: unset shows as 'default', over
            // `['true', 'false', 'default']`.
            value: {
                let value = match config.remote_control_at_startup {
                    None => "default",
                    Some(true) => "true",
                    Some(false) => "false",
                };
                let options = vec![
                    "true".to_string(),
                    "false".to_string(),
                    "default".to_string(),
                ];
                let current = options.iter().position(|o| o == value).unwrap_or(2);
                SettingValue::Enum { options, current }
            },
            search_text: "remote control bridge session",
            visible: false, // feature-gated (BRIDGE_MODE)
        },
        SettingItem {
            id: "showExternalIncludesDialog",
            label: "External CLAUDE.md includes",
            // CC `:1151-1158`: the current project's approval, read on render.
            value: SettingValue::Display(
                if sources.has_external_claude_md_includes
                    && crate::utils::config::get_current_project_config()
                        .has_claude_md_external_includes_approved
                        .unwrap_or(false)
                {
                    "true"
                } else {
                    "false"
                }
                .to_string(),
            ),
            search_text: "external claude md includes",
            // CC `:1146`.
            visible: sources.has_external_claude_md_includes,
        },
        // condition: ANTHROPIC_API_KEY env var
        SettingItem {
            id: "apiKey",
            label: "Use custom API key",
            // CC `:1179-1184`: whether the normalized ANTHROPIC_API_KEY is in
            // `customApiKeyResponses.approved`.
            value: SettingValue::Bool(custom_api_key_approved(config)),
            search_text: "custom api key anthropic",
            visible: false,
        },
    ]
}

pub fn default_items() -> Vec<SettingItem> {
    let config = GlobalConfig::default();
    let settings = SettingsJson::default();
    build_items(&RowSources::from_config_and_settings(&config, &settings))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    #[test]
    fn notification_channel_display_matches_official_config_values() {
        assert_eq!(notification_channel_display("auto"), "Auto");
        assert_eq!(notification_channel_display("iterm2"), "iTerm2 (OSC 9)");
        assert_eq!(
            notification_channel_display("terminal_bell"),
            "Terminal Bell (\\a)"
        );
        assert_eq!(notification_channel_display("kitty"), "Kitty (OSC 99)");
        assert_eq!(
            notification_channel_display("notifications_disabled"),
            "Disabled"
        );

        let mut config = GlobalConfig::default();
        config.preferred_notif_channel = Some("kitty".to_string());
        let settings = SettingsJson::default();
        let row = build_items(&RowSources::from_config_and_settings(&config, &settings))
            .into_iter()
            .find(|item| item.id == "notifChannel")
            .expect("notification channel row should exist");
        assert_eq!(row.display_value(), "kitty");
        assert!(matches!(row.value, SettingValue::Enum { .. }));
    }

    #[test]
    fn default_permission_mode_options_follow_official_external_order() {
        let row = default_items()
            .into_iter()
            .find(|item| item.id == "defaultPermissionMode")
            .expect("default permission mode row should exist");
        let SettingValue::Enum { options, current } = row.value else {
            panic!("default permission mode should be an enum row");
        };
        assert_eq!(options, vec!["default", "plan", "acceptEdits", "dontAsk"]);
        assert_eq!(current, 0);
    }

    #[test]
    fn auto_updates_channel_display_tracks_official_disabled_value() {
        // `auto_updates_are_disabled` consults machine-level env
        // kill-switches; neutralize them so the config/settings inputs
        // under test decide the outcome on every host.
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _disable_guard = EnvVarGuard::unset("DISABLE_AUTOUPDATER");
        let _claude_disable_guard = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_AUTOUPDATER");
        let _traffic_guard = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC");
        let mut config = GlobalConfig::default();
        let mut settings = SettingsJson::default();
        settings.auto_updates_channel = Some("stable".to_string());

        assert_eq!(auto_updates_channel_display(&config, &settings), "stable");

        config.auto_updates = Some(false);
        assert_eq!(auto_updates_channel_display(&config, &settings), "disabled");

        let row = build_items(&RowSources::from_config_and_settings(&config, &settings))
            .into_iter()
            .find(|item| item.id == "autoUpdatesChannel")
            .expect("auto-update channel row should exist");
        assert_eq!(row.display_value(), "disabled");
    }

    /// CC `Config.tsx:1043`: the teammate rows exist only where agent swarms
    /// are enabled (always for internal builds, by opt-in for external ones).
    /// `:1082-1084` with `teammateModelDisplayString` (`:2302-2308`): unset
    /// shows the provider's fixed Opus fallback, `null` the leader's model,
    /// a model itself.
    #[test]
    fn teammate_rows_follow_the_swarms_gate_and_cc_display_strings() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _bedrock = EnvVarGuard::unset("CLAUDE_CODE_USE_BEDROCK");
        let _vertex = EnvVarGuard::unset("CLAUDE_CODE_USE_VERTEX");
        let _foundry = EnvVarGuard::unset("CLAUDE_CODE_USE_FOUNDRY");
        let settings = SettingsJson::default();
        let row = |config: &GlobalConfig, id: &str| {
            build_items(&RowSources::from_config_and_settings(config, &settings))
                .into_iter()
                .find(|item| item.id == id)
                .expect("the row exists")
        };
        let mut config = GlobalConfig::default();

        {
            let _swarms = EnvVarGuard::unset("CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS");
            let enabled = crate::utils::agent_swarms_enabled::is_agent_swarms_enabled_for(
                crate::utils::build_profile::build_audience(),
                false,
                true,
            );
            assert_eq!(row(&config, "teammateMode").visible, enabled);
            assert_eq!(row(&config, "teammateDefaultModel").visible, enabled);
        }

        let _swarms = EnvVarGuard::set("CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS", "1");
        assert!(row(&config, "teammateMode").visible);
        let model_row = row(&config, "teammateDefaultModel");
        assert!(model_row.visible);
        assert_eq!(model_row.display_value(), "claude-opus-4-6");
        config.teammate_default_model = Some(None);
        assert_eq!(
            row(&config, "teammateDefaultModel").display_value(),
            "Default (leader's model)"
        );
        config.teammate_default_model = Some(Some("claude-sonnet-4-6".to_string()));
        assert_eq!(
            row(&config, "teammateDefaultModel").display_value(),
            "claude-sonnet-4-6"
        );
    }

    #[test]
    fn streaming_text_display_row_reads_the_setting_and_defaults_to_character() {
        let config = GlobalConfig::default();
        let mut settings = SettingsJson::default();
        let row = |settings: &SettingsJson| {
            build_items(&RowSources::from_config_and_settings(&config, settings))
                .into_iter()
                .find(|item| item.id == "streamingTextDisplay")
                .expect("streaming text row should exist")
        };
        assert_eq!(row(&settings).display_value(), "character");
        settings.streaming_text_display = Some("line".to_string());
        assert_eq!(row(&settings).display_value(), "line");
        // Unknown values fall back to the default rather than hiding the row.
        settings.streaming_text_display = Some("words".to_string());
        assert_eq!(row(&settings).display_value(), "character");
        // Enter cycles through both modes.
        let mut item = row(&settings);
        item.toggle();
        assert_eq!(item.display_value(), "line");
        item.toggle();
        assert_eq!(item.display_value(), "character");
    }
}
