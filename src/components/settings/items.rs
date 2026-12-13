use std::borrow::Cow;

use crate::utils::config::GlobalConfig;
use crate::utils::feature_flags::{FeatureFlag, feature_enabled};
use crate::utils::settings::types::SettingsJson;
use crate::utils::theme;

#[derive(Debug, Clone)]
pub enum SettingValue {
    Bool(bool),
    /// CC's `type: 'enum'` row: its raw `value` and the `options` a toggle
    /// cycles through. The value is kept as is, so one outside the options
    /// still shows, and the next is `options[0]` (`Config.tsx:1673-1678`,
    /// `indexOf` giving -1).
    Enum {
        options: Vec<String>,
        value: String,
    },
    Display(String),
}

/// Maps to: CC `Config.tsx:131-139` `SettingBase`: a string label, or a
/// rendered label (`React.ReactNode`) carrying the `searchText` the search
/// matches in its place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingLabel {
    Text(Cow<'static, str>),
    /// The rendered label as `(text, bold)` segments.
    Node {
        segments: Vec<(String, bool)>,
        search_text: &'static str,
    },
}

impl SettingLabel {
    /// CC `:1254-1255`: `'searchText' in setting ? setting.searchText :
    /// setting.label`.
    pub fn searchable_text(&self) -> &str {
        match self {
            Self::Text(text) => text,
            Self::Node { search_text, .. } => search_text,
        }
    }

    /// The label's text as rendered, segments joined.
    pub fn plain_text(&self) -> String {
        match self {
            Self::Text(text) => text.to_string(),
            Self::Node { segments, .. } => segments.iter().map(|(text, _)| text.as_str()).collect(),
        }
    }
}

impl From<&'static str> for SettingLabel {
    fn from(text: &'static str) -> Self {
        Self::Text(Cow::Borrowed(text))
    }
}

impl From<String> for SettingLabel {
    fn from(text: String) -> Self {
        Self::Text(Cow::Owned(text))
    }
}

#[derive(Debug, Clone)]
pub struct SettingItem {
    pub id: &'static str,
    pub label: SettingLabel,
    pub value: SettingValue,
    pub visible: bool,
}

impl SettingItem {
    pub fn display_value(&self) -> String {
        match &self.value {
            SettingValue::Bool(v) => v.to_string(),
            SettingValue::Enum { value, .. } => value.clone(),
            SettingValue::Display(s) => s.clone(),
        }
    }

    pub fn is_managed(&self) -> bool {
        matches!(self.value, SettingValue::Display(_))
    }

    /// The value a toggle sets: the boolean flipped, or CC's
    /// `options[(options.indexOf(value) + 1) % options.length]`.
    pub fn toggle(&mut self) {
        match &mut self.value {
            SettingValue::Bool(v) => *v = !*v,
            SettingValue::Enum { options, value } => {
                if !options.is_empty() {
                    let next = options
                        .iter()
                        .position(|option| option == value)
                        .map_or(0, |index| (index + 1) % options.len());
                    *value = options[next].clone();
                }
            }
            SettingValue::Display(_) => {}
        }
    }
}

fn enum_value(options: &[&str], value: impl Into<String>) -> SettingValue {
    SettingValue::Enum {
        options: options.iter().map(|option| option.to_string()).collect(),
        value: value.into(),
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
    let Some(key) = custom_api_key() else {
        return false;
    };
    let normalized = crate::utils::auth_portable::normalize_api_key_for_config(&key);
    config
        .custom_api_key_responses
        .as_ref()
        .and_then(|responses| responses.approved.as_ref())
        .is_some_and(|approved| approved.contains(&normalized))
}

/// CC `:1166` `process.env.ANTHROPIC_API_KEY && !isRunningOnHomespace()`:
/// the key the apiKey row is about, when the row shows.
fn custom_api_key() -> Option<String> {
    use crate::utils::process_env::JsTruthy as _;
    let key = crate::utils::process_env::var("ANTHROPIC_API_KEY").truthy()?;
    (!crate::utils::env_utils::is_running_on_homespace()).then_some(key)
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

/// Maps to: CC `Config.tsx:2320-2355` `NotifChannelLabel`: the label for a
/// stored channel, matched exactly, and the part CC renders `dimColor`; any
/// other value shows as it is.
pub fn notif_channel_label(value: &str) -> (String, Option<&'static str>) {
    match value {
        "auto" => ("Auto".to_string(), None),
        "iterm2" => ("iTerm2 ".to_string(), Some("(OSC 9)")),
        "terminal_bell" => ("Terminal Bell ".to_string(), Some("(\\a)")),
        "kitty" => ("Kitty ".to_string(), Some("(OSC 99)")),
        "ghostty" => ("Ghostty ".to_string(), Some("(OSC 777)")),
        "iterm2_with_bell" => ("iTerm2 w/ Bell".to_string(), None),
        "notifications_disabled" => ("Disabled".to_string(), None),
        other => (other.to_string(), None),
    }
}

/// Maps to: CC `Config.tsx:215-217` `showAutoInDefaultModePicker`.
pub fn show_auto_in_default_mode_picker() -> bool {
    use crate::utils::permissions::permission_setup::{
        AutoModeEnabledState, get_auto_mode_enabled_state, has_auto_mode_opt_in_any_source,
    };
    feature_enabled(FeatureFlag::TranscriptClassifier)
        && (has_auto_mode_opt_in_any_source()
            || get_auto_mode_enabled_state() == AutoModeEnabledState::Enabled)
}

/// Maps to: CC `Config.tsx:594-611`, the defaultPermissionMode options:
/// `default` and `plan` first, then the rest of the mode set in its order,
/// never `bypassPermissions`, and `auto` only where the picker shows it.
pub fn default_permission_mode_options(
    transcript_classifier: bool,
    show_auto_in_default_mode_picker: bool,
) -> Vec<String> {
    const PRIORITY_ORDER: [&str; 2] = ["default", "plan"];
    let all_modes = if transcript_classifier {
        crate::types::permissions::PERMISSION_MODES
    } else {
        crate::types::permissions::EXTERNAL_PERMISSION_MODES
    };
    let mut excluded = vec!["bypassPermissions"];
    if transcript_classifier && !show_auto_in_default_mode_picker {
        excluded.push("auto");
    }
    PRIORITY_ORDER
        .iter()
        .chain(
            all_modes
                .iter()
                .filter(|mode| !PRIORITY_ORDER.contains(mode) && !excluded.contains(mode)),
        )
        .map(|mode| mode.to_string())
        .collect()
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
    /// `isConnectedToIde` (`:295-297`), from the command context's MCP
    /// clients.
    pub is_connected_to_ide: bool,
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
            is_connected_to_ide: false,
        }
    }
}

/// Maps to: CC `Config.tsx:356-1245` `settingsItems`. CC builds the gated
/// rows inside `cond ? [...] : []` spreads; here every row exists with its
/// `visible` set to that condition, and a hidden row whose value or label
/// reads beyond the sources (a fallback model, the project config, the
/// environment) skips computing it, as CC never runs that branch.
pub fn build_items(sources: &RowSources<'_>) -> Vec<SettingItem> {
    let config = sources.config;
    let settings = sources.settings;
    let agent_swarms_enabled = crate::utils::agent_swarms_enabled::is_agent_swarms_enabled();
    let transcript_classifier = feature_enabled(FeatureFlag::TranscriptClassifier);
    let show_auto_in_default_mode_picker = show_auto_in_default_mode_picker();
    // CC `:766`, `:791`.
    let kairos_push_notifications = feature_enabled(FeatureFlag::Kairos)
        || feature_enabled(FeatureFlag::KairosPushNotification);
    // CC `:223-228` `showDefaultViewPicker`.
    let show_default_view_picker = (feature_enabled(FeatureFlag::Kairos)
        || feature_enabled(FeatureFlag::KairosBrief))
        && crate::tools::brief_tool::is_brief_entitled();
    let is_supported_terminal = crate::utils::ide::is_supported_terminal();
    let api_key = custom_api_key();
    vec![
        SettingItem {
            id: "autoCompactEnabled",
            label: "Auto-compact".into(),
            value: SettingValue::Bool(config.auto_compact_enabled.unwrap_or(true)),
            visible: true,
        },
        SettingItem {
            id: "spinnerTipsEnabled",
            label: "Show tips".into(),
            value: SettingValue::Bool(settings.spinner_tips_enabled.unwrap_or(true)),
            visible: true,
        },
        SettingItem {
            id: "prefersReducedMotion",
            label: "Reduce motion".into(),
            value: SettingValue::Bool(settings.prefers_reduced_motion.unwrap_or(false)),
            visible: true,
        },
        // @cometix offset: not an official setting. CC previews only completed
        // lines while streaming; Cometix also offers character streaming.
        // Reduce motion hides the preview regardless (CC REPL.tsx:1987). An
        // unknown stored value shows as the default rather than as itself.
        SettingItem {
            id: "streamingTextDisplay",
            label: "Streaming text".into(),
            value: {
                let options = ["character", "line"];
                let mode = settings
                    .streaming_text_display
                    .as_deref()
                    .filter(|mode| options.contains(mode))
                    .unwrap_or("character");
                enum_value(&options, mode)
            },
            visible: true,
        },
        SettingItem {
            id: "thinkingEnabled",
            label: "Thinking mode".into(),
            // CC `:416` `thinkingEnabled ?? true`, from AppState.
            value: SettingValue::Bool(sources.thinking_enabled.unwrap_or(true)),
            visible: true,
        },
        SettingItem {
            id: "fastMode",
            // CC `:431`.
            label: format!(
                "Fast mode ({} only)",
                crate::utils::fast_mode::FAST_MODE_MODEL_DISPLAY
            )
            .into(),
            // CC `:432` `!!isFastMode`, from AppState.
            value: SettingValue::Bool(sources.fast_mode),
            // CC `:427`: the row exists only where fast mode is enabled and
            // available (not on Bedrock/Vertex/Foundry or when an org turns
            // it off); toggling it rewrites the main-loop model.
            visible: crate::utils::fast_mode::is_fast_mode_enabled()
                && crate::utils::fast_mode::is_fast_mode_available(),
        },
        SettingItem {
            id: "promptSuggestionEnabled",
            label: "Prompt suggestions".into(),
            // CC `:467`, from AppState.
            value: SettingValue::Bool(sources.prompt_suggestion_enabled),
            // CC `:462` `getFeatureValue_CACHED_MAY_BE_STALE('tengu_chomp_inflection', false)`.
            visible: feature_enabled(FeatureFlag::PromptSuggestion),
        },
        SettingItem {
            id: "speculationEnabled",
            label: "Speculative execution".into(),
            // CC `:487` `globalConfig.speculationEnabled ?? true`.
            value: SettingValue::Bool(config.speculation_enabled.unwrap_or(true)),
            // CC `:482` `"external" === 'ant'`, the build's USER_TYPE.
            visible: crate::utils::build_profile::has_internal_capability(
                crate::utils::build_profile::InternalCapability::Speculation,
            ),
        },
        SettingItem {
            id: "fileCheckpointingEnabled",
            label: "Rewind code (checkpoints)".into(),
            value: SettingValue::Bool(config.file_checkpointing_enabled.unwrap_or(true)),
            // CC `:299-301`, `:508`.
            visible: !crate::utils::env_utils::is_env_truthy(
                crate::utils::process_env::var("CLAUDE_CODE_DISABLE_FILE_CHECKPOINTING").as_deref(),
            ),
        },
        SettingItem {
            id: "verbose",
            label: "Verbose output".into(),
            // CC `:534` `verbose`, from AppState.
            value: SettingValue::Bool(sources.verbose),
            visible: true,
        },
        SettingItem {
            id: "expandThinking",
            label: "Expand thinking blocks".into(),
            value: SettingValue::Bool(config.expand_thinking.unwrap_or(true)),
            visible: true,
        },
        SettingItem {
            id: "expandCollapsedReadSearch",
            label: "Expand read/search groups".into(),
            value: SettingValue::Bool(config.expand_collapsed_read_search.unwrap_or(true)),
            visible: true,
        },
        SettingItem {
            id: "terminalProgressBarEnabled",
            label: "Terminal progress bar".into(),
            // CC default `terminalProgressBarEnabled: true` (`config.ts:616`).
            value: SettingValue::Bool(config.terminal_progress_bar_enabled.unwrap_or(true)),
            visible: true,
        },
        SettingItem {
            id: "showStatusInTerminalTab",
            label: "Show status in terminal tab".into(),
            // CC `:559` `?? false`.
            value: SettingValue::Bool(config.show_status_in_terminal_tab.unwrap_or(false)),
            // CC `:554` `getFeatureValue_CACHED_MAY_BE_STALE('tengu_terminal_sidebar', false)`.
            visible: feature_enabled(FeatureFlag::TerminalSidebar),
        },
        SettingItem {
            id: "showTurnDuration",
            label: "Show turn duration".into(),
            // CC default `showTurnDuration: true` (`config.ts:595`).
            value: SettingValue::Bool(config.show_turn_duration.unwrap_or(true)),
            visible: true,
        },
        SettingItem {
            id: "defaultPermissionMode",
            label: "Default permission mode".into(),
            // CC `:593` `settingsData?.permissions?.defaultMode || 'default'`.
            value: SettingValue::Enum {
                options: default_permission_mode_options(
                    transcript_classifier,
                    show_auto_in_default_mode_picker,
                ),
                value: settings
                    .permissions
                    .as_ref()
                    .and_then(|permissions| permissions.default_mode.as_deref())
                    .filter(|mode| !mode.is_empty())
                    .unwrap_or("default")
                    .to_string(),
            },
            visible: true,
        },
        SettingItem {
            id: "useAutoModeDuringPlan",
            label: "Use auto mode during plan".into(),
            // CC `:657-659` `?? true`.
            value: SettingValue::Bool(settings.use_auto_mode_during_plan.unwrap_or(true)),
            // CC `:652`.
            visible: transcript_classifier && show_auto_in_default_mode_picker,
        },
        SettingItem {
            id: "respectGitignore",
            label: "Respect .gitignore in file picker".into(),
            // CC `:688` `globalConfig.respectGitignore` — the global config,
            // not the settings key the file picker also consults.
            value: SettingValue::Bool(config.respect_gitignore.unwrap_or(true)),
            visible: true,
        },
        SettingItem {
            id: "copyFullResponse",
            // CC `:700`.
            label: "Always copy full response (skip /copy picker)".into(),
            value: SettingValue::Bool(config.copy_full_response.unwrap_or(false)),
            visible: true,
        },
        SettingItem {
            id: "copyOnSelect",
            label: "Copy on select".into(),
            // CC `:722` `?? true`.
            value: SettingValue::Bool(config.copy_on_select.unwrap_or(true)),
            // CC `:717`.
            visible: crate::utils::fullscreen::is_fullscreen_env_enabled(),
        },
        SettingItem {
            id: "autoUpdatesChannel",
            label: "Auto-update channel".into(),
            value: SettingValue::Display(auto_updates_channel_display(config, settings)),
            visible: true,
        },
        SettingItem {
            id: "theme",
            label: "Theme".into(),
            value: SettingValue::Display(
                theme::theme_display_label(config.theme.as_deref()).to_string(),
            ),
            visible: true,
        },
        SettingItem {
            id: "notifChannel",
            // CC `:765-768`.
            label: if kairos_push_notifications {
                "Local notifications"
            } else {
                "Notifications"
            }
            .into(),
            value: enum_value(
                &[
                    "auto",
                    "iterm2",
                    "terminal_bell",
                    "iterm2_with_bell",
                    "kitty",
                    "ghostty",
                    "notifications_disabled",
                ],
                config.preferred_notif_channel.as_deref().unwrap_or("auto"),
            ),
            visible: true,
        },
        SettingItem {
            id: "taskCompleteNotifEnabled",
            label: "Push when idle".into(),
            // CC `:796` `?? false`.
            value: SettingValue::Bool(config.task_complete_notif_enabled.unwrap_or(false)),
            // CC `:791`.
            visible: kairos_push_notifications,
        },
        SettingItem {
            id: "inputNeededNotifEnabled",
            label: "Push when input needed".into(),
            // CC `:812` `?? false`.
            value: SettingValue::Bool(config.input_needed_notif_enabled.unwrap_or(false)),
            visible: kairos_push_notifications,
        },
        SettingItem {
            id: "agentPushNotifEnabled",
            label: "Push when Claude decides".into(),
            // CC `:828` `?? false`.
            value: SettingValue::Bool(config.agent_push_notif_enabled.unwrap_or(false)),
            visible: kairos_push_notifications,
        },
        SettingItem {
            id: "outputStyle",
            label: "Output style".into(),
            // CC `:846` `currentOutputStyle`, seeded from `settingsData?.outputStyle
            // || DEFAULT_OUTPUT_STYLE_NAME` (`:186-188`), shown as is.
            value: SettingValue::Display(sources.output_style.to_string()),
            visible: true,
        },
        SettingItem {
            id: "defaultView",
            label: "What you see by default".into(),
            // CC `:858-862`: unset shows as 'default', one of the options.
            value: enum_value(
                &["transcript", "chat", "default"],
                settings.default_view.as_deref().unwrap_or("default"),
            ),
            // CC `:850`.
            visible: show_default_view_picker,
        },
        SettingItem {
            id: "language",
            label: "Language".into(),
            // CC `:893` `currentLanguage ?? 'Default (English)'`.
            value: SettingValue::Display(
                sources.language.unwrap_or("Default (English)").to_string(),
            ),
            visible: true,
        },
        SettingItem {
            id: "editorMode",
            label: "Editor mode".into(),
            // CC `:901-904`: 'emacs' shows as 'normal', otherwise
            // `globalConfig.editorMode || 'normal'`.
            value: enum_value(
                &["normal", "vim"],
                match config.editor_mode.as_deref() {
                    Some("emacs") => "normal",
                    Some(mode) if !mode.is_empty() => mode,
                    _ => "normal",
                },
            ),
            visible: true,
        },
        SettingItem {
            id: "prStatusFooterEnabled",
            label: "Show PR status footer".into(),
            value: SettingValue::Bool(config.pr_status_footer_enabled.unwrap_or(true)),
            visible: true,
        },
        SettingItem {
            id: "model",
            label: "Model".into(),
            // CC `:949` `mainLoopModel === null ? 'Default (recommended)' :
            // mainLoopModel`, from AppState.
            value: SettingValue::Display(
                sources
                    .main_loop_model
                    .unwrap_or("Default (recommended)")
                    .to_string(),
            ),
            visible: true,
        },
        SettingItem {
            id: "diffTool",
            label: "Diff tool".into(),
            // CC `:958-959` `globalConfig.diffTool ?? 'auto'` over
            // `['terminal', 'auto']`, the order a toggle cycles through.
            value: enum_value(
                &["terminal", "auto"],
                config.diff_tool.as_deref().unwrap_or("auto"),
            ),
            // CC `:953`.
            visible: sources.is_connected_to_ide,
        },
        SettingItem {
            id: "autoConnectIde",
            label: "Auto-connect to IDE (external terminal)".into(),
            value: SettingValue::Bool(config.auto_connect_ide.unwrap_or(false)),
            // CC `:980`.
            visible: !is_supported_terminal,
        },
        SettingItem {
            id: "autoInstallIdeExtension",
            label: "Auto-install IDE extension".into(),
            value: SettingValue::Bool(config.auto_install_ide_extension.unwrap_or(true)),
            // CC `:1000`.
            visible: is_supported_terminal,
        },
        SettingItem {
            id: "claudeInChromeDefaultEnabled",
            label: "Claude in Chrome enabled by default".into(),
            // CC `:1026` `?? true`.
            value: SettingValue::Bool(config.claude_in_chrome_default_enabled.unwrap_or(true)),
            visible: true,
        },
        SettingItem {
            id: "teammateMode",
            // CC `:1044-1048`: a CLI `--teammate-mode` names itself in the label.
            label: match agent_swarms_enabled
                .then(crate::utils::swarm::backends::teammate_mode_snapshot::get_cli_teammate_mode_override)
                .flatten()
            {
                Some(cli_override) => {
                    format!("Teammate mode [overridden: {}]", cli_override.as_str()).into()
                }
                None => "Teammate mode".into(),
            },
            // CC `:1053-1054` `globalConfig.teammateMode ?? 'auto'`.
            value: enum_value(
                &["auto", "tmux", "in-process"],
                config.teammate_mode.as_deref().unwrap_or("auto"),
            ),
            // CC `:1043`.
            visible: agent_swarms_enabled,
        },
        SettingItem {
            id: "teammateDefaultModel",
            label: "Default teammate model".into(),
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
            // CC `:1043`.
            visible: agent_swarms_enabled,
        },
        SettingItem {
            id: "remoteControlAtStartup",
            label: "Enable Remote Control for all sessions".into(),
            // CC `:1097-1101`: unset shows as 'default', over
            // `['true', 'false', 'default']`.
            value: enum_value(
                &["true", "false", "default"],
                match config.remote_control_at_startup {
                    None => "default",
                    Some(true) => "true",
                    Some(false) => "false",
                },
            ),
            // CC `:1092`.
            visible: feature_enabled(FeatureFlag::BridgeMode)
                && crate::bridge::bridge_enabled::is_bridge_enabled(),
        },
        SettingItem {
            id: "showExternalIncludesDialog",
            label: "External CLAUDE.md includes".into(),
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
            // CC `:1146`.
            visible: sources.has_external_claude_md_includes,
        },
        SettingItem {
            id: "apiKey",
            // CC `:1170-1178`: the normalized key in bold, found by its
            // `searchText`.
            label: match &api_key {
                Some(key) => SettingLabel::Node {
                    segments: vec![
                        ("Use custom API key: ".to_string(), false),
                        (crate::utils::auth_portable::normalize_api_key_for_config(key), true),
                    ],
                    search_text: "Use custom API key",
                },
                None => "Use custom API key".into(),
            },
            // CC `:1179-1184`: whether the normalized ANTHROPIC_API_KEY is in
            // `customApiKeyResponses.approved`.
            value: SettingValue::Bool(api_key.is_some() && custom_api_key_approved(config)),
            // CC `:1166`.
            visible: api_key.is_some(),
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
    use crate::utils::build_profile::BuildAudience;
    use crate::utils::test_env::{
        AudienceOverrideGuard, EnvVarGuard, TEST_ENV_LOCK, audience_tests,
    };

    /// CC `Config.tsx:2320-2355`: exact matches, the dimmed part apart, and
    /// any other value as it is (no trimming, no alternative spellings).
    #[test]
    fn notif_channel_label_matches_cc_exactly() {
        assert_eq!(notif_channel_label("auto"), ("Auto".to_string(), None));
        assert_eq!(
            notif_channel_label("iterm2"),
            ("iTerm2 ".to_string(), Some("(OSC 9)"))
        );
        assert_eq!(
            notif_channel_label("terminal_bell"),
            ("Terminal Bell ".to_string(), Some("(\\a)"))
        );
        assert_eq!(
            notif_channel_label("kitty"),
            ("Kitty ".to_string(), Some("(OSC 99)"))
        );
        assert_eq!(
            notif_channel_label("ghostty"),
            ("Ghostty ".to_string(), Some("(OSC 777)"))
        );
        assert_eq!(
            notif_channel_label("iterm2_with_bell"),
            ("iTerm2 w/ Bell".to_string(), None)
        );
        assert_eq!(
            notif_channel_label("notifications_disabled"),
            ("Disabled".to_string(), None)
        );
        for raw in ["iTerm2", "Kitty", "", " auto"] {
            assert_eq!(notif_channel_label(raw), (raw.to_string(), None), "{raw:?}");
        }

        let mut config = GlobalConfig::default();
        config.preferred_notif_channel = Some("kitty".to_string());
        let settings = SettingsJson::default();
        let row = build_items(&RowSources::from_config_and_settings(&config, &settings))
            .into_iter()
            .find(|item| item.id == "notifChannel")
            .expect("notification channel row should exist");
        assert_eq!(row.display_value(), "kitty");
        assert!(matches!(row.value, SettingValue::Enum { .. }));
        // CC `:765-768`: "Local notifications" only under KAIROS or
        // KAIROS_PUSH_NOTIFICATION, both off in this build.
        assert_eq!(row.label.plain_text(), "Notifications");
    }

    /// CC `Config.tsx:594-611`.
    #[test]
    fn default_permission_mode_options_follow_cc_order_and_gates() {
        assert_eq!(
            default_permission_mode_options(false, false),
            vec!["default", "plan", "acceptEdits", "dontAsk"]
        );
        assert_eq!(
            default_permission_mode_options(true, false),
            vec!["default", "plan", "acceptEdits", "dontAsk"]
        );
        assert_eq!(
            default_permission_mode_options(true, true),
            vec!["default", "plan", "acceptEdits", "dontAsk", "auto"]
        );
        let row = default_items()
            .into_iter()
            .find(|item| item.id == "defaultPermissionMode")
            .expect("default permission mode row should exist");
        assert_eq!(row.display_value(), "default");
    }

    audience_tests!(#[test] fn gated_rows_follow_their_cc_predicates);

    /// CC `:462`, `:482`, `:554`, `:717`, `:791`, `:850`, `:1000`, `:1092`:
    /// each gated row follows its own predicate, pinned both ways where the
    /// environment can pin it.
    fn gated_rows_follow_their_cc_predicates(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        // A set TMUX would have the fullscreen check probe tmux.
        let _tmux = EnvVarGuard::unset("TMUX");
        let _brief = EnvVarGuard::unset("CLAUDE_CODE_BRIEF");
        let visible = |id: &str| {
            default_items()
                .into_iter()
                .find(|row| row.id == id)
                .expect("the row exists")
                .visible
        };
        // Frozen GrowthBook gates, KAIROS and KAIROS_PUSH_NOTIFICATION off,
        // no Remote Control entitlement.
        for id in [
            "promptSuggestionEnabled",
            "showStatusInTerminalTab",
            "taskCompleteNotifEnabled",
            "inputNeededNotifEnabled",
            "agentPushNotifEnabled",
            "remoteControlAtStartup",
        ] {
            assert!(!visible(id), "{id}");
        }
        assert_eq!(
            visible("speculationEnabled"),
            crate::utils::build_profile::build_audience().is_internal()
        );
        {
            let _flicker = EnvVarGuard::set("CLAUDE_CODE_NO_FLICKER", "1");
            assert!(visible("copyOnSelect"));
        }
        {
            let _flicker = EnvVarGuard::set("CLAUDE_CODE_NO_FLICKER", "0");
            assert!(!visible("copyOnSelect"));
        }
        // KAIROS_BRIEF is on in this build's table, so entitlement decides.
        assert!(!visible("defaultView"));
        {
            let _brief = EnvVarGuard::set("CLAUDE_CODE_BRIEF", "1");
            assert!(visible("defaultView"));
        }
        {
            let _forced = EnvVarGuard::set("FORCE_CODE_TERMINAL", "1");
            assert!(visible("autoInstallIdeExtension"));
            assert!(!visible("autoConnectIde"));
        }
    }

    /// CC `:431`.
    #[test]
    fn fast_mode_and_copy_full_response_labels_match_cc() {
        let rows = default_items();
        let label = |id: &str| {
            rows.iter()
                .find(|row| row.id == id)
                .expect("the row exists")
                .label
                .plain_text()
        };
        assert_eq!(label("fastMode"), "Fast mode (Opus 4.6 only)");
        // CC `:700`.
        assert_eq!(
            label("copyFullResponse"),
            "Always copy full response (skip /copy picker)"
        );
    }

    /// CC's `||` fallbacks treat an empty string as unset: `:593`
    /// `defaultMode || 'default'`, `:901-904` `editorMode || 'normal'`.
    #[test]
    fn empty_strings_fall_back_as_cc_does() {
        let mut config = GlobalConfig::default();
        config.editor_mode = Some(String::new());
        let mut settings = SettingsJson::default();
        settings.permissions = Some(crate::utils::settings::types::PermissionsSettings {
            default_mode: Some(String::new()),
            ..Default::default()
        });
        let rows = build_items(&RowSources::from_config_and_settings(&config, &settings));
        let value = |id: &str| {
            rows.iter()
                .find(|row| row.id == id)
                .expect("the row exists")
                .display_value()
        };
        assert_eq!(value("editorMode"), "normal");
        assert_eq!(value("defaultPermissionMode"), "default");
    }

    /// CC `:593` reads `permissions.defaultMode` alone and shows it as is,
    /// even outside the options; a toggle from there goes to `options[0]`
    /// (`:1676-1678`, `indexOf` -1).
    #[test]
    fn enum_rows_keep_a_value_outside_their_options_and_toggle_to_the_first() {
        let config = GlobalConfig::default();
        let mut settings = SettingsJson::default();
        settings.default_permission_mode = Some("plan".to_string());
        let row = |settings: &SettingsJson| {
            build_items(&RowSources::from_config_and_settings(&config, settings))
                .into_iter()
                .find(|item| item.id == "defaultPermissionMode")
                .expect("the row exists")
        };
        assert_eq!(
            row(&settings).display_value(),
            "default",
            "the top-level defaultPermissionMode key is not CC's source"
        );

        settings.permissions = Some(crate::utils::settings::types::PermissionsSettings {
            default_mode: Some("bypassPermissions".to_string()),
            ..Default::default()
        });
        let mut item = row(&settings);
        assert_eq!(item.display_value(), "bypassPermissions");
        item.toggle();
        assert_eq!(item.display_value(), "default");
        item.toggle();
        assert_eq!(item.display_value(), "plan");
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

    audience_tests!(#[test] fn teammate_rows_follow_the_swarms_gate_and_cc_display_strings);

    /// CC `Config.tsx:1043`: the teammate rows exist only where agent swarms
    /// are enabled (always for internal builds, by opt-in for external ones).
    /// `:1082-1084` with `teammateModelDisplayString` (`:2302-2308`): unset
    /// shows the provider's fixed Opus fallback, `null` the leader's model,
    /// a model itself. `:1044-1048`: a CLI override names itself in the
    /// mode row's label.
    fn teammate_rows_follow_the_swarms_gate_and_cc_display_strings(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        use crate::utils::swarm::backends::teammate_mode_snapshot::{
            TeammateMode, get_cli_teammate_mode_override, set_cli_teammate_mode_override,
        };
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
        assert_eq!(get_cli_teammate_mode_override(), None);
        assert_eq!(
            row(&config, "teammateMode").label.plain_text(),
            "Teammate mode"
        );
        set_cli_teammate_mode_override(TeammateMode::Tmux);
        assert_eq!(
            row(&config, "teammateMode").label.plain_text(),
            "Teammate mode [overridden: tmux]"
        );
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

    audience_tests!(#[test] fn api_key_row_shows_with_the_key_and_names_it);

    /// CC `:1166-1178`: the apiKey row shows only with `ANTHROPIC_API_KEY`
    /// set off homespace, its label naming the normalized key in bold and
    /// its search going by `searchText`.
    fn api_key_row_shows_with_the_key_and_names_it(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _homespace = EnvVarGuard::unset("COO_RUNNING_ON_HOMESPACE");
        let config = GlobalConfig::default();
        let settings = SettingsJson::default();
        let row = || {
            build_items(&RowSources::from_config_and_settings(&config, &settings))
                .into_iter()
                .find(|item| item.id == "apiKey")
                .expect("the row exists")
        };

        {
            let _key = EnvVarGuard::unset("ANTHROPIC_API_KEY");
            assert!(!row().visible);
        }
        let key = "sk-ant-api03-0123456789abcdefghijklmnopqrstuvwxyz";
        let _key = EnvVarGuard::set("ANTHROPIC_API_KEY", key);
        {
            // `isRunningOnHomespace` holds only in internal builds.
            let _homespace = EnvVarGuard::set("COO_RUNNING_ON_HOMESPACE", "1");
            assert_eq!(
                row().visible,
                !crate::utils::build_profile::build_audience().is_internal()
            );
        }
        let item = row();
        assert!(item.visible);
        let normalized = crate::utils::auth_portable::normalize_api_key_for_config(key);
        assert_eq!(
            item.label,
            SettingLabel::Node {
                segments: vec![
                    ("Use custom API key: ".to_string(), false),
                    (normalized, true),
                ],
                search_text: "Use custom API key",
            }
        );
        assert_eq!(item.label.searchable_text(), "Use custom API key");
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
