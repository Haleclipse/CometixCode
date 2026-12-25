//! Hook settings display and grouping helpers.
//! Maps to: CC `utils/hooks/hooksSettings.ts`.
//!
//! The official module is used by hook configuration UI to enumerate hooks by
//! source, compare persisted hooks, and render source labels. Cometix keeps the
//! same responsibility boundary in utils/hooks because hooks settings are loaded
//! from settings/session-hook stores rather than component state.

use crate::services::hooks::{HOOK_EVENTS, HookCommand, HookEvent};
use crate::utils::settings;
use crate::utils::settings::SettingsJson;
use crate::utils::settings::constants::SettingSource;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Maps to: CC `DEFAULT_HOOK_SHELL` imported by `hooksSettings.ts`.
pub const DEFAULT_HOOK_SHELL: &str = "bash";

/// Maps to: CC `HookSource`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HookSource {
    UserSettings,
    ProjectSettings,
    LocalSettings,
    PolicySettings,
    PluginHook,
    SessionHook,
    BuiltinHook,
}

impl HookSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UserSettings => "userSettings",
            Self::ProjectSettings => "projectSettings",
            Self::LocalSettings => "localSettings",
            Self::PolicySettings => "policySettings",
            Self::PluginHook => "pluginHook",
            Self::SessionHook => "sessionHook",
            Self::BuiltinHook => "builtinHook",
        }
    }
}

/// Maps to: CC `IndividualHookConfig`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndividualHookConfig {
    pub event: HookEvent,
    pub config: HookCommand,
    pub matcher: Option<String>,
    pub source: HookSource,
    pub plugin_name: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct DisplayHookMatcher {
    matcher: Option<String>,
    hooks: Vec<HookCommand>,
}

type DisplayHooksConfig = HashMap<String, Vec<DisplayHookMatcher>>;

fn editable_hook_sources() -> [(SettingSource, HookSource); 3] {
    [
        (SettingSource::User, HookSource::UserSettings),
        (SettingSource::Project, HookSource::ProjectSettings),
        (SettingSource::Local, HookSource::LocalSettings),
    ]
}

fn event_from_settings_key(key: &str) -> Option<HookEvent> {
    HOOK_EVENTS
        .iter()
        .copied()
        .find(|event| event.as_str() == key)
}

fn hooks_config_from_settings(settings: &SettingsJson) -> DisplayHooksConfig {
    settings
        .hooks
        .as_ref()
        .and_then(|hooks| serde_json::from_value::<DisplayHooksConfig>(hooks.clone()).ok())
        .unwrap_or_default()
}

fn push_hooks_from_config(
    hooks: &mut Vec<IndividualHookConfig>,
    source: HookSource,
    config: DisplayHooksConfig,
) {
    for (event, matchers) in config {
        let Some(event) = event_from_settings_key(&event) else {
            continue;
        };
        for DisplayHookMatcher {
            matcher,
            hooks: hook_commands,
        } in matchers
        {
            for hook_command in hook_commands {
                hooks.push(IndividualHookConfig {
                    event,
                    config: hook_command,
                    matcher: matcher.clone(),
                    source,
                    plugin_name: None,
                });
            }
        }
    }
}

fn resolved_source_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    }
}

/// Maps to: CC `isHookEqual` (`hooksSettings.ts:33-66`): the same type,
/// content and `if`, and for a command the same effective shell.
pub fn is_hook_equal(a: &HookCommand, b: &HookCommand) -> bool {
    let shell = |hook: &HookCommand| match hook {
        HookCommand::Command(command) => command
            .shell
            .clone()
            .unwrap_or_else(|| DEFAULT_HOOK_SHELL.to_string()),
        _ => String::new(),
    };
    a.hook_type() == b.hook_type()
        && a.content() == b.content()
        && shell(a) == shell(b)
        && a.condition().unwrap_or("") == b.condition().unwrap_or("")
}

/// Maps to: CC `getHookDisplayText` (`hooksSettings.ts:68-90`): a truthy
/// `statusMessage`, else the command, prompt or URL.
pub fn get_hook_display_text(hook: &HookCommand) -> &str {
    hook.status_message()
        .filter(|status| !status.is_empty())
        .unwrap_or_else(|| hook.content())
}

/// Maps to: CC `getAllHooks(appState)`.
///
/// Official reads session hooks from `AppState.sessionHooks`; Cometix's current
/// `session_hooks` port is process-local, so callers pass the active session id.
pub fn get_all_hooks(session_id: &str) -> Vec<IndividualHookConfig> {
    let mut hooks = Vec::new();

    let policy_settings = settings::get_settings_for_source(SettingSource::Policy);
    let restricted_to_managed_only = policy_settings
        .as_ref()
        .is_some_and(|settings| settings.allow_managed_hooks_only == Some(true));

    if !restricted_to_managed_only {
        let mut seen_files = HashSet::<PathBuf>::new();
        for (setting_source, hook_source) in editable_hook_sources() {
            if let Some(file_path) = settings::get_settings_file_path_for_source(setting_source) {
                let resolved = resolved_source_path(&file_path);
                if !seen_files.insert(resolved) {
                    continue;
                }
            }

            let Some(source_settings) = settings::get_settings_for_source(setting_source) else {
                continue;
            };
            push_hooks_from_config(
                &mut hooks,
                hook_source,
                hooks_config_from_settings(&source_settings),
            );
        }
    }

    let session_hooks = super::session_hooks::get_session_hooks(session_id, None)
        .into_iter()
        .map(|(event, matchers)| {
            let matchers = matchers
                .into_iter()
                .map(|matcher| DisplayHookMatcher {
                    matcher: matcher.matcher,
                    hooks: matcher.hooks,
                })
                .collect();
            (event, matchers)
        })
        .collect();
    push_hooks_from_config(&mut hooks, HookSource::SessionHook, session_hooks);

    hooks
}

/// Maps to: CC `getHooksForEvent(...)`.
pub fn get_hooks_for_event(session_id: &str, event: HookEvent) -> Vec<IndividualHookConfig> {
    get_all_hooks(session_id)
        .into_iter()
        .filter(|hook| hook.event == event)
        .collect()
}

/// Maps to: CC `hookSourceDescriptionDisplayString(...)`.
pub fn hook_source_description_display_string(source: HookSource) -> &'static str {
    match source {
        HookSource::UserSettings => "User settings (~/.claude/settings.json)",
        HookSource::ProjectSettings => "Project settings (.claude/settings.json)",
        HookSource::LocalSettings => "Local settings (.claude/settings.local.json)",
        HookSource::PluginHook => "Plugin hooks (~/.claude/plugins/*/hooks/hooks.json)",
        HookSource::SessionHook => "Session hooks (in-memory, temporary)",
        HookSource::BuiltinHook => "Built-in hooks (registered internally by Claude Code)",
        HookSource::PolicySettings => "policySettings",
    }
}

/// Maps to: CC `hookSourceHeaderDisplayString(...)`.
pub fn hook_source_header_display_string(source: HookSource) -> &'static str {
    match source {
        HookSource::UserSettings => "User Settings",
        HookSource::ProjectSettings => "Project Settings",
        HookSource::LocalSettings => "Local Settings",
        HookSource::PluginHook => "Plugin Hooks",
        HookSource::SessionHook => "Session Hooks",
        HookSource::BuiltinHook => "Built-in Hooks",
        HookSource::PolicySettings => "policySettings",
    }
}

/// Maps to: CC `hookSourceInlineDisplayString(...)`.
pub fn hook_source_inline_display_string(source: HookSource) -> &'static str {
    match source {
        HookSource::UserSettings => "User",
        HookSource::ProjectSettings => "Project",
        HookSource::LocalSettings => "Local",
        HookSource::PluginHook => "Plugin",
        HookSource::SessionHook => "Session",
        HookSource::BuiltinHook => "Built-in",
        HookSource::PolicySettings => "policySettings",
    }
}

fn source_priority(source: HookSource) -> usize {
    match source {
        // Maps to CC `SOURCES = ['localSettings', 'projectSettings', 'userSettings']`.
        HookSource::LocalSettings => 0,
        HookSource::ProjectSettings => 1,
        HookSource::UserSettings => 2,
        HookSource::PluginHook | HookSource::BuiltinHook => 999,
        // Non-editable sources are not in CC `SOURCES`; keep them stable after
        // editable settings sources.
        HookSource::SessionHook | HookSource::PolicySettings => 999,
    }
}

/// Maps to: CC `sortMatchersByPriority(...)`.
pub fn sort_matchers_by_priority(
    matchers: &[String],
    hooks_by_event_and_matcher: &std::collections::HashMap<
        HookEvent,
        std::collections::HashMap<String, Vec<IndividualHookConfig>>,
    >,
    selected_event: HookEvent,
) -> Vec<String> {
    let mut sorted = matchers.to_vec();
    sorted.sort_by(|a, b| {
        let a_hooks = hooks_by_event_and_matcher
            .get(&selected_event)
            .and_then(|by_matcher| by_matcher.get(a))
            .cloned()
            .unwrap_or_default();
        let b_hooks = hooks_by_event_and_matcher
            .get(&selected_event)
            .and_then(|by_matcher| by_matcher.get(b))
            .cloned()
            .unwrap_or_default();

        let a_priority = a_hooks
            .iter()
            .map(|hook| source_priority(hook.source))
            .min()
            .unwrap_or(usize::MAX);
        let b_priority = b_hooks
            .iter()
            .map(|hook| source_priority(hook.source))
            .min()
            .unwrap_or(usize::MAX);

        a_priority.cmp(&b_priority).then_with(|| a.cmp(b))
    });
    sorted
}
