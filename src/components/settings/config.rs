//! Maps to: CC components/Settings/Config.tsx
//! Config tab — scrollable setting items list.
//! CC layout (line 2153-2230):
//!   - Label column: width=44, selected row has "❯" pointer + suggestion color
//!   - Value column: default fg, suggestion color when selected
//!   - Viewport: slice(scrollOffset, scrollOffset + maxVisible)
//!   - Scroll hints: "↑ N more above" / "↓ N more below"

use super::items::{self, SettingItem, SettingValue};
use crate::components::channel_downgrade_dialog::{ChannelDowngradeChoice, ChannelDowngradeDialog};
use crate::components::custom_select::{
    Select, SelectInputOptionMeta, SelectLayout, SelectOptionData, UseSelectInputOptions,
    UseSelectStateProps, use_select_input, use_select_state,
};
use crate::components::design_system::dialog::Dialog;
use crate::components::design_system::theme_provider::use_theme;
use crate::components::language_picker::LanguagePicker;
use crate::components::model_picker as model;
use crate::components::model_picker::{ModelEffortLevel, ModelPicker};
use crate::components::output_style_picker::OutputStylePicker;
use crate::components::theme_picker::ThemePicker;
use crate::constants::product;
use crate::hooks::use_search_input::use_search_input;
use crate::utils::theme;
use crate::utils::theme::ThemeSetting;
use iocraft::prelude::*;

const POINTER: &str = "❯";
const LABEL_WIDTH: u32 = 44;
const PLACEHOLDER: &str = "Search settings…";
/// CC `Config.tsx:2170-2174`, leading space included.
const THINKING_WARNING: &str =
    " Changing thinking mode mid-conversation will increase latency and may reduce quality.";

/// Maps to: CC `Config.tsx:1249-1257` `filteredSettingsItems`: a row matches
/// when its `id`, or its `searchText ?? label`, contains the query, both
/// lowercased. Hidden rows are the ones CC never builds.
fn item_matches_query(item: &SettingItem, query_lower: &str) -> bool {
    if !item.visible {
        return false;
    }
    query_lower.is_empty()
        || item.id.to_lowercase().contains(query_lower)
        || item
            .label
            .searchable_text()
            .to_lowercase()
            .contains(query_lower)
}

/// Maps to: CC `Config.tsx:162-170` `SubMenu`, the values of `showSubmenu`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsSubmenu {
    Theme,
    Model,
    TeammateModel,
    ExternalIncludes,
    OutputStyle,
    Language,
    EnableAutoUpdates,
    ChannelDowngrade,
}

impl SettingsSubmenu {
    fn setting_id(self) -> &'static str {
        match self {
            Self::Theme => "theme",
            Self::Model => "model",
            Self::TeammateModel => "teammateDefaultModel",
            Self::ExternalIncludes => "showExternalIncludesDialog",
            Self::OutputStyle => "outputStyle",
            Self::Language => "language",
            Self::EnableAutoUpdates | Self::ChannelDowngrade => "autoUpdatesChannel",
        }
    }
}

/// CC `Config.tsx:1604-1640`: the managed rows that open a submenu.
fn submenu_for_setting(id: &str) -> Option<SettingsSubmenu> {
    match id {
        "theme" => Some(SettingsSubmenu::Theme),
        "model" => Some(SettingsSubmenu::Model),
        "teammateDefaultModel" => Some(SettingsSubmenu::TeammateModel),
        "showExternalIncludesDialog" => Some(SettingsSubmenu::ExternalIncludes),
        "outputStyle" => Some(SettingsSubmenu::OutputStyle),
        "language" => Some(SettingsSubmenu::Language),
        _ => None,
    }
}

/// CC `Config.tsx:1865`, the TeammateModel picker's header.
const TEAMMATE_MODEL_HEADER: &str = "Default model for newly spawned teammates. The leader can override via the tool call's model parameter.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AutoUpdatesAction {
    Open(SettingsSubmenu),
    SetLatest,
}

fn auto_updates_action_for_item(item: &SettingItem) -> Option<AutoUpdatesAction> {
    if item.id != "autoUpdatesChannel" {
        return None;
    }
    let value = item.display_value();
    if value.eq_ignore_ascii_case("disabled") {
        Some(AutoUpdatesAction::Open(SettingsSubmenu::EnableAutoUpdates))
    } else if value.eq_ignore_ascii_case("latest") {
        Some(AutoUpdatesAction::Open(SettingsSubmenu::ChannelDowngrade))
    } else {
        Some(AutoUpdatesAction::SetLatest)
    }
}

fn set_theme_row_value(items: &mut [SettingItem], setting: ThemeSetting) {
    if let Some(item) = items.iter_mut().find(|item| item.id == "theme") {
        item.value = SettingValue::Display(
            theme::theme_display_label(Some(setting.setting_value())).to_string(),
        );
    }
}

/// Maps to: CC `Config.tsx:231` `changes`. A JS object keeps insertion order:
/// `{ ...prev, [key]: value }` (`:446-456`, `:643`, `:677-680`, `:881`,
/// `:1888-1891`) leaves an existing key where it was, while
/// `onChangeMainModelConfig` deletes `model` before adding it back
/// (`:328-331`), which moves it last. The summary prints each value through
/// `String(value)`, so booleans are stored as `"true"`/`"false"`.
#[derive(Debug, Clone, Default, PartialEq)]
struct ConfigChanges(Vec<(String, String)>);

impl ConfigChanges {
    fn set(&mut self, key: &str, value: impl Into<String>) {
        let value = value.into();
        match self.0.iter_mut().find(|(existing, _)| existing == key) {
            Some(entry) => entry.1 = value,
            None => self.0.push((key.to_string(), value)),
        }
    }

    fn set_last(&mut self, key: &str, value: impl Into<String>) {
        self.remove(key);
        self.0.push((key.to_string(), value.into()));
    }

    fn remove(&mut self, key: &str) -> bool {
        let before = self.0.len();
        self.0.retain(|(existing, _)| existing != key);
        self.0.len() != before
    }
}

/// Maps to: CC `Config.tsx:246-262` `initialAppState`, the AppState fields
/// Config may modify, snapshotted once at mount for `revertChanges`.
#[derive(Clone)]
struct InitialAppState {
    main_loop_model: Option<String>,
    main_loop_model_for_session: Option<String>,
    verbose: bool,
    thinking_enabled: Option<bool>,
    fast_mode: bool,
    prompt_suggestion_enabled: bool,
    is_brief_only: bool,
    repl_bridge_enabled: bool,
    repl_bridge_outbound_only: bool,
    settings: std::sync::Arc<crate::utils::settings::SettingsJson>,
    // @cometix offset: the two expand rows drive AppState as well as the
    // global config, so Escape restores them here too.
    expand_thinking: bool,
    expand_collapsed_read_search: bool,
}

impl InitialAppState {
    fn capture(state: &crate::state::app_state_store::AppState) -> Self {
        Self {
            main_loop_model: state.main_loop_model.clone(),
            main_loop_model_for_session: state.main_loop_model_for_session.clone(),
            verbose: state.verbose,
            thinking_enabled: state.thinking_enabled,
            fast_mode: state.fast_mode,
            prompt_suggestion_enabled: state.prompt_suggestion_enabled,
            is_brief_only: state.is_brief_only,
            repl_bridge_enabled: state.repl_bridge_enabled,
            repl_bridge_outbound_only: state.repl_bridge_outbound_only,
            settings: state.settings.clone(),
            expand_thinking: state.expand_thinking,
            expand_collapsed_read_search: state.expand_collapsed_read_search,
        }
    }
}

/// The state `Config.tsx` keeps for its rows and its Escape, gathered so key
/// handlers and submenu callbacks reach the same values the render read.
#[derive(Clone)]
struct ConfigHandles {
    /// CC `:182` `globalConfig`.
    global_config: State<crate::utils::config::GlobalConfig>,
    /// CC `:184` `settingsData`.
    settings_data: State<crate::utils::settings::SettingsJson>,
    /// CC `:186` `currentOutputStyle`.
    current_output_style: State<String>,
    /// CC `:190` `currentLanguage`.
    current_language: State<Option<String>>,
    /// CC `:231` `changes`.
    changes: State<ConfigChanges>,
    /// CC `:271` `isDirty`, a ref: setting it renders nothing.
    is_dirty: Ref<bool>,
    /// CC `:272` `showThinkingWarning`.
    show_thinking_warning: State<bool>,
    /// CC `:232` `initialThinkingEnabled`: AppState's `thinkingEnabled` at
    /// mount, which may be unset.
    initial_thinking_enabled: Option<bool>,
    /// CC `context.messages.some(m => m.type === 'assistant')` (`:1597`).
    has_assistant_messages: bool,
    /// CC `hasExternalClaudeMdIncludes(memoryFiles)` (`:303-305`).
    has_external_claude_md_includes: bool,
    /// CC `isConnectedToIde` (`:295-297`).
    is_connected_to_ide: bool,
    store: Option<crate::state::store::AppStore>,
    theme_control: crate::components::design_system::theme_provider::ThemeContextValue,
}

impl ConfigHandles {
    /// Maps to: CC `Config.tsx:356-1246`, the `settingsItems` array rebuilt
    /// from state on every render.
    fn rows(&self) -> Vec<SettingItem> {
        let app = self
            .store
            .as_ref()
            .map(|store| store.get())
            .unwrap_or_default();
        let config = self.global_config.read();
        let settings = self.settings_data.read();
        let output_style = self.current_output_style.read();
        let language = self.current_language.read();
        let mut rows = items::build_items(&items::RowSources {
            config: &config,
            settings: &settings,
            verbose: app.verbose,
            thinking_enabled: app.thinking_enabled,
            fast_mode: crate::utils::fast_mode::is_fast_mode_enabled() && app.fast_mode,
            prompt_suggestion_enabled: app.prompt_suggestion_enabled,
            main_loop_model: app.main_loop_model.as_deref(),
            output_style: &output_style,
            language: language.as_deref(),
            has_external_claude_md_includes: self.has_external_claude_md_includes,
            is_connected_to_ide: self.is_connected_to_ide,
        });
        // CC's Theme row shows the provider's `themeSetting` (`:757-761`).
        set_theme_row_value(&mut rows, self.theme_control.theme_setting());
        rows
    }

    /// CC `{ ...getGlobalConfig(), [key]: value }` handed to `setGlobalConfig`
    /// after each `saveGlobalConfig`. The re-read is what CC does, and it has
    /// consequences the summary depends on: a theme saved through `setTheme`
    /// (which never calls `setGlobalConfig`) reaches this state only with the
    /// next such update. With config writes disabled the re-read cannot see
    /// this dialog's earlier changes either.
    fn refresh_global_config(&self, update: impl FnOnce(&mut crate::utils::config::GlobalConfig)) {
        let mut next = crate::utils::config::load_global_config();
        update(&mut next);
        let mut global_config = self.global_config;
        global_config.set(next);
    }

    fn update_settings_data(&self, update: impl FnOnce(&mut crate::utils::settings::SettingsJson)) {
        let mut settings_data = self.settings_data;
        let mut next = settings_data.read().clone();
        update(&mut next);
        settings_data.set(next);
    }

    fn update_changes(&self, update: impl FnOnce(&mut ConfigChanges)) {
        let mut changes = self.changes;
        let mut next = changes.read().clone();
        update(&mut next);
        changes.set(next);
    }

    fn set_app_state(&self, update: impl FnOnce(&mut crate::state::app_state_store::AppState)) {
        if let Some(store) = self.store.as_ref() {
            store.replace_with(update);
        }
    }

    fn mark_dirty(&self) {
        let mut is_dirty = self.is_dirty;
        is_dirty.set(true);
    }

    fn set_thinking_warning(&self, shown: bool) {
        let mut show_thinking_warning = self.show_thinking_warning;
        if show_thinking_warning.get() != shown {
            show_thinking_warning.set(shown);
        }
    }
}

/// The value column as CC renders it (`:2161-2226`): the notification
/// channel through `NotifChannelLabel`, whose dimmed part comes back apart,
/// the default permission mode through `permissionModeTitle` (an unknown
/// value falls back to Default's title, as `getModeConfig` does), anything
/// else as its value.
fn item_display_parts(item: &SettingItem) -> (String, Option<&'static str>) {
    use crate::utils::permissions::permission_mode::{
        permission_mode_from_string, permission_mode_title,
    };
    match item.id {
        "notifChannel" => items::notif_channel_label(&item.display_value()),
        "defaultPermissionMode" => (
            permission_mode_title(permission_mode_from_string(&item.display_value())).to_string(),
            None,
        ),
        _ => (item.display_value(), None),
    }
}

fn item_display_value(item: &SettingItem) -> String {
    let (text, dimmed) = item_display_parts(item);
    text + dimmed.unwrap_or_default()
}

/// Maps to: CC `Config.tsx:2041-2050`, the EnableAutoUpdates Select.
fn enable_auto_updates_options() -> Vec<SelectOptionData> {
    [
        ("Enable with latest channel", "latest"),
        ("Enable with stable channel", "stable"),
    ]
    .into_iter()
    .map(|(label, value)| SelectOptionData {
        label: label.to_string(),
        value: value.to_string(),
        ..SelectOptionData::default()
    })
    .collect()
}

#[derive(Default, Props)]
struct EnableAutoUpdatesSelectProps<'a> {
    /// CC `onChange(channel)` (:2051).
    on_change: HandlerMut<'a, String>,
}

/// L1 (inline Select state carrier): CC writes this `<Select>` inline in
/// Config (`Config.tsx:2040-2076`), and CC's Select is a stateful component
/// that mounts and unmounts with the EnableAutoUpdates submenu. The port's
/// Select only renders, so the state it would own lives here, mounted in its
/// place; this component adds nothing else.
#[component]
fn EnableAutoUpdatesSelect<'a>(
    props: &mut EnableAutoUpdatesSelectProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let options = enable_auto_updates_options();
    // No default value, no focus value and no cancel: the default five-row
    // viewport, focus on the first option, Esc left to the Dialog.
    let state = use_select_state(
        &mut hooks,
        UseSelectStateProps {
            visible_option_count: Some(5),
            values: options.iter().map(|option| option.value.clone()).collect(),
            default_value: None,
            focus_value: None,
        },
    );
    let events = use_select_input(
        &mut hooks,
        state,
        UseSelectInputOptions {
            option_metas: options
                .iter()
                .map(|option| SelectInputOptionMeta {
                    value: option.value.clone(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        },
    );
    if let Some(channel) = events.take_accepted() {
        (props.on_change)(channel);
    }
    let navigation = state.navigation.snapshot();
    element! {
        Select(
            is_disabled: false,
            hide_indexes: false,
            visible_option_count: navigation.visible_option_count,
            options: options,
            focused_index: navigation.focused_index().unwrap_or(0),
            visible_from_index: navigation.visible_from_index,
            layout: SelectLayout::Compact,
        )
    }
}

fn auto_updates_disabled_env_var() -> Option<&'static str> {
    if crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("DISABLE_AUTOUPDATER").as_deref(),
    ) {
        Some("DISABLE_AUTOUPDATER")
    } else if crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_DISABLE_AUTOUPDATER").as_deref(),
    ) {
        Some("CLAUDE_CODE_DISABLE_AUTOUPDATER")
    } else {
        // CC `config.ts:1742` `getEssentialTrafficOnlyReason()`: a plain
        // truthiness test, not `isEnvTruthy`.
        crate::utils::privacy_level::get_essential_traffic_only_reason()
    }
}

fn auto_updates_disabled_reason_label() -> &'static str {
    match auto_updates_disabled_env_var() {
        Some(env_var) => match env_var {
            "DISABLE_AUTOUPDATER" => "DISABLE_AUTOUPDATER set",
            "CLAUDE_CODE_DISABLE_AUTOUPDATER" => "CLAUDE_CODE_DISABLE_AUTOUPDATER set",
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC" => {
                "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC set"
            }
            _ => "environment",
        },
        None => "config",
    }
}

fn model_value_for_display(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.eq_ignore_ascii_case("Default (recommended)")
        || trimmed.eq_ignore_ascii_case("default")
    {
        model::MODEL_NO_PREFERENCE.to_string()
    } else {
        trimmed.to_string()
    }
}

fn enabled_label(enabled: bool) -> &'static str {
    if enabled { "Enabled" } else { "Disabled" }
}

/// JS `${value}` of an optional string: `undefined` prints as such.
fn js_template_string(value: Option<&str>) -> &str {
    value.unwrap_or("undefined")
}

/// What CC's close summary compares besides `changes` (`Config.tsx:1311-1450`):
/// the component's `globalConfig` against `initialConfig`, and the output
/// style, language and auto-update channel against their mount-time values.
struct CloseSummaryState<'a> {
    changes: &'a ConfigChanges,
    config: &'a crate::utils::config::GlobalConfig,
    initial_config: &'a crate::utils::config::GlobalConfig,
    output_style: &'a str,
    initial_output_style: &'a str,
    language: Option<&'a str>,
    initial_language: Option<&'a str>,
    auto_updates_channel: Option<&'a str>,
    initial_auto_updates_channel: Option<&'a str>,
}

/// Maps to: CC `Config.tsx:1293-1455`, the lines `handleSaveAndClose` closes
/// with: `changes` in insertion order, then a fixed list of comparisons. Rows
/// that are in neither (tips, reduce motion, thinking, prompt suggestions,
/// checkpoints, the PR footer, Chrome, teammate mode, push notifications, and
/// the @cometix rows) change without a line.
fn config_close_summary(state: &CloseSummaryState<'_>) -> Vec<String> {
    let bold = |value: &str| chalk::Chalk::new().bold().apply(value);
    let config = state.config;
    let initial = state.initial_config;
    let mut lines: Vec<String> = state
        .changes
        .0
        .iter()
        .map(|(key, value)| format!("Set {key} to {}", bold(value)))
        .collect();
    let initial_key = items::custom_api_key_approved(initial);
    let current_key = items::custom_api_key_approved(config);
    if initial_key != current_key {
        lines.push(format!("{} custom API key", enabled_label(current_key)));
    }
    if config.theme != initial.theme {
        lines.push(format!(
            "Set theme to {}",
            bold(js_template_string(config.theme.as_deref()))
        ));
    }
    if config.preferred_notif_channel != initial.preferred_notif_channel {
        lines.push(format!(
            "Set notifications to {}",
            bold(js_template_string(
                config.preferred_notif_channel.as_deref()
            ))
        ));
    }
    if state.output_style != state.initial_output_style {
        lines.push(format!("Set output style to {}", bold(state.output_style)));
    }
    if state.language != state.initial_language {
        lines.push(format!(
            "Set response language to {}",
            bold(state.language.unwrap_or("Default (English)"))
        ));
    }
    if config.editor_mode != initial.editor_mode {
        // `globalConfig.editorMode || 'emacs'`.
        lines.push(format!(
            "Set editor mode to {}",
            bold(
                config
                    .editor_mode
                    .as_deref()
                    .filter(|mode| !mode.is_empty())
                    .unwrap_or("emacs")
            )
        ));
    }
    if config.diff_tool != initial.diff_tool {
        lines.push(format!(
            "Set diff tool to {}",
            bold(js_template_string(config.diff_tool.as_deref()))
        ));
    }
    let toggles = [
        (
            config.auto_connect_ide,
            initial.auto_connect_ide,
            "auto-connect to IDE",
        ),
        (
            config.auto_install_ide_extension,
            initial.auto_install_ide_extension,
            "auto-install IDE extension",
        ),
        (
            config.auto_compact_enabled,
            initial.auto_compact_enabled,
            "auto-compact",
        ),
        (
            config.respect_gitignore,
            initial.respect_gitignore,
            "respect .gitignore in file picker",
        ),
        (
            config.copy_full_response,
            initial.copy_full_response,
            "always copy full response",
        ),
        (
            config.copy_on_select,
            initial.copy_on_select,
            "copy on select",
        ),
        (
            config.terminal_progress_bar_enabled,
            initial.terminal_progress_bar_enabled,
            "terminal progress bar",
        ),
        (
            config.show_status_in_terminal_tab,
            initial.show_status_in_terminal_tab,
            "terminal tab status",
        ),
        (
            config.show_turn_duration,
            initial.show_turn_duration,
            "turn duration",
        ),
    ];
    for (current, initial, label) in toggles {
        if current != initial {
            lines.push(format!(
                "{} {label}",
                enabled_label(current.unwrap_or(false))
            ));
        }
    }
    if config.remote_control_at_startup != initial.remote_control_at_startup {
        lines.push(match config.remote_control_at_startup {
            None => "Reset Remote Control to default".to_string(),
            Some(enabled) => format!("{} Remote Control for all sessions", enabled_label(enabled)),
        });
    }
    if state.auto_updates_channel != state.initial_auto_updates_channel {
        lines.push(format!(
            "Set auto-update channel to {}",
            bold(state.auto_updates_channel.unwrap_or("latest"))
        ));
    }
    lines
}

/// CC `Config.tsx:1487-1492`: the localSettings keys Config may touch. The
/// @cometix `streamingTextDisplay` row is written beside
/// `prefersReducedMotion`, so it is restored with it.
const LOCAL_SETTINGS_REVERT_KEYS: &[&str] = &[
    "spinnerTipsEnabled",
    "prefersReducedMotion",
    "defaultView",
    "outputStyle",
    "streamingTextDisplay",
];

/// CC `Config.tsx:1494-1510`: the userSettings keys Config may touch, apart
/// from `useAutoModeDuringPlan` (TRANSCRIPT_CLASSIFIER only) and
/// `permissions`, which are added separately.
const USER_SETTINGS_REVERT_KEYS: &[&str] = &[
    "alwaysThinkingEnabled",
    "fastMode",
    "promptSuggestionEnabled",
    "autoUpdatesChannel",
    "minimumVersion",
    "language",
    "syntaxHighlightingDisabled",
];

/// The `updateSettingsForSource` patch writing `keys` back to what `initial`
/// held. A key `initial` lacked is `undefined` (L1: `Value::Null`), which
/// deletes it (`settings.ts:483-486`).
fn settings_restore_patch(
    initial: Option<&crate::utils::settings::SettingsJson>,
    keys: &[&str],
) -> serde_json::Map<String, serde_json::Value> {
    let value = initial.and_then(|settings| serde_json::to_value(settings).ok());
    keys.iter()
        .map(|key| {
            let restored = value
                .as_ref()
                .and_then(|value| value.get(*key))
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            ((*key).to_string(), restored)
        })
        .collect()
}

/// CC `Config.tsx:1511-1520`: the whole initial `permissions` (its arrays
/// replace any that leaked in, `settings.ts:489-491`), with `defaultMode`
/// always present so a missing one deletes the key.
fn permissions_restore_value(
    initial: Option<&crate::utils::settings::SettingsJson>,
) -> serde_json::Value {
    let Some(permissions) = initial.and_then(|settings| settings.permissions.as_ref()) else {
        return serde_json::Value::Null;
    };
    let mut value = serde_json::to_value(permissions).unwrap_or(serde_json::Value::Null);
    if let serde_json::Value::Object(map) = &mut value {
        // The typed struct prints each absent key as null, which the patch
        // would read as `undefined` and delete; CC's spread carries only the
        // keys the snapshot had.
        map.retain(|_, value| !value.is_null());
        map.insert(
            "defaultMode".to_string(),
            permissions
                .default_mode
                .clone()
                .map_or(serde_json::Value::Null, serde_json::Value::String),
        );
    }
    value
}

/// The mount-time values `revertChanges` restores (`Config.tsx:183`,
/// `:239-245`, `:248-268`).
#[derive(Clone)]
struct RevertSnapshot {
    initial_config: crate::utils::config::GlobalConfig,
    initial_local_settings: Option<crate::utils::settings::SettingsJson>,
    initial_user_settings: Option<crate::utils::settings::SettingsJson>,
    initial_app_state: Option<InitialAppState>,
    initial_user_msg_opt_in: bool,
    initial_theme_setting: ThemeSetting,
}

/// Maps to: CC `Config.tsx:1470-1555` `revertChanges`. Every change was
/// already applied to disk and AppState, so cancelling writes the mount-time
/// values back, in CC's order.
fn revert_changes(handles: &ConfigHandles, snapshot: &RevertSnapshot) {
    use crate::utils::settings::{SettingSource, update_settings_for_source};
    // Theme first: `setTheme` saves the global config with a partial update,
    // and the full snapshot must be the last write (`:1474-1479`).
    if handles.theme_control.theme_setting() != snapshot.initial_theme_setting {
        handles
            .theme_control
            .set_theme_setting(snapshot.initial_theme_setting);
    }
    // `saveGlobalConfig(() => initialConfig.current)` (`:1483`). CC's save
    // always writes `projects: removeProjectHistory(current.projects)`
    // (`config.ts:822-823`, `:861`), so the overwrite keeps whatever the
    // project entries hold on disk now — a trust or MCP approval written
    // while the dialog was open survives the Escape.
    let initial_config = snapshot.initial_config.clone();
    if let Err(error) = crate::utils::config::save_global_config(move |config| {
        let projects = std::mem::take(&mut config.projects);
        *config = initial_config.clone();
        config.projects = projects;
    }) {
        tracing::warn!(%error, "failed to restore the global config on /config escape");
    }
    let local = settings_restore_patch(
        snapshot.initial_local_settings.as_ref(),
        LOCAL_SETTINGS_REVERT_KEYS,
    );
    if let Err(error) = update_settings_for_source(SettingSource::Local, &local) {
        tracing::warn!(%error, "failed to restore local settings on /config escape");
    }
    let initial_user = snapshot.initial_user_settings.as_ref();
    let mut user = settings_restore_patch(initial_user, USER_SETTINGS_REVERT_KEYS);
    if crate::utils::permissions::permission_setup::is_transcript_classifier_feature_enabled() {
        user.extend(settings_restore_patch(
            initial_user,
            &["useAutoModeDuringPlan"],
        ));
    }
    user.insert(
        "permissions".to_string(),
        permissions_restore_value(initial_user),
    );
    if let Err(error) = update_settings_for_source(SettingSource::User, &user) {
        tracing::warn!(%error, "failed to restore user settings on /config escape");
    }
    // AppState: every field Config may have touched (`:1522-1539`).
    if let Some(initial) = snapshot.initial_app_state.clone() {
        handles.set_app_state(move |state| {
            state.main_loop_model = initial.main_loop_model;
            state.main_loop_model_for_session = initial.main_loop_model_for_session;
            state.verbose = initial.verbose;
            state.thinking_enabled = initial.thinking_enabled;
            state.fast_mode = initial.fast_mode;
            state.prompt_suggestion_enabled = initial.prompt_suggestion_enabled;
            state.is_brief_only = initial.is_brief_only;
            state.repl_bridge_enabled = initial.repl_bridge_enabled;
            state.repl_bridge_outbound_only = initial.repl_bridge_outbound_only;
            state.settings = initial.settings;
            state.expand_thinking = initial.expand_thinking;
            state.expand_collapsed_read_search = initial.expand_collapsed_read_search;
            // Reconcile auto mode after the useAutoModeDuringPlan revert.
            let next = crate::utils::permissions::permission_setup::transition_plan_auto_mode(
                &state.tool_permission_context,
            );
            if next != *state.tool_permission_context {
                state.tool_permission_context = std::sync::Arc::new(next);
            }
        });
    }
    // `userMsgOptIn` lives outside AppState (`:1540-1545`).
    if crate::bootstrap::state::get_user_msg_opt_in() != snapshot.initial_user_msg_opt_in {
        crate::bootstrap::state::set_user_msg_opt_in(snapshot.initial_user_msg_opt_in);
    }
}

/// The value a row's `onChange` receives from `toggleSetting`: a flipped
/// boolean, or the next enum option (`Config.tsx:1589-1591`, `:1674-1679`).
#[derive(Debug, Clone)]
enum NextValue {
    Bool(bool),
    Option(String),
}

/// The global-config boolean each simple row writes: `saveGlobalConfig(c =>
/// ({ ...c, [key]: value }))` then `setGlobalConfig({ ...getGlobalConfig(),
/// [key]: value })`. `speculationEnabled` and `prStatusFooterEnabled` return
/// `current` unchanged when the value is already there (`:491`, `:931`);
/// `save_global_config` skips an unchanged write the same way.
fn global_config_bool_field(
    id: &str,
) -> Option<fn(&mut crate::utils::config::GlobalConfig) -> &mut Option<bool>> {
    use crate::utils::config::GlobalConfig;
    Some(match id {
        "autoCompactEnabled" => |c: &mut GlobalConfig| &mut c.auto_compact_enabled,
        "speculationEnabled" => |c: &mut GlobalConfig| &mut c.speculation_enabled,
        "fileCheckpointingEnabled" => |c: &mut GlobalConfig| &mut c.file_checkpointing_enabled,
        "terminalProgressBarEnabled" => |c: &mut GlobalConfig| &mut c.terminal_progress_bar_enabled,
        "showStatusInTerminalTab" => |c: &mut GlobalConfig| &mut c.show_status_in_terminal_tab,
        "showTurnDuration" => |c: &mut GlobalConfig| &mut c.show_turn_duration,
        "respectGitignore" => |c: &mut GlobalConfig| &mut c.respect_gitignore,
        "copyFullResponse" => |c: &mut GlobalConfig| &mut c.copy_full_response,
        "copyOnSelect" => |c: &mut GlobalConfig| &mut c.copy_on_select,
        "taskCompleteNotifEnabled" => |c: &mut GlobalConfig| &mut c.task_complete_notif_enabled,
        "inputNeededNotifEnabled" => |c: &mut GlobalConfig| &mut c.input_needed_notif_enabled,
        "agentPushNotifEnabled" => |c: &mut GlobalConfig| &mut c.agent_push_notif_enabled,
        "prStatusFooterEnabled" => |c: &mut GlobalConfig| &mut c.pr_status_footer_enabled,
        "autoConnectIde" => |c: &mut GlobalConfig| &mut c.auto_connect_ide,
        "autoInstallIdeExtension" => |c: &mut GlobalConfig| &mut c.auto_install_ide_extension,
        "claudeInChromeDefaultEnabled" => {
            |c: &mut GlobalConfig| &mut c.claude_in_chrome_default_enabled
        }
        // @cometix offset: not official rows; they persist in the global
        // config fields they are read from.
        "expandThinking" => |c: &mut GlobalConfig| &mut c.expand_thinking,
        "expandCollapsedReadSearch" => |c: &mut GlobalConfig| &mut c.expand_collapsed_read_search,
        _ => return None,
    })
}

/// The global-config string each enum row writes the same way.
fn global_config_string_field(
    id: &str,
) -> Option<fn(&mut crate::utils::config::GlobalConfig) -> &mut Option<String>> {
    use crate::utils::config::GlobalConfig;
    Some(match id {
        "notifChannel" => |c: &mut GlobalConfig| &mut c.preferred_notif_channel,
        "editorMode" => |c: &mut GlobalConfig| &mut c.editor_mode,
        "diffTool" => |c: &mut GlobalConfig| &mut c.diff_tool,
        _ => return None,
    })
}

fn save_global_config_logged(update: impl FnMut(&mut crate::utils::config::GlobalConfig)) {
    if let Err(error) = crate::utils::config::save_global_config(update) {
        tracing::warn!(%error, "failed to save the global config from /config");
    }
}

/// CC `updateSettingsForSource(source, { [key]: value, … })`; `undefined`
/// (L1: `Value::Null`) deletes the key. Returns whether it succeeded, which
/// only the default-permission-mode row acts on (`Config.tsx:626-629`).
fn update_settings_logged(
    source: crate::utils::settings::SettingSource,
    updates: &[(&str, serde_json::Value)],
) -> bool {
    let updates = updates
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect();
    match crate::utils::settings::update_settings_for_source(source, &updates) {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(%error, "failed to update settings from /config");
            false
        }
    }
}

/// `enabled ? undefined : false` (`Config.tsx:421`, `:475`).
fn false_or_unset(enabled: bool) -> serde_json::Value {
    if enabled {
        serde_json::Value::Null
    } else {
        serde_json::Value::Bool(false)
    }
}

/// Maps to: CC `Config.tsx:356-1246`, each row's `onChange`, given the next
/// value `toggleSetting` computed.
fn apply_setting_change(handles: &ConfigHandles, id: &str, next: NextValue) {
    match next {
        NextValue::Bool(enabled) => apply_bool_setting_change(handles, id, enabled),
        NextValue::Option(value) => apply_enum_setting_change(handles, id, &value),
    }
}

fn apply_bool_setting_change(handles: &ConfigHandles, id: &str, enabled: bool) {
    use crate::utils::settings::SettingSource;
    if let Some(field) = global_config_bool_field(id) {
        save_global_config_logged(move |config| *field(config) = Some(enabled));
        handles.refresh_global_config(move |config| *field(config) = Some(enabled));
        // @cometix offset: the expand rows also drive AppState directly.
        match id {
            "expandThinking" => handles.set_app_state(|state| state.expand_thinking = enabled),
            "expandCollapsedReadSearch" => {
                handles.set_app_state(|state| state.expand_collapsed_read_search = enabled)
            }
            _ => {}
        }
        return;
    }
    match id {
        // CC `:336-353` `onChangeVerbose`; `changes` drops `verbose` when it
        // was already there, so toggling twice leaves no line.
        "verbose" => {
            save_global_config_logged(move |config| config.verbose = Some(enabled));
            handles.refresh_global_config(move |config| config.verbose = Some(enabled));
            handles.set_app_state(|state| state.verbose = enabled);
            handles.update_changes(|changes| {
                if !changes.remove("verbose") {
                    changes.set("verbose", enabled.to_string());
                }
            });
        }
        // CC `:376-388`.
        "spinnerTipsEnabled" => {
            update_settings_logged(
                SettingSource::Local,
                &[("spinnerTipsEnabled", serde_json::Value::Bool(enabled))],
            );
            handles.update_settings_data(|settings| settings.spinner_tips_enabled = Some(enabled));
        }
        // CC `:395-410`, syncing AppState so components react at once.
        "prefersReducedMotion" => {
            update_settings_logged(
                SettingSource::Local,
                &[("prefersReducedMotion", serde_json::Value::Bool(enabled))],
            );
            handles
                .update_settings_data(|settings| settings.prefers_reduced_motion = Some(enabled));
            handles.set_app_state(|state| {
                let mut settings = (*state.settings).clone();
                settings.prefers_reduced_motion = Some(enabled);
                state.settings = std::sync::Arc::new(settings);
            });
        }
        // CC `:418-423`; the mid-conversation warning is `toggle_setting`'s.
        "thinkingEnabled" => {
            handles.set_app_state(|state| state.thinking_enabled = Some(enabled));
            update_settings_logged(
                SettingSource::User,
                &[("alwaysThinkingEnabled", false_or_unset(enabled))],
            );
        }
        // CC `:434-458`: `fastMode: enabled ? true : undefined`.
        "fastMode" => {
            crate::utils::fast_mode::clear_fast_mode_cooldown();
            update_settings_logged(
                SettingSource::User,
                &[(
                    "fastMode",
                    if enabled {
                        serde_json::Value::Bool(true)
                    } else {
                        serde_json::Value::Null
                    },
                )],
            );
            if enabled {
                let model = crate::utils::fast_mode::get_fast_mode_model();
                let model_for_changes = model.clone();
                handles.set_app_state(move |state| {
                    state.main_loop_model = Some(model);
                    state.main_loop_model_for_session = None;
                    state.fast_mode = true;
                });
                handles.update_changes(|changes| {
                    changes.set("model", model_for_changes);
                    changes.set("Fast mode", "ON");
                });
            } else {
                handles.set_app_state(|state| state.fast_mode = false);
                handles.update_changes(|changes| changes.set("Fast mode", "OFF"));
            }
        }
        // CC `:469-477`.
        "promptSuggestionEnabled" => {
            handles.set_app_state(|state| state.prompt_suggestion_enabled = enabled);
            update_settings_logged(
                SettingSource::User,
                &[("promptSuggestionEnabled", false_or_unset(enabled))],
            );
        }
        // CC `:661-681`; the internal write suppresses the file watcher, so
        // auto mode is reconciled directly.
        "useAutoModeDuringPlan" => {
            update_settings_logged(
                SettingSource::User,
                &[("useAutoModeDuringPlan", serde_json::Value::Bool(enabled))],
            );
            handles.update_settings_data(|settings| {
                settings.use_auto_mode_during_plan = Some(enabled)
            });
            handles.set_app_state(|state| {
                let next = crate::utils::permissions::permission_setup::transition_plan_auto_mode(
                    &state.tool_permission_context,
                );
                if next != *state.tool_permission_context {
                    state.tool_permission_context = std::sync::Arc::new(next);
                }
            });
            handles.update_changes(|changes| {
                changes.set("Use auto mode during plan", enabled.to_string())
            });
        }
        // CC `:1186-1241`: move the normalized key between `approved` and
        // `rejected`, then `setGlobalConfig(getGlobalConfig())`.
        "apiKey" => {
            use crate::utils::process_env::JsTruthy as _;
            save_global_config_logged(move |config| {
                let responses = config
                    .custom_api_key_responses
                    .get_or_insert_with(Default::default);
                let approved = responses.approved.get_or_insert_with(Vec::new);
                let rejected = responses.rejected.get_or_insert_with(Vec::new);
                if let Some(key) = crate::utils::process_env::var("ANTHROPIC_API_KEY").truthy() {
                    let truncated = crate::utils::auth_portable::normalize_api_key_for_config(&key);
                    approved.retain(|existing| *existing != truncated);
                    rejected.retain(|existing| *existing != truncated);
                    if enabled {
                        approved.push(truncated);
                    } else {
                        rejected.push(truncated);
                    }
                }
            });
            handles.refresh_global_config(|_| {});
        }
        _ => {}
    }
}

fn apply_enum_setting_change(handles: &ConfigHandles, id: &str, value: &str) {
    use crate::utils::settings::SettingSource;
    if let Some(field) = global_config_string_field(id) {
        let saved = value.to_string();
        let shown = value.to_string();
        save_global_config_logged(move |config| *field(config) = Some(saved.clone()));
        handles.refresh_global_config(move |config| *field(config) = Some(shown));
        return;
    }
    match id {
        // @cometix offset: not an official row; it is a display preference
        // like `prefersReducedMotion`, written to localSettings beside it and
        // synced to AppState the same way.
        "streamingTextDisplay" => {
            let mode = value.to_string();
            let for_app = mode.clone();
            update_settings_logged(
                SettingSource::Local,
                &[(
                    "streamingTextDisplay",
                    serde_json::Value::String(mode.clone()),
                )],
            );
            handles
                .update_settings_data(move |settings| settings.streaming_text_display = Some(mode));
            handles.set_app_state(move |state| {
                let mut settings = (*state.settings).clone();
                settings.streaming_text_display = Some(for_app);
                state.settings = std::sync::Arc::new(settings);
            });
        }
        // CC `:613-650`. Internal modes (auto) are stored as is; a failed
        // write logs and changes nothing else (`:626-629`).
        //
        // SECURITY DEVIATION: CC writes `permissions: { ...settingsData
        // .permissions, defaultMode }`, and `settingsData` is the MERGED view,
        // so project and policy allow/deny/ask rules land in userSettings —
        // where they apply to every project — and stay there unless Escape
        // reverts (`:1511-1516`). The port writes `defaultMode` alone; the
        // settings deep merge (`settings.ts:473-495`) keeps the user's own
        // permission keys, as CC's `ConfigTool.ts:330-331` writes it.
        "defaultPermissionMode" => {
            use crate::utils::permissions::permission_mode::{
                is_external_permission_mode, permission_mode_from_string,
                permission_mode_internal_name, to_external_permission_mode,
            };
            // CC `:614-618`: an external mode goes through
            // `toExternalPermissionMode`, an internal one is stored as is. In
            // an external build every mode is external, so `auto` is written
            // (and shown) as `default`, while the summary still names the
            // chosen option.
            let parsed = permission_mode_from_string(value);
            let validated = if is_external_permission_mode(parsed) {
                to_external_permission_mode(parsed)
            } else {
                permission_mode_internal_name(parsed)
            }
            .to_string();
            if !update_settings_logged(
                SettingSource::User,
                &[(
                    "permissions",
                    serde_json::json!({ "defaultMode": validated.clone() }),
                )],
            ) {
                return;
            }
            handles.update_settings_data(move |settings| {
                settings
                    .permissions
                    .get_or_insert_with(Default::default)
                    .default_mode = Some(validated);
            });
            handles.update_changes(|changes| changes.set("defaultPermissionMode", value));
        }
        // CC `:864-886`: 'default' unsets the key.
        "defaultView" => {
            let default_view = (value != "default").then(|| value.to_string());
            let next_brief = default_view.as_deref() == Some("chat");
            update_settings_logged(
                SettingSource::Local,
                &[(
                    "defaultView",
                    default_view
                        .clone()
                        .map_or(serde_json::Value::Null, serde_json::Value::String),
                )],
            );
            handles.update_settings_data(move |settings| settings.default_view = default_view);
            handles.set_app_state(|state| {
                if state.is_brief_only != next_brief {
                    state.is_brief_only = next_brief;
                }
            });
            crate::bootstrap::state::set_user_msg_opt_in(next_brief);
            handles.update_changes(|changes| changes.set("Default view", value));
        }
        // CC `:1056-1077`.
        "teammateMode" => {
            use crate::utils::swarm::backends::teammate_mode_snapshot::{
                TeammateMode, clear_cli_teammate_mode_override,
            };
            let Some(mode) = TeammateMode::parse(value) else {
                return;
            };
            clear_cli_teammate_mode_override(mode);
            let saved = value.to_string();
            let shown = value.to_string();
            save_global_config_logged(move |config| config.teammate_mode = Some(saved.clone()));
            handles.refresh_global_config(move |config| config.teammate_mode = Some(shown));
        }
        // CC `:1103-1142`: 'default' deletes the key; AppState follows the
        // resolved value so the bridge reacts at once.
        "remoteControlAtStartup" => {
            let enabled = match value {
                "default" => None,
                other => Some(other == "true"),
            };
            save_global_config_logged(move |config| config.remote_control_at_startup = enabled);
            handles.refresh_global_config(move |config| config.remote_control_at_startup = enabled);
            let resolved = crate::utils::config::get_remote_control_at_startup();
            handles.set_app_state(|state| {
                if state.repl_bridge_enabled != resolved || state.repl_bridge_outbound_only {
                    state.repl_bridge_enabled = resolved;
                    state.repl_bridge_outbound_only = false;
                }
            });
        }
        _ => {}
    }
}

/// Maps to: CC `Config.tsx:309-334` `onChangeMainModelConfig`, which only
/// sets AppState; `onChangeAppState` persists the model
/// (`onChangeAppState.ts:94-112`).
fn apply_main_model_change(handles: &ConfigHandles, model: Option<String>) {
    let display = {
        let mut display = crate::utils::model::model::model_display_string(model.as_deref());
        if crate::utils::extra_usage::is_billed_as_extra_usage(
            model.as_deref(),
            false,
            crate::utils::model::model::is_opus_1m_merge_enabled(),
        ) {
            display.push_str(" · Billed as extra usage");
        }
        display
    };
    handles.set_app_state(move |state| {
        state.main_loop_model = model;
        state.main_loop_model_for_session = None;
    });
    handles.update_changes(|changes| changes.set_last("model", display));
}

/// Maps to: CC `Config.tsx:1583-1687` `toggleSetting` for the row at
/// `selected` among those matching `query_lower`.
fn toggle_setting(
    handles: &ConfigHandles,
    query_lower: &str,
    selected: usize,
    mut submenu: State<Option<SettingsSubmenu>>,
    mut tabs_hidden_request: State<Option<bool>>,
) {
    let rows = handles.rows();
    let Some(setting) = rows
        .iter()
        .filter(|row| item_matches_query(row, query_lower))
        .nth(selected)
        .cloned()
    else {
        return;
    };
    // The next value comes from `SettingItem::toggle`: a flipped boolean, or
    // `options[(currentIndex + 1) % options.length]` (`:1676-1678`).
    let mut next = setting.clone();
    next.toggle();
    if let SettingValue::Bool(value) = next.value {
        handles.mark_dirty();
        apply_setting_change(handles, setting.id, NextValue::Bool(value));
        // CC `:1592-1600`: back at the mount-time value hides the warning;
        // otherwise it shows once the conversation has an assistant message.
        // The mount-time value may be unset, which no new value equals.
        if setting.id == "thinkingEnabled" {
            if Some(value) == handles.initial_thinking_enabled {
                handles.set_thinking_warning(false);
            } else if handles.has_assistant_messages {
                handles.set_thinking_warning(true);
            }
        }
        return;
    }
    // CC `:1604-1640`: a managed row opens its submenu, which sets `isDirty`
    // only when it completes.
    if let Some(menu) = submenu_for_setting(setting.id) {
        tabs_hidden_request.set(Some(true));
        submenu.set(Some(menu));
        return;
    }
    // CC `:1642-1672`.
    if setting.id == "autoUpdatesChannel" {
        match auto_updates_action_for_item(&setting) {
            Some(AutoUpdatesAction::Open(menu)) => {
                tabs_hidden_request.set(Some(true));
                submenu.set(Some(menu));
            }
            Some(AutoUpdatesAction::SetLatest) => {
                handles.mark_dirty();
                update_settings_logged(
                    crate::utils::settings::SettingSource::User,
                    &[
                        ("autoUpdatesChannel", serde_json::json!("latest")),
                        ("minimumVersion", serde_json::Value::Null),
                    ],
                );
                handles.update_settings_data(|settings| {
                    settings.auto_updates_channel = Some("latest".to_string());
                    settings.minimum_version = None;
                });
            }
            None => {}
        }
        return;
    }
    if let SettingValue::Enum { options, .. } = &next.value {
        if options.is_empty() {
            return;
        }
        handles.mark_dirty();
        apply_setting_change(handles, setting.id, NextValue::Option(next.display_value()));
    }
}

#[derive(Default, Props)]
pub struct ConfigProps<'a> {
    /// Maps to: CC paneCap - 10, passed from Settings
    pub max_visible: Option<u32>,
    /// Maps to: Tabs.tsx/useTabHeaderFocus headerFocused.
    /// When true, Config content is visually unfocused and must not consume
    /// list/search navigation keys; the tab row owns them.
    pub header_focused: bool,
    /// Native transport for useTabHeaderFocus().focusHeader in the source.
    pub on_focus_header: Handler<()>,
    /// Maps to official Config `setTabsHidden(true/false)` around submenus.
    pub on_tabs_hidden_change: HandlerMut<'a, bool>,
    /// Maps to official Config `onClose`, Settings' (the command's) onDone:
    /// the change summary (`Config.tsx:1452`, default display) or
    /// "Config dialog dismissed" (`:1454`, `:1564`, system).
    pub on_close: HandlerMut<'a, crate::types::command::LocalCommandUiDone>,
    /// Maps to official Settings `onIsSearchModeChange`: while Config search
    /// owns Esc, Settings must not close the local command UI first.
    pub on_is_search_mode_change: HandlerMut<'a, bool>,
    /// Config was not mounted with Settings' first render (it was reached by
    /// switching tabs). Ink calls input listeners in mount order
    /// (`ink/hooks/use-input.ts:63-91`), so Settings' `confirm:no` then runs
    /// before Config's list-mode one and stops it: Esc closes with
    /// "Status dialog dismissed" and nothing is reverted. iocraft polls
    /// descendants first, so Config stands its handler down instead.
    pub mounted_after_settings: bool,
    /// CC `context.messages.some(m => m.type === 'assistant')` from the
    /// command context Settings passes down (`Config.tsx:1597`).
    pub has_assistant_messages: bool,
    /// CC `hasAccessToIDEExtensionDiffFeature(context.options.mcpClients)`
    /// from the same context (`Config.tsx:295-297`).
    pub is_connected_to_ide: bool,
}

/// CC `Config.tsx:1454`, `:1564`:
/// `onClose('Config dialog dismissed', { display: 'system' })`.
fn config_dialog_dismissed() -> crate::types::command::LocalCommandUiDone {
    crate::types::command::LocalCommandUiDone {
        result: Some("Config dialog dismissed".to_string()),
        display: Some(crate::types::command::CommandResultDisplay::System),
        ..Default::default()
    }
}

/// Maps to: CC Config.tsx
#[component]
pub fn Config<'a>(props: &mut ConfigProps<'a>, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let settings_snapshot =
        crate::state::app_state::use_app_state(&mut hooks, |state| state.settings.clone());
    // CC `Config.tsx:205-211`: the AppState slices the rows read; selecting
    // them re-renders the rows when they change.
    let _row_app_state = crate::state::app_state::use_app_state(&mut hooks, |state| {
        (
            state.verbose,
            state.thinking_enabled,
            state.fast_mode,
            state.prompt_suggestion_enabled,
            state.main_loop_model.clone(),
            state.expand_thinking,
            state.expand_collapsed_read_search,
        )
    });
    // CC `Config.tsx:208-210`.
    let is_fast_mode = crate::state::app_state::use_app_state(&mut hooks, |state| {
        crate::utils::fast_mode::is_fast_mode_enabled() && state.fast_mode
    });
    let store = hooks
        .try_use_context::<crate::state::store::AppStore>()
        .map(|store| store.clone());
    // Maps to: CC `Config.tsx:180-181` `useTheme()` / `useThemeSetting()`, and
    // ThemePicker's `usePreviewTheme()` (`ThemePicker.tsx:55`): the Theme
    // submenu previews, saves and cancels through the root ThemeProvider, so
    // the whole app previews. A save persists through `saveGlobalConfig`,
    // which is a dry run unless config writes are enabled.
    let (_, theme_control) = use_theme(&hooks);
    // CC `:182-183` `globalConfig` and `initialConfig`, both `getGlobalConfig()`.
    let global_config = hooks.use_state(crate::utils::config::load_global_config);
    let initial_config = hooks.use_state(crate::utils::config::load_global_config);
    // CC `:184-185` `settingsData` and `initialSettingsData`, both
    // `getInitialSettings()`. The port seeds them from the store's settings,
    // which the startup load filled from the same merge (and which harnesses
    // inject).
    let settings_data = hooks.use_state({
        let settings = settings_snapshot.clone();
        move || (*settings).clone()
    });
    let initial_settings_data = hooks.use_state({
        let settings = settings_snapshot.clone();
        move || (*settings).clone()
    });
    // CC `:186-189` `currentOutputStyle` and `initialOutputStyle`.
    let mount_output_style = || {
        settings_snapshot
            .output_style
            .clone()
            .filter(|style| !style.is_empty())
            .unwrap_or_else(|| {
                crate::constants::output_styles::DEFAULT_OUTPUT_STYLE_NAME.to_string()
            })
    };
    let current_output_style = hooks.use_state(mount_output_style);
    let initial_output_style = hooks.use_state(mount_output_style);
    // CC `:231` `changes` and `:271` `isDirty`.
    let changes = hooks.use_state(ConfigChanges::default);
    let is_dirty = hooks.use_ref(|| false);
    // CC `:239-244` the per-source snapshots `revertChanges` restores from.
    let initial_local_settings = hooks.use_state(|| {
        crate::utils::settings::get_settings_for_source(
            crate::utils::settings::SettingSource::Local,
        )
    });
    let initial_user_settings = hooks.use_state(|| {
        crate::utils::settings::get_settings_for_source(crate::utils::settings::SettingSource::User)
    });
    // CC `:248-262` `initialAppState` and `:268` `initialUserMsgOptIn`.
    let initial_app_state = hooks.use_state({
        let store = store.clone();
        move || store.map(|store| InitialAppState::capture(&store.get()))
    });
    let initial_user_msg_opt_in = hooks.use_state(crate::bootstrap::state::get_user_msg_opt_in);
    // CC `:303-305`: `React.use(getMemoryFiles(true))` once, external
    // includes forced in, from the memoized discovery (read again only after
    // the memory-file caches are cleared); the row shows when any exist and
    // the ExternalIncludes submenu lists them.
    let external_claude_md_includes =
        hooks.use_state(crate::interactive_helpers::load_claude_md_external_includes);
    let mut selected = hooks.use_state(|| 0usize);
    let mut scroll_offset = hooks.use_state(|| 0usize);
    // Maps to: CC Config.tsx useSearchInput — query + cursor offset + nav
    let search = use_search_input(&mut hooks, "");
    // Maps to: CC Config.tsx isSearchMode — default true (search box focused)
    let mut is_search_mode = hooks.use_state(|| true);
    // Maps to: CC Config.tsx:197 `useTerminalFocus()`, handed to SearchBox so
    // the cursor cell disappears while the terminal is blurred.
    let is_terminal_focused = hooks.use_terminal_focus();
    // Maps to: CC `Config.tsx:179` `useIsInsideModal()`, which drops the
    // list container's `marginY` inside the fullscreen modal slot (:2121).
    let inside_modal = crate::context::modal_context::use_is_inside_modal(&hooks);
    // Maps to: CC Config.tsx `showSubmenu`.
    let mut submenu = hooks.use_state(|| None::<SettingsSubmenu>);
    // Maps to: CC `Config.tsx:190-193` `currentLanguage` and its
    // `initialLanguage` ref. The language row shows `currentLanguage ??
    // 'Default (English)'`; LanguagePicker starts from `currentLanguage`
    // itself, never from that display text.
    let initial_language = hooks.use_state({
        let language = settings_snapshot.language.clone();
        move || language
    });
    let current_language = hooks.use_state(move || initial_language.read().clone());
    // CC `Config.tsx:245` `initialThemeSetting = useRef(themeSetting)`, which
    // Escape's `revertChanges` restores (`:1477-1479`).
    let initial_theme_setting = hooks.use_state({
        let setting = theme_control.theme_setting();
        move || setting
    });
    // CC `:272` and `:232`.
    let show_thinking_warning = hooks.use_state(|| false);
    let initial_thinking_enabled = initial_app_state
        .read()
        .as_ref()
        .and_then(|state| state.thinking_enabled);
    let handles = ConfigHandles {
        global_config,
        settings_data,
        current_output_style,
        current_language,
        changes,
        is_dirty,
        show_thinking_warning,
        initial_thinking_enabled,
        has_assistant_messages: props.has_assistant_messages,
        has_external_claude_md_includes: !external_claude_md_includes.read().is_empty(),
        is_connected_to_ide: props.is_connected_to_ide,
        store: store.clone(),
        theme_control: theme_control.clone(),
    };
    let mut tabs_hidden_request = hooks.use_state(|| None::<bool>);
    let mut pending_result = hooks.use_state(|| None::<crate::types::command::LocalCommandUiDone>);
    let mut last_reported_search_owns_esc = hooks.use_state(|| None::<bool>);

    let max_vis = props.max_visible.unwrap_or(12) as usize;
    let header_focused = props.header_focused;
    let focus_header = props.on_focus_header.clone();

    if let Some(hidden) = tabs_hidden_request.get() {
        tabs_hidden_request.set(None);
        (props.on_tabs_hidden_change)(hidden);
    }
    let result_to_emit = pending_result.read().clone();
    if let Some(result) = result_to_emit {
        pending_result.set(None);
        (props.on_close)(result);
    }
    let search_owns_esc = is_search_mode.get() && !header_focused && submenu.get().is_none();
    if last_reported_search_owns_esc.get() != Some(search_owns_esc) {
        last_reported_search_owns_esc.set(Some(search_owns_esc));
        (props.on_is_search_mode_change)(search_owns_esc);
    }

    // Maps to: CC Config.tsx search-mode branch. Register this before the
    // action hooks so a queued Enter followed by an action key observes the
    // focus transition even when iocraft polls multiple events in one frame.
    hooks.use_propagated_terminal_events({
        move |event| {
            if submenu.get().is_some() || header_focused || !is_search_mode.get() {
                return;
            }
            // CC useSearchInput's InputEvent bridge inserts the entire paste.
            if let TerminalEvent::Paste(text) = event.event() {
                let mut search = search;
                search.reset_key_state(&KeyCode::Char(' '), &KeyModifiers::empty());
                search.insert_text(text);
                selected.set(0);
                scroll_offset.set(0);
                event.stop_propagation();
                return;
            }
            let TerminalEvent::Key(KeyEvent {
                code,
                kind,
                modifiers,
                ..
            }) = event.event()
            else {
                return;
            };
            if *kind == KeyEventKind::Release {
                return;
            }
            // CC Config.tsx:278-285 excludes these before the hook resets
            // ring state; Settings' exit binding owns them.
            if modifiers.contains(KeyModifiers::CONTROL)
                && matches!(code, KeyCode::Char('c' | 'C' | 'd' | 'D'))
            {
                return;
            }
            let mut search = search;
            search.reset_key_state(code, modifiers);
            match code {
                KeyCode::Up => {
                    focus_header(());
                    event.stop_propagation();
                }
                KeyCode::Backspace
                    if search.is_empty() && !modifiers.contains(KeyModifiers::ALT) =>
                {
                    is_search_mode.set(false);
                    event.stop_propagation();
                }
                KeyCode::Char('h' | 'H')
                    if search.is_empty() && modifiers.contains(KeyModifiers::CONTROL) =>
                {
                    is_search_mode.set(false);
                    event.stop_propagation();
                }

                KeyCode::Esc => {
                    if !search.is_empty() {
                        search.clear();
                        selected.set(0);
                        scroll_offset.set(0);
                    } else {
                        is_search_mode.set(false);
                    }
                    event.stop_propagation();
                }
                KeyCode::Enter | KeyCode::Down => {
                    is_search_mode.set(false);
                    selected.set(0);
                    scroll_offset.set(0);
                    event.stop_propagation();
                }
                _ => {
                    let before = search.text();
                    if search.handle_edit_key(code, modifiers) {
                        if search.text() != before {
                            selected.set(0);
                            scroll_offset.set(0);
                        }
                        event.stop_propagation();
                    }
                }
            }
        }
    });

    let keybinding_runtime = hooks
        .try_use_context::<crate::keybindings::keybinding_context::KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    // CC `ConfigurableShortcutHint action="confirm:no" context="Settings"
    // fallback="Esc"` in the Language submenu footer (`Config.tsx:2003-2012`),
    // i.e. `useShortcutDisplay`. The port builds the footer as one string, so
    // the hook runs here rather than in a hint component.
    let settings_cancel_shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        &mut hooks,
        "confirm:no",
        crate::keybindings::types::ContextName::Settings,
        "Esc",
    );
    // CC's Theme submenu footer resolves `confirm:no` in Confirmation
    // (`Config.tsx:1816-1821`), unlike the Language footer's Settings.
    let confirmation_cancel_shortcut =
        crate::keybindings::use_shortcut_display::use_shortcut_display(
            &mut hooks,
            "confirm:no",
            crate::keybindings::types::ContextName::Confirmation,
            "Esc",
        );
    let mounted_after_settings = props.mounted_after_settings;
    crate::keybindings::use_keybinding::use_keybinding(
        &mut hooks,
        keybinding_runtime.clone(),
        "confirm:no",
        crate::keybindings::types::ContextName::Settings,
        move || {
            submenu.get().is_none()
                && !is_search_mode.get()
                && !header_focused
                && !mounted_after_settings
        },
        {
            let handles = handles.clone();
            // CC `:1557-1565` `handleEscape`: revert only after a change, so
            // opening and closing writes nothing, then dismiss.
            move || {
                if is_dirty.get() {
                    let snapshot = RevertSnapshot {
                        initial_config: initial_config.read().clone(),
                        initial_local_settings: initial_local_settings.read().clone(),
                        initial_user_settings: initial_user_settings.read().clone(),
                        initial_app_state: initial_app_state.read().clone(),
                        initial_user_msg_opt_in: initial_user_msg_opt_in.get(),
                        initial_theme_setting: initial_theme_setting.get(),
                    };
                    revert_changes(&handles, &snapshot);
                }
                pending_result.set(Some(config_dialog_dismissed()));
                true
            }
        },
    );
    crate::keybindings::use_keybinding::use_keybinding(
        &mut hooks,
        keybinding_runtime.clone(),
        "settings:close",
        crate::keybindings::types::ContextName::Settings,
        move || submenu.get().is_none() && !is_search_mode.get() && !header_focused,
        move || {
            // CC `Config.tsx:1293-1455` `handleSaveAndClose`: every change is
            // already persisted, so Enter only reports them.
            let changes = changes.read();
            let config = global_config.read();
            let initial = initial_config.read();
            let output_style = current_output_style.read();
            let initial_style = initial_output_style.read();
            let language = current_language.read();
            let initial_lang = initial_language.read();
            let settings = settings_data.read();
            let initial_settings = initial_settings_data.read();
            let lines = config_close_summary(&CloseSummaryState {
                changes: &changes,
                config: &config,
                initial_config: &initial,
                output_style: &output_style,
                initial_output_style: &initial_style,
                language: language.as_deref(),
                initial_language: initial_lang.as_deref(),
                auto_updates_channel: settings.auto_updates_channel.as_deref(),
                initial_auto_updates_channel: initial_settings.auto_updates_channel.as_deref(),
            });
            // CC `:1451-1455`.
            pending_result.set(Some(if lines.is_empty() {
                config_dialog_dismissed()
            } else {
                crate::types::command::LocalCommandUiDone {
                    result: Some(lines.join("\n")),
                    ..Default::default()
                }
            }));
            true
        },
    );
    crate::keybindings::use_keybinding::use_keybinding(
        &mut hooks,
        keybinding_runtime.clone(),
        "settings:search",
        crate::keybindings::types::ContextName::Settings,
        move || submenu.get().is_none() && !is_search_mode.get() && !header_focused,
        move || {
            let mut search = search;
            is_search_mode.set(true);
            search.clear();
            true
        },
    );
    crate::keybindings::use_keybinding::use_keybinding(
        &mut hooks,
        keybinding_runtime.clone(),
        "select:previous",
        crate::keybindings::types::ContextName::Settings,
        move || submenu.get().is_none() && !is_search_mode.get() && !header_focused,
        {
            let handles = handles.clone();
            move || {
                // CC `:1701-1712`: both branches clear the thinking warning (the
                // second through `moveSelection`, `:1689-1690`).
                handles.set_thinking_warning(false);
                let selected_index = selected.get();
                if selected_index == 0 {
                    is_search_mode.set(true);
                    scroll_offset.set(0);
                } else {
                    let next = selected_index - 1;
                    selected.set(next);
                    if next < scroll_offset.get() {
                        scroll_offset.set(next);
                    }
                }
                true
            }
        },
    );
    crate::keybindings::use_keybinding::use_keybinding(
        &mut hooks,
        keybinding_runtime.clone(),
        "select:next",
        crate::keybindings::types::ContextName::Settings,
        move || submenu.get().is_none() && !is_search_mode.get() && !header_focused,
        {
            let handles = handles.clone();
            move || {
                // CC `moveSelection` (`:1689-1690`).
                handles.set_thinking_warning(false);
                let query = search.text().to_lowercase();
                let count = handles
                    .rows()
                    .iter()
                    .filter(|item| item_matches_query(item, &query))
                    .count();
                let current = selected.get();
                if current + 1 < count {
                    let next = current + 1;
                    selected.set(next);
                    if next >= scroll_offset.get() + max_vis {
                        scroll_offset.set(next - max_vis + 1);
                    }
                }
                true
            }
        },
    );
    crate::keybindings::use_keybinding::use_keybinding(
        &mut hooks,
        keybinding_runtime.clone(),
        "select:accept",
        crate::keybindings::types::ContextName::Settings,
        move || submenu.get().is_none() && !is_search_mode.get() && !header_focused,
        {
            let handles = handles.clone();
            move || {
                toggle_setting(
                    &handles,
                    &search.text().to_lowercase(),
                    selected.get(),
                    submenu,
                    tabs_hidden_request,
                );
                true
            }
        },
    );
    hooks.use_propagated_terminal_events({
        let handles = handles.clone();
        move |event| match event.event() {
            TerminalEvent::Key(KeyEvent {
                code,
                kind,
                modifiers,
                ..
            }) if *kind != KeyEventKind::Release => {
                // CC :1737 `if (showSubmenu !== null) return`: every submenu
                // owns its keys.
                if submenu.get().is_some() {
                    return;
                }

                if header_focused {
                    // The Tabs header row owns navigation while focused.
                    return;
                }

                // Search mode is owned by the earlier propagation hook so it
                // commits focus changes before configurable actions run.
                if is_search_mode.get() {
                    return;
                }

                // List mode
                match code {
                    // CC :1761-1765: Left/Right/Tab run `toggleSetting()`,
                    // the same function as select:accept (Space). Shift+Tab
                    // is `tab` to Ink (parse-keypress.ts:405 `[Z`), BackTab
                    // to crossterm.
                    KeyCode::Tab | KeyCode::BackTab | KeyCode::Right | KeyCode::Left => {
                        toggle_setting(
                            &handles,
                            &search.text().to_lowercase(),
                            selected.get(),
                            submenu,
                            tabs_hidden_request,
                        );
                        event.stop_propagation();
                    }
                    // CC :1770 `if (e.ctrl || e.meta) return`, leaving the
                    // key to other handlers; Ink's meta is Alt, as in
                    // iocraft's use_input.
                    _ if modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => {}
                    // Maps to: CC line 1772-1775 — printable char enters search
                    KeyCode::Char(c) if *c != ' ' && *c != 'j' && *c != 'k' && *c != '/' => {
                        let mut search = search;
                        is_search_mode.set(true);
                        search.set(c.to_string());
                        event.stop_propagation();
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    });

    // The provider's palette, which a Theme submenu preview has already
    // switched for the whole app.
    let theme = *hooks.use_context::<theme::Theme>();

    // Rebuild visible list — filtered by search query
    // Maps to: CC Config.tsx filteredSettingsItems (line 1250-1258)
    let search_query = search.text();
    let query = search_query.to_lowercase();
    let rows = handles.rows();
    let visible: Vec<(usize, SettingItem)> = rows
        .iter()
        .enumerate()
        .filter(|(_, item)| item_matches_query(item, &query))
        .map(|(i, item)| (i, item.clone()))
        .collect();
    let count = visible.len();
    let ofs = scroll_offset.get();
    let end = (ofs + max_vis).min(count);
    let has_above = ofs > 0;
    let has_below = end < count;

    let is_search_focused = is_search_mode.get() && !header_focused;

    let content = if let Some(active_submenu) = submenu.get() {
        // The Model and OutputStyle footers (CC :1848-1858, :1964-1974):
        // `<KeyboardShortcutHint shortcut="Enter" action="confirm" />` and
        // confirm:no in the Confirmation context.
        let confirm_footer = format!("Enter to confirm · {confirmation_cancel_shortcut} to cancel");
        if active_submenu == SettingsSubmenu::Theme {
            // Maps to: CC `Config.tsx:1796-1825`. The picker owns its keys and
            // the preview; selecting saves through the provider (`setTheme`).
            // The footer is `<Text dimColor italic><Byline>…` as one inactive
            // line, like the Language footer.
            let theme_select = theme_control.clone();
            let theme_handles = handles.clone();
            let footer = format!("Enter to select · {confirmation_cancel_shortcut} to cancel");
            element! {
                View(flex_direction: FlexDirection::Column) {
                    ThemePicker(
                        on_theme_select: move |setting: ThemeSetting| {
                            // CC `:1799-1804`.
                            theme_handles.mark_dirty();
                            theme_select.set_theme_setting(setting);
                            submenu.set(None);
                            tabs_hidden_request.set(Some(false));
                        },
                        on_cancel: move |_| {
                            submenu.set(None);
                            tabs_hidden_request.set(Some(false));
                        },
                        hide_esc_to_cancel: true,
                        skip_exit_handling: true,
                    )
                    View {
                        Text(content: footer, color: theme.inactive, italic: true)
                    }
                }
            }
            .into_any()
        } else if active_submenu == SettingsSubmenu::Model {
            // CC `Config.tsx:1826-1858`: `initial={mainLoopModel}` (the row,
            // `:949`, shows `'Default (recommended)'` for null), no
            // `skipSettingsWrite`; selecting runs `onChangeMainModelConfig`.
            let initial = rows
                .iter()
                .find(|item| item.id == active_submenu.setting_id())
                .map(|item| model_value_for_display(&item.display_value()))
                .filter(|value| value != model::MODEL_NO_PREFERENCE);
            let model_handles = handles.clone();
            let show_fast_mode_notice = crate::utils::fast_mode::is_fast_mode_enabled()
                && is_fast_mode
                && crate::utils::fast_mode::is_fast_mode_supported_by_model(initial.as_deref())
                && crate::utils::fast_mode::is_fast_mode_available();
            element! {
                ContextProvider(value: Context::owned(theme)) {
                    View(flex_direction: FlexDirection::Column) {
                        ModelPicker(
                            initial: initial,
                            show_fast_mode_notice: show_fast_mode_notice,
                            on_select: move |(model, _effort): (Option<String>, Option<ModelEffortLevel>)| {
                                // CC `:1830-1835`.
                                model_handles.mark_dirty();
                                apply_main_model_change(&model_handles, model);
                                submenu.set(None);
                                tabs_hidden_request.set(Some(false));
                            },
                            on_cancel: move |_| {
                                submenu.set(None);
                                tabs_hidden_request.set(Some(false));
                            },
                        )
                        // CC :1848-1858, one inactive line like the Language
                        // footer.
                        Text(content: confirm_footer, color: theme.inactive)
                    }
                }
            }
            .into_any()
        } else if active_submenu == SettingsSubmenu::TeammateModel {
            // CC `Config.tsx:1860-1913`: a ModelPicker that writes no
            // settings, starting from `teammateDefaultModel ?? null`.
            let initial = global_config
                .read()
                .teammate_default_model
                .clone()
                .flatten();
            let teammate_handles = handles.clone();
            element! {
                ContextProvider(value: Context::owned(theme)) {
                    View(flex_direction: FlexDirection::Column) {
                        ModelPicker(
                            initial: initial,
                            skip_settings_write: true,
                            header_text: Some(TEAMMATE_MODEL_HEADER.to_string()),
                            on_select: move |(model, _effort): (Option<String>, Option<ModelEffortLevel>)| {
                                submenu.set(None);
                                tabs_hidden_request.set(Some(false));
                                // First open, then Enter from unset: the
                                // picker highlights Default (null), and
                                // confirming would switch the Opus fallback
                                // to following the leader. A no-op
                                // (`:1869-1877`).
                                if teammate_handles.global_config.read().teammate_default_model.is_none()
                                    && model.is_none()
                                {
                                    return;
                                }
                                teammate_handles.mark_dirty();
                                let saved = model.clone();
                                save_global_config_logged(move |config| {
                                    config.teammate_default_model = Some(saved.clone());
                                });
                                let shown = model.clone();
                                teammate_handles.refresh_global_config(move |config| {
                                    config.teammate_default_model = Some(shown);
                                });
                                let display = items::teammate_model_display_string(Some(model.as_deref()));
                                teammate_handles
                                    .update_changes(|changes| changes.set("teammateDefaultModel", display));
                            },
                            on_cancel: move |_| {
                                submenu.set(None);
                                tabs_hidden_request.set(Some(false));
                            },
                        )
                        Text(content: confirm_footer, color: theme.inactive)
                    }
                }
            }
            .into_any()
        } else if active_submenu == SettingsSubmenu::ExternalIncludes {
            // CC `Config.tsx:1914-1934`. The dialog's choice writes the
            // current project's approval (CC's dialog writes it itself; the
            // port's dialog reports the choice, and the write is the setup
            // screen's). No `isDirty`, no `changes`.
            let footer = format!(
                "Enter to confirm · {confirmation_cancel_shortcut} to disable external includes"
            );
            let includes = external_claude_md_includes.read().clone();
            element! {
                ContextProvider(value: Context::owned(theme)) {
                    View(flex_direction: FlexDirection::Column) {
                        crate::components::claude_md_external_includes_dialog::ClaudeMdExternalIncludesDialog(
                            external_includes: includes,
                            on_done: move |choice| {
                                crate::interactive_helpers::apply_claude_md_external_includes_choice(choice);
                                submenu.set(None);
                                tabs_hidden_request.set(Some(false));
                            },
                        )
                        Text(content: footer, color: theme.inactive)
                    }
                }
            }
            .into_any()
        } else if active_submenu == SettingsSubmenu::OutputStyle {
            // Maps to: CC `Config.tsx:1935-1975`. The picker owns its keys and
            // starts from `currentOutputStyle`.
            let initial_style = current_output_style.read().clone();
            let style_handles = handles.clone();
            element! {
                View(flex_direction: FlexDirection::Column) {
                    OutputStylePicker(
                        initial_style: initial_style,
                        on_complete: move |style: String| {
                            // CC `:1939-1948`.
                            style_handles.mark_dirty();
                            update_settings_logged(
                                crate::utils::settings::SettingSource::Local,
                                &[("outputStyle", serde_json::Value::String(style.clone()))],
                            );
                            let mut current_output_style = current_output_style;
                            current_output_style.set(style);
                            submenu.set(None);
                            tabs_hidden_request.set(Some(false));
                        },
                        on_cancel: move |_| {
                            submenu.set(None);
                            tabs_hidden_request.set(Some(false));
                        },
                    )
                    Text(content: confirm_footer, color: theme.inactive)
                }
            }
            .into_any()
        } else if active_submenu == SettingsSubmenu::Language {
            // Maps to: CC `Config.tsx`:1976-2014.
            let initial_language = current_language.read().clone();
            // CC :2003-2012 `<Text dimColor><Byline><KeyboardShortcutHint
            // shortcut="Enter" action="confirm" /><ConfigurableShortcutHint
            // action="confirm:no" context="Settings" …/></Byline></Text>`,
            // as one ThemedText: the design-system hints render an inherited
            // dimColor as SGR dim rather than the `inactive` foreground.
            let footer = format!("Enter to confirm · {settings_cancel_shortcut} to cancel");
            let language_handles = handles.clone();

            element! {
                ContextProvider(value: Context::owned(theme)) {
                    View(flex_direction: FlexDirection::Column) {
                        LanguagePicker(
                            initial_language: initial_language,
                            on_complete: move |language: Option<String>| {
                                // CC `:1980-1989`; no language unsets the key.
                                language_handles.mark_dirty();
                                update_settings_logged(
                                    crate::utils::settings::SettingSource::User,
                                    &[(
                                        "language",
                                        language
                                            .clone()
                                            .map_or(serde_json::Value::Null, serde_json::Value::String),
                                    )],
                                );
                                let mut current_language = current_language;
                                current_language.set(language);
                                submenu.set(None);
                                tabs_hidden_request.set(Some(false));
                            },
                            on_cancel: move |_| {
                                submenu.set(None);
                                tabs_hidden_request.set(Some(false));
                            },
                        )
                        Text(content: footer, color: theme.inactive)
                    }
                }
            }
            .into_any()
        } else if active_submenu == SettingsSubmenu::ChannelDowngrade {
            // Maps to: CC `Config.tsx:2079-2116`. Either choice moves the row
            // to stable; `stay` also pins `minimumVersion` to this version.
            let downgrade_handles = handles.clone();
            element! {
                ChannelDowngradeDialog(
                    current_version: product::VERSION.to_string(),
                    on_choice: move |choice: ChannelDowngradeChoice| {
                        submenu.set(None);
                        tabs_hidden_request.set(Some(false));
                        if choice == ChannelDowngradeChoice::Cancel {
                            return;
                        }
                        downgrade_handles.mark_dirty();
                        let minimum_version = (choice == ChannelDowngradeChoice::Stay)
                            .then(|| product::VERSION.to_string());
                        // CC `:2093-2105`: `minimumVersion` only for `stay`.
                        let mut updates = vec![("autoUpdatesChannel", serde_json::json!("stable"))];
                        if let Some(version) = minimum_version.as_ref() {
                            updates.push(("minimumVersion", serde_json::json!(version)));
                        }
                        update_settings_logged(
                            crate::utils::settings::SettingSource::User,
                            &updates,
                        );
                        downgrade_handles.update_settings_data(move |settings| {
                            settings.auto_updates_channel = Some("stable".to_string());
                            if minimum_version.is_some() {
                                settings.minimum_version = minimum_version;
                            }
                        });
                    },
                )
            }
            .into_any()
        } else {
            // Maps to: CC `Config.tsx:2015-2078` (EnableAutoUpdates). An
            // environment variable leaves only its message (:2025-2038);
            // otherwise the Select re-enables updates on the chosen channel.
            // The port has no `development` reason here (see
            // `auto_updates_disabled_env_var`).
            let body = match auto_updates_disabled_env_var() {
                Some(env_var) => vec![
                    element! {
                        Text(
                            content: "Auto-updates are controlled by an environment variable and cannot be changed here.".to_string(),
                            wrap: TextWrap::Wrap,
                        )
                    }
                    .into_any(),
                    element! {
                        Text(
                            content: format!("Unset {env_var} to re-enable auto-updates."),
                            color: theme.inactive,
                            wrap: TextWrap::Wrap,
                        )
                    }
                    .into_any(),
                ],
                None => {
                    let enable_handles = handles.clone();
                    vec![
                    element! {
                        EnableAutoUpdatesSelect(on_change: move |channel: String| {
                            // CC `:2051-2074`.
                            enable_handles.mark_dirty();
                            submenu.set(None);
                            tabs_hidden_request.set(Some(false));
                            save_global_config_logged(|config| config.auto_updates = Some(true));
                            enable_handles.refresh_global_config(|config| config.auto_updates = Some(true));
                            update_settings_logged(
                                crate::utils::settings::SettingSource::User,
                                &[
                                    ("autoUpdatesChannel", serde_json::json!(channel.clone())),
                                    ("minimumVersion", serde_json::Value::Null),
                                ],
                            );
                            enable_handles.update_settings_data(move |settings| {
                                settings.auto_updates_channel = Some(channel);
                                settings.minimum_version = None;
                            });
                        })
                    }
                    .into_any(),
                    ]
                }
            };
            element! {
                Dialog(
                    title: "Enable Auto-Updates".to_string(),
                    on_cancel: move |_| {
                        submenu.set(None);
                        tabs_hidden_request.set(Some(false));
                    },
                    hide_border: true,
                    hide_input_guide: true,
                ) {
                    #(body)
                }
            }
            .into_any()
        }
    } else {
        // CC :2118-2122 `<Box flexDirection="column" gap={1}
        // marginY={insideModal ? undefined : 1}>`.
        let margin_y = if inside_modal { 0u32 } else { 1u32 };
        element! {
            View(flex_direction: FlexDirection::Column, gap: 1, margin_top: margin_y, margin_bottom: margin_y) {
            // Maps to: CC Config.tsx:2123-2129 — `<SearchBox query isFocused
            // isTerminalFocused cursorOffset placeholder="Search settings…" />`,
            // the same component LogSelector and the plugin menus mount. A
            // direct child of the column, it stretches to Config's full width.
            crate::components::search_box::SearchBox(
                query: search_query.clone(),
                placeholder: Some(PLACEHOLDER.to_string()),
                is_focused: is_search_focused,
                is_terminal_focused: is_terminal_focused,
                cursor_offset: Some(search.offset()),
            )

            // CC :2130-2238 `<Box flexDirection="column">`: the empty-result
            // line, or the scroll hints around the visible rows.
            View(flex_direction: FlexDirection::Column) {
            // Maps to: CC "↑ N more above"
            #(if has_above {
                Some(element! {
                    Text(
                        content: format!("  ↑ {} more above", ofs),
                        color: theme.inactive,
                    )
                })
            } else {
                None
            })

            // Maps to official empty search result copy.
            #(if count == 0 {
                Some(element! {
                    Text(
                        content: format!("No settings match \"{}\"", search_query),
                        color: theme.inactive,
                        italic: true,
                    )
                })
            } else {
                None
            })

            // Visible items — slice(scrollOffset, scrollOffset + maxVisible)
            #(visible[ofs..end].iter().enumerate().map(|(vi, (_, item))| {
                let t = theme;
                let actual_idx = ofs + vi;
                // Maps to: CC line 2146-2149 — isSelected requires
                // !headerFocused && !isSearchMode.
                let is_sel = actual_idx == selected.get() && !header_focused && !is_search_mode.get();
                let row_color = if is_sel { Some(t.suggestion) } else { None };
                let pointer = if is_sel { POINTER } else { " " };
                let (val_text, val_dimmed) = item_display_parts(item);
                let val_color = row_color;
                // CC `:2185-2192`: `<Text color><NotifChannelLabel /></Text>`,
                // its suffix a nested `<Text dimColor>`.
                let value = match val_dimmed {
                    Some(dimmed) => {
                        let colored = |content: MixedTextContent| match val_color {
                            Some(color) => content.color(color),
                            None => content,
                        };
                        let contents = vec![
                            colored(MixedTextContent::new(val_text.clone())),
                            colored(MixedTextContent::new(dimmed)).dim(),
                        ];
                        element! { MixedText(contents: contents) }.into_any()
                    }
                    None => element! { Text(content: val_text.clone(), color: val_color) }.into_any(),
                };
                let disabled_reason = (item.id == "autoUpdatesChannel" && val_text == "disabled")
                    .then(|| format!("({})", auto_updates_disabled_reason_label()));
                // CC `:2168-2175`: after the boolean, on its line.
                let thinking_warning = (item.id == "thinkingEnabled" && show_thinking_warning.get())
                    .then_some(THINKING_WARNING);

                // Maps to: CC Config.tsx line 2153-2227
                let label_col = LABEL_WIDTH as usize - 2; // minus pointer prefix
                // CC `:2155-2158` `<Text color>{pointer} {setting.label}</Text>`;
                // a rendered label (apiKey's) keeps its bold segment.
                let label = match &item.label {
                    items::SettingLabel::Text(text) => element! {
                        Text(
                            content: format!("{} {:<width$}", pointer, text, width = label_col),
                            color: row_color,
                        )
                    }
                    .into_any(),
                    items::SettingLabel::Node { segments, .. } => {
                        let contents = std::iter::once((format!("{pointer} "), false))
                            .chain(segments.iter().cloned())
                            .map(|(text, bold)| {
                                let content = MixedTextContent::new(text);
                                let content = if bold { content.weight(Weight::Bold) } else { content };
                                match row_color {
                                    Some(color) => content.color(color),
                                    None => content,
                                }
                            })
                            .collect::<Vec<_>>();
                        element! { MixedText(contents: contents) }.into_any()
                    }
                };
                element! {
                    View(flex_direction: FlexDirection::Row) {
                        View(width: LABEL_WIDTH) {
                            #(label)
                        }
                        View(flex_direction: FlexDirection::Column) {
                            View(flex_direction: FlexDirection::Row) {
                                #(value)
                                #(thinking_warning.map(|warning| element! {
                                    Text(content: warning, color: t.warning, wrap: TextWrap::Wrap)
                                }))
                            }
                            #(disabled_reason.map(|reason| element! {
                                Text(content: reason, color: t.inactive)
                            }))
                        }
                    }
                }
            }))

            // Maps to: CC "↓ N more below"
            #(if has_below {
                Some(element! {
                    Text(
                        content: format!("  ↓ {} more below", count - end),
                        color: theme.inactive,
                    )
                })
            } else {
                None
            })
            }

            // Maps to official Config footer by focus mode (CC :2239-2294).
            Text(
                content: if header_focused {
                    "←/→ tab switch · ↓ return · Esc close"
                } else if is_search_mode.get() {
                    "Type to filter · Enter/↓ select · ↑ tabs · Esc clear"
                } else {
                    "Space change · Enter save · / search · Esc cancel"
                },
                color: theme.inactive,
            )
        }
        }
        .into_any()
    };

    // CC :1789-1795: the root Box is `width="100%"`. CC's Tab is a row Box
    // measured at most the pane's content width, and CC's yoga resolves the
    // percentage against that available width (native-ts/yoga-layout
    // index.ts:1220 `let width = availableWidth`, :1352-1356 `ownerW`), so
    // Config — and the search box stretched across it — spans the pane,
    // where the permission tabs, with no percentage, follow their content.
    // The port's Settings tab container is a column, which stretches Config
    // anyway; the root keeps the width wherever the parent is a row or
    // shrinks to its content.
    element! {
        View(flex_direction: FlexDirection::Column, width: 100pct) {
            #(content)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::build_profile::BuildAudience;
    use crate::utils::config::GlobalConfig;
    use crate::utils::settings::types::SettingsJson;
    use crate::utils::test_env::{
        AudienceOverrideGuard, EnvVarGuard, IsolatedModelOptions, TEST_ENV_LOCK, TestEnvLock,
        audience_tests,
    };
    use crate::utils::test_render::{KeyBatch, play_keys};
    use crate::utils::theme::{self, ThemeName};
    use futures::StreamExt;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::SystemTime;

    fn bold(value: &str) -> String {
        chalk::Chalk::new().bold().apply(value)
    }

    fn summary_for(
        changes: &ConfigChanges,
        config: &GlobalConfig,
        initial_config: &GlobalConfig,
    ) -> Vec<String> {
        config_close_summary(&CloseSummaryState {
            changes,
            config,
            initial_config,
            output_style: "default",
            initial_output_style: "default",
            language: None,
            initial_language: None,
            auto_updates_channel: None,
            initial_auto_updates_channel: None,
        })
    }

    /// CC `Config.tsx:1301-1450`: `changes` in insertion order first, then the
    /// fixed comparisons in their own order, with their own wording.
    #[test]
    fn config_close_summary_lists_changes_then_the_fixed_comparisons_in_order() {
        let initial = GlobalConfig {
            auto_compact_enabled: Some(true),
            terminal_progress_bar_enabled: Some(true),
            show_status_in_terminal_tab: None,
            preferred_notif_channel: Some("auto".to_string()),
            ..GlobalConfig::default()
        };
        let config = GlobalConfig {
            auto_compact_enabled: Some(false),
            terminal_progress_bar_enabled: Some(false),
            show_status_in_terminal_tab: Some(true),
            preferred_notif_channel: Some("kitty".to_string()),
            ..initial.clone()
        };
        let mut changes = ConfigChanges::default();
        changes.set("verbose", "true");
        changes.set("defaultPermissionMode", "plan");

        assert_eq!(
            summary_for(&changes, &config, &initial),
            vec![
                format!("Set verbose to {}", bold("true")),
                format!("Set defaultPermissionMode to {}", bold("plan")),
                format!("Set notifications to {}", bold("kitty")),
                "Disabled auto-compact".to_string(),
                "Disabled terminal progress bar".to_string(),
                "Enabled terminal tab status".to_string(),
            ]
        );
    }

    /// CC lists only some rows: a change to a row outside `changes` and the
    /// fixed comparisons closes as "dismissed".
    #[test]
    fn config_close_summary_omits_rows_cc_does_not_report() {
        let initial = GlobalConfig::default();
        let config = GlobalConfig {
            file_checkpointing_enabled: Some(false),
            pr_status_footer_enabled: Some(false),
            claude_in_chrome_default_enabled: Some(false),
            expand_thinking: Some(false),
            ..GlobalConfig::default()
        };
        assert!(summary_for(&ConfigChanges::default(), &config, &initial).is_empty());
    }

    /// CC compares the raw `globalConfig.editorMode`, not the row's display:
    /// a legacy 'emacs' (shown as 'normal') switched to 'normal' is a change.
    /// `remoteControlAtStartup` from unset to false is one too.
    #[test]
    fn config_close_summary_compares_raw_config_values_like_cc() {
        let initial = GlobalConfig {
            editor_mode: Some("emacs".to_string()),
            ..GlobalConfig::default()
        };
        let config = GlobalConfig {
            editor_mode: Some("normal".to_string()),
            remote_control_at_startup: Some(false),
            ..GlobalConfig::default()
        };
        assert_eq!(
            summary_for(&ConfigChanges::default(), &config, &initial),
            vec![
                format!("Set editor mode to {}", bold("normal")),
                "Disabled Remote Control for all sessions".to_string(),
            ]
        );
    }

    /// CC `:231`: `{ ...prev, [key]: value }` keeps an existing key in place;
    /// `onChangeMainModelConfig` moves `model` last (`:328-331`).
    #[test]
    fn config_changes_keep_js_object_insertion_order() {
        let mut changes = ConfigChanges::default();
        changes.set("model", "Sonnet");
        changes.set("Fast mode", "ON");
        changes.set("model", "Opus");
        assert_eq!(
            changes.0,
            vec![
                ("model".to_string(), "Opus".to_string()),
                ("Fast mode".to_string(), "ON".to_string()),
            ]
        );
        changes.set_last("model", "Haiku");
        assert_eq!(
            changes.0,
            vec![
                ("Fast mode".to_string(), "ON".to_string()),
                ("model".to_string(), "Haiku".to_string()),
            ]
        );
        assert!(changes.remove("Fast mode"));
        assert!(!changes.remove("Fast mode"));
    }

    #[test]
    fn config_default_permission_mode_uses_official_display_titles() {
        let mut item = items::default_items()
            .into_iter()
            .find(|item| item.id == "defaultPermissionMode")
            .expect("default permission mode row should exist");

        assert_eq!(item_display_value(&item), "Default");
        item.toggle();
        assert_eq!(item_display_value(&item), "Plan Mode");
        item.toggle();
        assert_eq!(item_display_value(&item), "Accept edits");
        item.toggle();
        assert_eq!(item_display_value(&item), "Don't Ask");
    }

    #[component]
    fn ConfigHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        use crate::components::design_system::theme_provider::{ThemeProvider, ThemeSaveHandler};
        let keybinding_runtime =
            crate::keybindings::keybinding_provider_setup::use_keybinding_setup(
                &mut hooks,
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings(),
            );
        element! {
            ContextProvider(value: Context::owned(keybinding_runtime)) {

                // Config always renders under the root ThemeProvider, whose
                // preview the Theme submenu drives.
                ThemeProvider(
                    initial_state: Some(ThemeSetting::Named(ThemeName::Dark)),
                    on_theme_save: Some(std::sync::Arc::new(|_| {}) as ThemeSaveHandler),
                ) {
                    crate::state::app_state::AppStateProvider(
                        children: crate::state::app_state::ProviderChildren::new(|| element! {
                            Config(max_visible: Some(12u32), header_focused: false)
                        }.into_any()),
                    )
                }
            }
        }
    }

    #[component]
    fn ConfigRemappedAcceptHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let current_theme = *theme::current();
        let mut bindings = crate::keybindings::default_bindings::default_bindings();
        bindings.push(crate::keybindings::types::ParsedBinding {
            chord: crate::keybindings::parser::parse_chord("space"),
            action: None,
            context: crate::keybindings::types::ContextName::Settings,
        });
        bindings.push(crate::keybindings::types::ParsedBinding {
            chord: crate::keybindings::parser::parse_chord("f4"),
            action: Some("select:accept".to_string()),
            context: crate::keybindings::types::ContextName::Settings,
        });
        let keybinding_runtime =
            crate::keybindings::keybinding_provider_setup::use_keybinding_setup(
                &mut hooks,
                crate::keybindings::keybinding_context::KeybindingRuntime::new(bindings),
            );
        element! {
            ContextProvider(value: Context::owned(keybinding_runtime)) {

                ContextProvider(value: Context::owned(current_theme)) {
                    crate::state::app_state::AppStateProvider(
                        children: crate::state::app_state::ProviderChildren::new(|| element! {
                            Config(max_visible: Some(12u32), header_focused: false)
                        }.into_any()),
                    )
                }
            }
        }
    }

    #[component]
    fn ConfigRuntimeDisplayHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let current_theme = *theme::current();
        let keybinding_runtime =
            crate::keybindings::keybinding_provider_setup::use_keybinding_setup(
                &mut hooks,
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings(),
            );
        let test_store = hooks.use_const(|| {
            let mut settings = SettingsJson::default();
            settings.prefers_reduced_motion = Some(true);
            let mut initial = crate::state::app_state_store::AppState::default();
            initial.settings = Arc::new(settings);
            crate::state::store::AppStore::new(initial, None)
        });

        element! {
            ContextProvider(value: Context::owned(keybinding_runtime)) {

                ContextProvider(value: Context::owned(current_theme)) {
                    crate::state::app_state::AppStateProvider(
                        prebuilt_store: Some(test_store.clone()),
                        children: crate::state::app_state::ProviderChildren::new(|| element! {
                            Config(max_visible: Some(12u32), header_focused: false)
                        }.into_any()),
                    )
                }
            }
        }
    }

    #[component]
    fn ConfigRuntimeDisplaySpinnerHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let current_theme = *theme::current();
        let keybinding_runtime =
            crate::keybindings::keybinding_provider_setup::use_keybinding_setup(
                &mut hooks,
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings(),
            );
        let test_store = hooks.use_const(|| {
            let mut settings = SettingsJson::default();
            settings.prefers_reduced_motion = Some(false);
            let mut initial = crate::state::app_state_store::AppState::default();
            initial.settings = Arc::new(settings);
            crate::state::store::AppStore::new(initial, None)
        });

        element! {
            ContextProvider(value: Context::owned(keybinding_runtime)) {

                ContextProvider(value: Context::owned(current_theme)) {
                    crate::state::app_state::AppStateProvider(
                        prebuilt_store: Some(test_store.clone()),
                        children: crate::state::app_state::ProviderChildren::new(|| element! {
                            View(flex_direction: FlexDirection::Column) {
                                Config(max_visible: Some(4u32), header_focused: false)
                                crate::components::spinner::SpinnerWithVerb(message: "Thinking".to_string())
                            }
                        }.into_any()),
                    )
                }
            }
        }
    }

    #[component]
    fn ConfigPromptFooterHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let current_theme = *theme::current();
        let keybinding_runtime =
            crate::keybindings::keybinding_provider_setup::use_keybinding_setup(
                &mut hooks,
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings(),
            );
        let test_store = hooks.use_const(|| {
            let mut initial = crate::state::app_state_store::AppState::default();
            initial.verbose = false;
            crate::state::store::AppStore::new(initial, None)
        });
        // CC: Notifications derives tokenUsage from its messages prop
        // (Notifications.tsx:80-83), not from AppState.
        let messages = hooks.use_const(|| {
            Arc::new(vec![crate::types::message::Message::Assistant(
                crate::types::message::AssistantMessage {
                    uuid: uuid::Uuid::new_v4().to_string(),
                    timestamp: chrono::Utc::now(),
                    content: vec![crate::types::message::AssistantContent::Text("hi".into())],
                    model: Some("claude".into()),
                    stop_reason: None,
                    usage: Some(crate::types::message::TokenUsage {
                        input_tokens: 40,
                        output_tokens: 2,
                        ..Default::default()
                    }),
                },
            )])
        });

        element! {
            ContextProvider(value: Context::owned(keybinding_runtime)) {

                ContextProvider(value: Context::owned(current_theme)) {
                    crate::state::app_state::AppStateProvider(
                        prebuilt_store: Some(test_store.clone()),
                        children: crate::state::app_state::ProviderChildren::new(move || element! {
                            View(flex_direction: FlexDirection::Column) {
                                Config(max_visible: Some(8u32), header_focused: false)
                                crate::components::prompt_input::notifications::Notifications(
                                    messages: messages.clone(),
                                    suppressed: false,
                                    inline: true,
                                )
                            }
                        }.into_any()),
                    )
                }
            }
        }
    }

    #[component]
    fn ConfigSettingsOverrideHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let current_theme = *theme::current();
        let keybinding_runtime =
            crate::keybindings::keybinding_provider_setup::use_keybinding_setup(
                &mut hooks,
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings(),
            );
        // Maps to: CC TEST_GLOBAL_CONFIG_FOR_TESTING injection under
        // NODE_ENV=test — getGlobalConfig()-equivalent reads see this override.
        let mut global_config = GlobalConfig::default();
        global_config.auto_compact_enabled = Some(false);
        crate::utils::config::set_test_global_config(Some(global_config));
        let mut settings = SettingsJson::default();
        settings.spinner_tips_enabled = Some(false);
        settings.prefers_reduced_motion = Some(true);
        let test_store = hooks.use_const(move || {
            let mut initial = crate::state::app_state_store::AppState::default();
            initial.settings = Arc::new(settings);
            crate::state::store::AppStore::new(initial, None)
        });

        element! {
            ContextProvider(value: Context::owned(keybinding_runtime)) {

                ContextProvider(value: Context::owned(current_theme)) {
                    crate::state::app_state::AppStateProvider(
                        prebuilt_store: Some(test_store.clone()),
                        children: crate::state::app_state::ProviderChildren::new(|| element! {
                            Config(max_visible: Some(12u32), header_focused: false)
                        }.into_any()),
                    )
                }
            }
        }
    }

    #[component]
    fn ConfigAutoUpdatesDisabledHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let current_theme = *theme::current();
        let keybinding_runtime =
            crate::keybindings::keybinding_provider_setup::use_keybinding_setup(
                &mut hooks,
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings(),
            );
        let mut global_config = GlobalConfig::default();
        global_config.auto_updates = Some(false);
        crate::utils::config::set_test_global_config(Some(global_config));
        let settings = SettingsJson::default();
        let test_store = hooks.use_const(move || {
            let mut initial = crate::state::app_state_store::AppState::default();
            initial.settings = Arc::new(settings);
            crate::state::store::AppStore::new(initial, None)
        });

        element! {
            ContextProvider(value: Context::owned(keybinding_runtime)) {

                ContextProvider(value: Context::owned(current_theme)) {
                    crate::state::app_state::AppStateProvider(
                        prebuilt_store: Some(test_store.clone()),
                        children: crate::state::app_state::ProviderChildren::new(move || element! {
                            View(flex_direction: FlexDirection::Column) {
                                Config(max_visible: Some(12u32), header_focused: false)
                            }
                        }.into_any()),
                    )
                }
            }
        }
    }

    fn canvas_lines(canvas: &Canvas) -> Vec<String> {
        (0..canvas.height())
            .map(|y| {
                let mut line = String::new();
                for x in 0..canvas.width() {
                    if let Some(text) = canvas.cell(x, y).and_then(|cell| cell.text()) {
                        line.push_str(text);
                    } else {
                        line.push(' ');
                    }
                }
                line.trim_end().to_string()
            })
            .collect()
    }

    fn find_text(canvas: &Canvas, needle: &str) -> Option<(usize, usize)> {
        canvas_lines(canvas)
            .into_iter()
            .enumerate()
            .find_map(|(y, line)| line.find(needle).map(|x| (x, y)))
    }

    /// Plays `events` into `app` one per frame, as a terminal delivers them
    /// (keybinding actions and raw search or picker input are separate
    /// consumers, and retained state commits between keys), then exits;
    /// returns every frame, through the one the exit drew, which shows
    /// everything the keys led to.
    fn play_events(
        app: AnyElement<'static>,
        size: (u16, u16),
        events: Vec<TerminalEvent>,
    ) -> Vec<Canvas> {
        play_keys(app, size, KeyBatch::each(events)).frames
    }

    fn render_with_config(events: Vec<TerminalEvent>, size: (u16, u16)) -> Vec<Canvas> {
        play_events(element!(ConfigHarness).into_any(), size, events)
    }

    fn render_with_runtime_spinner(events: Vec<TerminalEvent>, size: (u16, u16)) -> Vec<Canvas> {
        play_events(
            element!(ConfigRuntimeDisplaySpinnerHarness).into_any(),
            size,
            events,
        )
    }

    fn render_with_prompt_footer(events: Vec<TerminalEvent>, size: (u16, u16)) -> Vec<Canvas> {
        play_events(element!(ConfigPromptFooterHarness).into_any(), size, events)
    }

    fn render_with_settings_override(events: Vec<TerminalEvent>, size: (u16, u16)) -> Vec<Canvas> {
        play_events(
            element!(ConfigSettingsOverrideHarness).into_any(),
            size,
            events,
        )
    }

    fn render_with_auto_updates_disabled_config(
        events: Vec<TerminalEvent>,
        size: (u16, u16),
    ) -> Vec<Canvas> {
        play_events(
            element!(ConfigAutoUpdatesDisabledHarness).into_any(),
            size,
            events,
        )
    }

    fn press(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    fn ctrl_char(ch: char) -> TerminalEvent {
        let mut event = KeyEvent::new(KeyEventKind::Press, KeyCode::Char(ch));
        event.modifiers = KeyModifiers::CONTROL;
        TerminalEvent::Key(event)
    }

    fn text_events(text: &str) -> Vec<TerminalEvent> {
        text.chars().map(|ch| press(KeyCode::Char(ch))).collect()
    }

    fn render_text_with_events(events: Vec<TerminalEvent>) -> String {
        let canvases = render_with_config(events, (100, 24));
        canvas_lines(
            canvases
                .last()
                .expect("mock render should produce a canvas"),
        )
        .join("\n")
    }

    fn render_remapped_accept_text(events: Vec<TerminalEvent>) -> String {
        let canvases = play_events(
            element!(ConfigRemappedAcceptHarness).into_any(),
            (100, 24),
            events,
        );
        canvas_lines(
            canvases
                .last()
                .expect("mock render should produce a canvas"),
        )
        .join("\n")
    }

    fn render_auto_updates_disabled_text_with_events(events: Vec<TerminalEvent>) -> String {
        let canvases = render_with_auto_updates_disabled_config(events, (100, 24));
        canvas_lines(
            canvases
                .last()
                .expect("mock render should produce a canvas"),
        )
        .join("\n")
    }

    fn env_lock() -> &'static TestEnvLock {
        // Share the crate-wide env test lock: settings/items tests mutate the
        // same auto-update env variables and must serialize across modules.
        &TEST_ENV_LOCK
    }

    /// Moves the process cwd and pins `getCwd()` (the output-style picker
    /// reads `getAllOutputStyles(getCwd())`) to the same directory.
    struct CurrentDirGuard {
        previous: PathBuf,
        _project: crate::utils::test_env::PinnedProjectDir,
    }

    impl CurrentDirGuard {
        fn set(path: &PathBuf) -> Self {
            let previous = std::env::current_dir().unwrap();
            std::env::set_current_dir(path).unwrap();
            Self {
                previous,
                _project: crate::utils::test_env::PinnedProjectDir::at(path),
            }
        }
    }

    impl Drop for CurrentDirGuard {
        fn drop(&mut self) {
            std::env::set_current_dir(&self.previous).unwrap();
        }
    }

    #[derive(Debug)]
    struct PathSnapshot {
        path: PathBuf,
        existed: bool,
        len: Option<u64>,
        modified: Option<SystemTime>,
    }

    impl PathSnapshot {
        fn capture(path: PathBuf) -> Self {
            let metadata = fs::metadata(&path).ok();
            Self {
                path,
                existed: metadata.is_some(),
                len: metadata.as_ref().map(|metadata| metadata.len()),
                modified: metadata.and_then(|metadata| metadata.modified().ok()),
            }
        }

        fn assert_unchanged(&self) {
            let metadata = fs::metadata(&self.path).ok();
            if !self.existed {
                if metadata.is_some() {
                    if self.path.is_dir() {
                        let _ = fs::remove_dir_all(&self.path);
                    } else {
                        let _ = fs::remove_file(&self.path);
                    }
                    panic!("Settings preview should not create {}", self.path.display());
                }
                return;
            }

            let metadata = metadata.unwrap_or_else(|| {
                panic!(
                    "Settings preview should not remove existing {}",
                    self.path.display()
                )
            });
            assert_eq!(
                metadata.len(),
                self.len
                    .expect("existing path should have a length snapshot"),
                "Settings preview should not rewrite {}",
                self.path.display()
            );
            if let Some(modified) = self.modified {
                assert_eq!(
                    metadata.modified().ok(),
                    Some(modified),
                    "Settings preview should not touch {}",
                    self.path.display()
                );
            }
        }
    }

    #[test]
    fn config_unselected_values_use_default_color_like_official() {
        let canvases = render_with_config(Vec::new(), (100, 24));
        let canvas = canvases
            .last()
            .expect("mock render should produce a canvas");
        let (label_x, label_y) = find_text(canvas, "Auto-compact")
            .expect("default settings should render Auto-compact row");
        let (value_x, value_y) =
            find_text(canvas, "true").expect("Auto-compact true value should render");

        assert_eq!(
            canvas
                .cell(label_x, label_y)
                .and_then(|cell| cell.text_style())
                .and_then(|style| style.color),
            None,
            "official Config leaves unselected labels at terminal default fg"
        );
        assert_eq!(
            canvas
                .cell(value_x, value_y)
                .and_then(|cell| cell.text_style())
                .and_then(|style| style.color),
            None,
            "official Config does not color true boolean values green when unselected"
        );
    }

    #[test]
    fn config_auto_updates_disabled_row_uses_readonly_submenu() {
        let _lock = env_lock().lock().expect("env tests should serialize");
        let _disable_guard = EnvVarGuard::unset("DISABLE_AUTOUPDATER");
        let _claude_disable_guard = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_AUTOUPDATER");
        let _traffic_guard = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC");
        let item = SettingItem {
            id: "autoUpdatesChannel",
            label: "Auto-update channel".into(),
            value: SettingValue::Display("disabled".to_string()),
            visible: true,
        };

        assert_eq!(
            auto_updates_action_for_item(&item),
            Some(AutoUpdatesAction::Open(SettingsSubmenu::EnableAutoUpdates))
        );
        let options = enable_auto_updates_options();
        assert_eq!(
            options
                .iter()
                .map(|option| option.label.as_str())
                .collect::<Vec<_>>(),
            vec!["Enable with latest channel", "Enable with stable channel"]
        );
        assert_eq!(
            options
                .iter()
                .map(|option| option.value.as_str())
                .collect::<Vec<_>>(),
            vec!["latest", "stable"]
        );
        assert!(
            options.iter().all(|option| option.description.is_none()),
            "official EnableAutoUpdates Select options do not render extra descriptions"
        );
    }

    #[test]
    fn config_auto_updates_disabled_submenu_matches_official_dialog_shape() {
        let _lock = env_lock().lock().expect("env tests should serialize");
        let _disable_guard = EnvVarGuard::unset("DISABLE_AUTOUPDATER");
        let _claude_disable_guard = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_AUTOUPDATER");
        let _traffic_guard = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC");
        let mut events = text_events("auto-update");
        events.push(press(KeyCode::Enter));
        events.push(press(KeyCode::Char(' ')));
        let text = render_auto_updates_disabled_text_with_events(events);

        assert!(text.contains("Enable Auto-Updates"), "canvas=\n{text}");
        assert!(
            text.contains("Enable with latest channel"),
            "canvas=\n{text}"
        );
        assert!(
            text.contains("Enable with stable channel"),
            "canvas=\n{text}"
        );
        assert!(
            !text.contains("Choose an auto-update channel preview"),
            "official Dialog does not render extra Cometix guidance; canvas=\n{text}"
        );
        assert!(
            !text.contains("Preview enabling auto-updates"),
            "official Select rows do not render preview descriptions; canvas=\n{text}"
        );
        assert!(
            !text.contains("Enter preview") && !text.contains("Esc cancel"),
            "official Dialog hideInputGuide omits a separate footer; canvas=\n{text}"
        );
    }

    /// Search "auto-update", leave the search box and open the auto-update
    /// channel row's submenu.
    fn open_auto_updates_submenu() -> Vec<TerminalEvent> {
        let mut open = text_events("auto-update");
        open.push(press(KeyCode::Enter));
        open.push(press(KeyCode::Char(' ')));
        open
    }

    /// `ConfigAutoUpdatesDisabledHarness` driven one key per frame; returns
    /// the text of the frame the last key produced.
    fn drive_auto_updates_disabled_keys_text(events: Vec<TerminalEvent>) -> String {
        let canvases = drive_harness(
            element!(ConfigAutoUpdatesDisabledHarness).into_any(),
            events.into_iter().map(|event| vec![event]).collect(),
        );
        canvas_lines(canvases.last().unwrap()).join("\n")
    }

    #[test]
    fn config_auto_updates_disabled_by_env_stays_message_only() {
        // CC Config.tsx:2025-2038: an env reason shows its message, no Select.
        let _lock = env_lock().lock().expect("env tests should serialize");
        let _disable_guard = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_AUTOUPDATER");
        let _traffic_guard = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC");
        let _env_guard = EnvVarGuard::set("DISABLE_AUTOUPDATER", "1");

        let text = drive_auto_updates_disabled_keys_text(open_auto_updates_submenu());
        assert!(text.contains("Enable Auto-Updates"), "canvas=\n{text}");
        assert!(
            text.contains(
                "Auto-updates are controlled by an environment variable and cannot be changed here."
            ),
            "canvas=\n{text}"
        );
        assert!(
            text.contains("Unset DISABLE_AUTOUPDATER to re-enable auto-updates."),
            "canvas=\n{text}"
        );
        assert!(
            !text.contains("Enable with latest channel"),
            "canvas=\n{text}"
        );
    }

    #[test]
    fn config_enable_auto_updates_select_sets_the_channel_and_closes() {
        // CC Config.tsx:2051-2075: the chosen channel becomes the row value
        // and is written to userSettings, `minimumVersion` cleared.
        let _lock = env_lock().lock().expect("env tests should serialize");
        let _disable_guard = EnvVarGuard::unset("DISABLE_AUTOUPDATER");
        let _claude_disable_guard = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_AUTOUPDATER");
        let _traffic_guard = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC");
        let writes = IsolatedSettingsWrites::new();
        // F12 is a key nothing binds: its frame shows the settled choice.
        let mut keys = open_auto_updates_submenu();
        keys.push(press(KeyCode::Down));
        keys.push(press(KeyCode::Enter));
        keys.push(press(KeyCode::F(12)));

        let text = drive_auto_updates_disabled_keys_text(keys);
        let row = text
            .lines()
            .find(|line| line.contains("Auto-update channel"))
            .unwrap_or_else(|| panic!("the list should be back; canvas=\n{text}"));
        assert!(row.contains("stable"), "canvas=\n{text}");
        assert!(!text.contains("Enable Auto-Updates"), "canvas=\n{text}");
        assert_eq!(
            writes.user_settings(),
            Some(serde_json::json!({ "autoUpdatesChannel": "stable" }))
        );
    }

    #[test]
    fn config_enable_auto_updates_escape_and_n_close_the_dialog() {
        // CC Config.tsx:2016-2021 `<Dialog onCancel>`: confirm:no is Esc and
        // n; the row keeps its value.
        let _lock = env_lock().lock().expect("env tests should serialize");
        let _disable_guard = EnvVarGuard::unset("DISABLE_AUTOUPDATER");
        let _claude_disable_guard = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_AUTOUPDATER");
        let _traffic_guard = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC");
        // F12 is a key nothing binds: its frame shows the settled cancel.
        for key in [KeyCode::Esc, KeyCode::Char('n')] {
            let mut keys = open_auto_updates_submenu();
            keys.push(press(key));
            keys.push(press(KeyCode::F(12)));
            let text = drive_auto_updates_disabled_keys_text(keys);
            let row = text
                .lines()
                .find(|line| line.contains("Auto-update channel"))
                .unwrap_or_else(|| panic!("{key:?}: the list should be back; canvas=\n{text}"));
            assert!(row.contains("disabled"), "{key:?}: canvas=\n{text}");
            assert!(
                !text.contains("Enable Auto-Updates"),
                "{key:?}: canvas=\n{text}"
            );
        }
    }

    #[test]
    fn config_auto_updates_disabled_row_renders_official_reason_line() {
        let _lock = env_lock().lock().expect("env tests should serialize");
        let _disable_guard = EnvVarGuard::unset("DISABLE_AUTOUPDATER");
        let _claude_disable_guard = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_AUTOUPDATER");
        let _traffic_guard = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC");
        let mut events = text_events("auto-update");
        events.push(press(KeyCode::Enter));
        let text = render_auto_updates_disabled_text_with_events(events);

        assert!(
            text.contains("Auto-update channel") && text.contains("disabled"),
            "disabled auto-update row should remain visible; canvas=\n{text}"
        );
        assert!(
            text.contains("(config)"),
            "official Config renders disabled reason on a dim second line; canvas=\n{text}"
        );
    }

    #[test]
    fn config_auto_updates_latest_opens_official_channel_downgrade_dialog() {
        let _guard = env_lock().lock().expect("env lock should not be poisoned");
        let _guards = latest_channel_env_guards();
        let mut events = text_events("auto-update");
        events.push(press(KeyCode::Enter));
        events.push(press(KeyCode::Char(' ')));
        let text = render_text_with_events(events);

        assert!(
            text.contains("Switch to Stable Channel"),
            "latest channel should open the official downgrade dialog; canvas=\n{text}"
        );
        assert!(
            text.contains(&format!("currently running ({})", product::VERSION)),
            "downgrade dialog should include the current version; canvas=\n{text}"
        );
        assert!(
            text.contains("Allow possible downgrade to stable version"),
            "downgrade dialog should include the official downgrade choice; canvas=\n{text}"
        );
        assert!(
            text.contains(&format!(
                "Stay on current version ({}) until stable catches up",
                product::VERSION
            )),
            "downgrade dialog should include the official stay choice; canvas=\n{text}"
        );
        assert!(
            !text.contains("Enter select · Esc cancel"),
            "official ChannelDowngradeDialog hideInputGuide omits a separate footer; canvas=\n{text}"
        );
    }

    /// Clears every variable that disables auto-updates
    /// (`items::auto_updates_are_disabled`), so the row reads the default
    /// `latest` channel whatever the host exports.
    fn latest_channel_env_guards() -> [EnvVarGuard; 3] {
        [
            EnvVarGuard::unset("DISABLE_AUTOUPDATER"),
            EnvVarGuard::unset("CLAUDE_CODE_DISABLE_AUTOUPDATER"),
            EnvVarGuard::unset("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC"),
        ]
    }

    /// Opens the latest channel's ChannelDowngrade dialog and sends `keys`,
    /// one key per frame; returns the Auto-update channel row, or panics when
    /// the list is not back.
    fn channel_downgrade_row_after(keys: Vec<TerminalEvent>) -> String {
        let mut events = text_events("auto-update");
        events.push(press(KeyCode::Enter));
        events.push(press(KeyCode::Char(' ')));
        events.extend(keys);
        let text = drive_config_keys_text(events);
        assert!(
            !text.contains("Switch to Stable Channel"),
            "canvas=\n{text}"
        );
        text.lines()
            .find(|line| line.contains("Auto-update channel"))
            .unwrap_or_else(|| panic!("the list should be back; canvas=\n{text}"))
            .to_string()
    }

    #[test]
    fn config_channel_downgrade_choice_moves_the_row_to_stable() {
        // CC Config.tsx:2082-2109: `downgrade` or `stay` switch to stable,
        // written to userSettings; `stay` also pins `minimumVersion`.
        let _guard = env_lock().lock().expect("env lock should not be poisoned");
        let _guards = latest_channel_env_guards();
        // F12 is a key nothing binds: its frame shows the settled choice.
        for (choice, written) in [
            (
                Vec::new(),
                serde_json::json!({ "autoUpdatesChannel": "stable" }),
            ),
            (
                vec![press(KeyCode::Down)],
                serde_json::json!({
                    "autoUpdatesChannel": "stable",
                    "minimumVersion": product::VERSION,
                }),
            ),
        ] {
            let writes = IsolatedSettingsWrites::new();
            let mut keys = choice;
            keys.push(press(KeyCode::Enter));
            keys.push(press(KeyCode::F(12)));
            let row = channel_downgrade_row_after(keys);
            assert!(row.contains("stable"), "{row}");
            assert_eq!(writes.user_settings(), Some(written));
        }
    }

    #[test]
    fn config_channel_downgrade_escape_and_n_keep_the_channel() {
        // CC ChannelDowngradeDialog.tsx:25-27 cancels through the Dialog's
        // confirm:no (Esc and n); Config.tsx:2086-2089 then changes nothing.
        // F12 is a key nothing binds: its frame shows the settled cancel.
        let _guard = env_lock().lock().expect("env lock should not be poisoned");
        let _guards = latest_channel_env_guards();
        for key in [KeyCode::Esc, KeyCode::Char('n')] {
            let row = channel_downgrade_row_after(vec![press(key), press(KeyCode::F(12))]);
            assert!(row.contains("latest"), "{key:?}: {row}");
        }
    }

    #[test]
    fn config_auto_updates_stable_switches_to_latest_without_picker() {
        let item = SettingItem {
            id: "autoUpdatesChannel",
            label: "Auto-update channel".into(),
            value: SettingValue::Display("stable".to_string()),
            visible: true,
        };

        assert_eq!(
            auto_updates_action_for_item(&item),
            Some(AutoUpdatesAction::SetLatest),
            "official Config switches stable back to latest directly"
        );
        assert_eq!(
            submenu_for_setting(item.id),
            None,
            "stable channel should not open the old generic auto-update picker"
        );
    }

    #[test]
    fn config_selected_row_uses_suggestion_color_for_label_and_value() {
        let canvases = render_with_config(vec![press(KeyCode::Enter)], (100, 24));
        let canvas = canvases
            .last()
            .expect("mock render should produce a canvas");
        let expected = theme::current().suggestion;
        let (label_x, label_y) = find_text(canvas, "Auto-compact")
            .expect("selected settings should render Auto-compact row");
        let (value_x, value_y) =
            find_text(canvas, "true").expect("selected true value should render");

        assert_eq!(
            canvas
                .cell(label_x, label_y)
                .and_then(|cell| cell.text_style())
                .and_then(|style| style.color),
            Some(expected)
        );
        assert_eq!(
            canvas
                .cell(value_x, value_y)
                .and_then(|cell| cell.text_style())
                .and_then(|style| style.color),
            Some(expected)
        );
    }

    #[test]
    fn config_footer_matches_official_search_and_list_modes() {
        let search_text = render_text_with_events(Vec::new());
        assert!(
            search_text.contains("Type to filter · Enter/↓ select · ↑ tabs · Esc clear"),
            "Config search footer should match official key ownership; canvas=\n{search_text}"
        );

        let list_text = render_text_with_events(vec![press(KeyCode::Enter)]);
        assert!(
            list_text.contains("Space change · Enter save · / search · Esc cancel"),
            "Config list footer should advertise Space change and Enter save; canvas=\n{list_text}"
        );
    }

    #[test]
    fn config_slash_key_enters_search_mode_from_list_like_official_settings_search() {
        let text = render_text_with_events(vec![
            press(KeyCode::Enter),
            press(KeyCode::Down),
            press(KeyCode::Char('/')),
        ]);

        assert!(
            text.contains("Search settings"),
            "Slash from list mode should focus the empty search box; canvas=\n{text}"
        );
        assert!(
            text.contains("Type to filter · Enter/↓ select · ↑ tabs · Esc clear"),
            "Slash should restore Config search footer instead of doing nothing; canvas=\n{text}"
        );
    }

    #[test]
    fn config_select_accept_honors_null_unbind_and_live_remap() {
        let unbound =
            render_remapped_accept_text(vec![press(KeyCode::Enter), press(KeyCode::Char(' '))]);
        let remapped =
            render_remapped_accept_text(vec![press(KeyCode::Enter), press(KeyCode::F(4))]);

        assert!(
            unbound
                .lines()
                .any(|line| line.contains("Auto-compact") && line.contains("true")),
            "null-unbound Space must not toggle the row; canvas=\n{unbound}"
        );
        assert!(
            remapped
                .lines()
                .any(|line| line.contains("Auto-compact") && line.contains("false")),
            "remapped F4 must execute select:accept; canvas=\n{remapped}"
        );
    }

    #[test]
    fn config_left_and_right_keys_accept_like_official_toggle_setting() {
        let mut left_events = text_events("editor");
        left_events.push(press(KeyCode::Enter));
        left_events.push(press(KeyCode::Left));
        let left_text = render_text_with_events(left_events);
        assert!(
            left_text.contains("Editor mode") && left_text.contains("vim"),
            "Left should accept/cycle the selected enum like official toggleSetting; canvas=\n{left_text}"
        );

        let mut right_events = text_events("editor");
        right_events.push(press(KeyCode::Enter));
        right_events.push(press(KeyCode::Right));
        let right_text = render_text_with_events(right_events);
        assert!(
            right_text.contains("Editor mode") && right_text.contains("vim"),
            "Right should accept/cycle the selected enum like official toggleSetting; canvas=\n{right_text}"
        );
    }

    #[test]
    fn config_reduce_motion_row_reads_runtime_display_context() {
        let canvas = element!(ConfigRuntimeDisplayHarness).render(Some(100));
        let row = canvas_lines(&canvas)
            .into_iter()
            .find(|line| line.contains("Reduce motion"))
            .expect("runtime Settings view should render Reduce motion row");

        assert!(
            row.contains("true"),
            "Reduce motion row should reflect the runtime display context; row={row:?}"
        );
    }

    #[test]
    fn config_reads_injected_config_and_settings_without_writes() {
        let canvases = render_with_settings_override(Vec::new(), (100, 24));
        let text = canvas_lines(
            canvases
                .last()
                .expect("mock render should produce a canvas"),
        )
        .join("\n");

        let auto_compact_row = text
            .lines()
            .find(|line| line.contains("Auto-compact"))
            .expect("Config should render Auto-compact from runtime config");
        let show_tips_row = text
            .lines()
            .find(|line| line.contains("Show tips"))
            .expect("Config should render Show tips from runtime settings");
        let reduce_motion_row = text
            .lines()
            .find(|line| line.contains("Reduce motion"))
            .expect("Config should render Reduce motion from runtime settings");

        assert!(
            auto_compact_row.contains("false"),
            "Global config value should populate Config row; canvas=\n{text}"
        );
        assert!(
            show_tips_row.contains("false"),
            "Merged settings value should populate Config row; canvas=\n{text}"
        );
        assert!(
            reduce_motion_row.contains("true"),
            "Runtime display settings should preserve loaded reduced-motion value; canvas=\n{text}"
        );
        assert!(
            !crate::utils::session_storage::is_session_write_enabled(),
            "reading runtime config for Settings must not imply session writes"
        );
    }

    #[test]
    fn config_notification_channel_cycles_official_enum_values_without_submenu() {
        let mut config = GlobalConfig::default();
        config.preferred_notif_channel = Some("iterm2".to_string());
        let settings = SettingsJson::default();
        let mut all = items::build_items(&items::RowSources::from_config_and_settings(
            &config, &settings,
        ));
        let notifications_idx = all
            .iter()
            .position(|item| item.id == "notifChannel")
            .expect("Config should include Notifications row");

        assert_eq!(submenu_for_setting(all[notifications_idx].id), None);
        assert_eq!(
            item_display_value(&all[notifications_idx]),
            "iTerm2 (OSC 9)"
        );

        all[notifications_idx].toggle();
        assert_eq!(all[notifications_idx].display_value(), "terminal_bell");
        assert_eq!(
            item_display_value(&all[notifications_idx]),
            "Terminal Bell (\\a)"
        );
    }

    #[test]
    fn config_reduce_motion_preview_updates_live_spinner_context() {
        // CC `Config.tsx:395-410`: written to localSettings and synced to
        // AppState, which the spinner reads.
        let _lock = env_lock().lock().unwrap();
        let writes = IsolatedSettingsWrites::new();
        let events = vec![
            press(KeyCode::Enter),
            press(KeyCode::Down),
            press(KeyCode::Down),
            press(KeyCode::Char(' ')),
        ];
        let canvases = render_with_runtime_spinner(events, (100, 30));
        let text = canvas_lines(
            canvases
                .last()
                .expect("mock render should produce a canvas"),
        )
        .join("\n");

        assert!(
            text.contains("Reduce motion") && text.contains("true"),
            "Config should show Reduce motion enabled; canvas=\n{text}"
        );
        assert!(
            text.contains("● Thinking…"),
            "live spinner rows should consume the reduced-motion AppState; canvas=\n{text}"
        );
        assert_eq!(
            writes.local_settings(),
            Some(serde_json::json!({ "prefersReducedMotion": true }))
        );
    }

    #[test]
    fn config_verbose_preview_updates_app_state_for_footer() {
        // Searched rather than counted down to: the rows above it depend on
        // the audience and the environment (speculation, fast mode).
        let mut events = text_events("verbose");
        events.extend([press(KeyCode::Enter), press(KeyCode::Char(' '))]);
        let canvases = render_with_prompt_footer(events, (100, 32));
        let text = canvas_lines(
            canvases
                .last()
                .expect("mock render should produce a canvas"),
        )
        .join("\n");

        assert!(
            text.contains("Verbose output") && text.contains("true"),
            "Config should preview Verbose output as enabled in memory; canvas=\n{text}"
        );
        assert!(
            text.contains("42 tokens"),
            "Prompt footer should consume the in-memory verbose preview; canvas=\n{text}"
        );
    }

    #[test]
    fn config_search_escape_clears_query_before_list_or_settings_close() {
        let mut events = text_events("theme");
        events.push(press(KeyCode::Esc));
        let text = render_text_with_events(events);

        assert!(
            text.contains("Search settings"),
            "Esc in search mode should clear the query and keep Config open; canvas=\n{text}"
        );
        assert!(
            text.contains("Auto-compact"),
            "clearing search should restore the full settings list; canvas=\n{text}"
        );
    }

    #[test]
    fn config_empty_search_result_matches_official_copy() {
        let text = render_text_with_events(text_events("zzzznomatch"));

        assert!(
            text.contains("No settings match \"zzzznomatch\""),
            "Config empty-search copy should match official Config.tsx; canvas=\n{text}"
        );
    }

    #[test]
    fn config_managed_theme_setting_opens_submenu_and_esc_returns_to_list() {
        // Frame-driven: Esc goes to the picker once it is on screen.
        let canvases =
            drive_config_with_provider(vec![open_theme_submenu(), vec![press(KeyCode::Esc)]]);
        let submenu_text = canvas_lines(&canvases[1]).join("\n");
        assert!(
            submenu_text.contains("Choose the text style that looks best"),
            "managed Theme row should open the ThemePicker; canvas=\n{submenu_text}"
        );
        assert!(
            submenu_text.contains("Dark mode"),
            "ThemePicker should render official-shaped options; canvas=\n{submenu_text}"
        );

        let closed_text = canvas_lines(&canvases[2]).join("\n");
        assert!(
            closed_text.contains("Theme") && !closed_text.contains("Choose the text style"),
            "Esc in the picker should close it back to the Config list; canvas=\n{closed_text}"
        );
    }

    audience_tests!(#[test] fn config_picker_and_row_events_write_settings_where_cc_does);

    fn config_picker_and_row_events_write_settings_where_cc_does(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _guard = env_lock().lock().expect("env lock should not be poisoned");
        // Neutralize machine-level auto-update kill-switches so the
        // auto-updates picker rows behave identically on every host.
        let _disable_guard = EnvVarGuard::unset("DISABLE_AUTOUPDATER");
        let _claude_disable_guard = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_AUTOUPDATER");
        let _traffic_guard = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC");
        let temp_root = std::env::temp_dir().join(format!(
            "cometix-settings-readonly-{}",
            uuid::Uuid::new_v4()
        ));
        let config_home = temp_root.join("config-home");
        fs::create_dir_all(&config_home).expect("temp config home should be created");
        let _config_guard = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_home);
        let _projects_guard = crate::utils::session_storage::set_test_projects_dir_override(
            temp_root.join("session-projects"),
        );
        let _write_guard = EnvVarGuard::unset("COMETIX_WRITE_ENABLED");
        // The Model step reads `getModelOptions`; the fresh config home has no
        // credentials, and these pin the rest of what it reads.
        let _model_env = IsolatedModelOptions::clear_model_env();

        // Project and local settings live under the original cwd (CC
        // `getSettingsFilePathForSource`), so the project is pinned here and
        // its files are the ones watched; a settings file of `{}`, as the
        // harness project has.
        let project =
            crate::utils::test_env::TempProjectDir::with_files(&[(".claude/settings.json", "{}")]);
        let cwd = project.path().to_path_buf();
        // Global config writes are dry runs here (writes are not enabled), so
        // the config files stay as they were; settings writes do not consult
        // that gate, and land where CC writes them (checked at the end).
        let snapshots = vec![
            PathSnapshot::capture(config_home.join(".claude.json")),
            PathSnapshot::capture(config_home.join(".config.json")),
            PathSnapshot::capture(config_home.join("projects")),
            PathSnapshot::capture(cwd.join(".claude/settings.json")),
        ];

        // Frame-driven throughout: a timed stream loses the tail of a key
        // sequence under load, once the reader's idle cutoff fires before
        // the next key lands. A theme save goes through
        // the provider's save handler — a no-op in this harness; in
        // production `saveGlobalConfig`, a dry run unless writes are enabled —
        // so this part checks the flow, not the file snapshots below.
        let theme_canvases = drive_config_with_provider(vec![
            open_theme_submenu(),
            vec![press(KeyCode::Down)],
            vec![press(KeyCode::Enter)],
        ]);
        let theme_text = canvas_lines(theme_canvases.last().unwrap()).join("\n");
        assert!(
            theme_text.contains("Light mode") && !theme_text.contains("Choose the text style"),
            "Theme selection should close the picker onto the new row value; canvas=\n{theme_text}"
        );

        let output_style_text = drive_output_style_submenu_text(vec![
            press(KeyCode::Down),
            press(KeyCode::Enter),
            press(KeyCode::F(12)),
        ]);
        assert!(
            !output_style_text.contains("Preferred output style")
                && output_style_text
                    .lines()
                    .any(|line| line.contains("Output style") && line.contains("Explanatory")),
            "Output style selection should close onto the new row value; canvas=\n{output_style_text}"
        );

        let mut language_events = text_events("language");
        language_events.push(press(KeyCode::Enter));
        language_events.push(press(KeyCode::Char(' ')));
        language_events.extend("Korean".chars().map(|ch| press(KeyCode::Char(ch))));
        language_events.push(press(KeyCode::Enter));
        let language_text = drive_config_keys_text(language_events);
        assert!(
            language_text.contains("Korean"),
            "Language submit should show the new row value; canvas=\n{language_text}"
        );

        let mut model_events = text_events("model");
        model_events.push(press(KeyCode::Enter));
        model_events.push(press(KeyCode::Char(' ')));
        model_events.push(press(KeyCode::Down));
        model_events.push(press(KeyCode::Enter));
        let model_text = drive_config_keys_text(model_events);
        assert!(
            model_text
                .lines()
                .any(|line| line.contains("Model") && line.contains(second_model_option())),
            "Model selection should set the model the row shows; canvas=\n{model_text}"
        );

        let reduce_motion_events = vec![
            press(KeyCode::Enter),
            press(KeyCode::Down),
            press(KeyCode::Down),
            press(KeyCode::Char(' ')),
        ];
        let reduce_motion_text = drive_config_keys_text(reduce_motion_events);
        assert!(
            reduce_motion_text.contains("Reduce motion") && reduce_motion_text.contains("true"),
            "Reduce motion toggle should show the new row value; canvas=\n{reduce_motion_text}"
        );

        let mut notification_events = text_events("notification");
        notification_events.push(press(KeyCode::Enter));
        notification_events.push(press(KeyCode::Char(' ')));
        let notification_text = drive_config_keys_text(notification_events);
        assert!(
            notification_text.contains("Notifications")
                && notification_text.contains("iTerm2 (OSC 9)"),
            "Notification channel should cycle as an enum row; canvas=\n{notification_text}"
        );
        assert!(
            !notification_text.contains("Enter select · Esc cancel"),
            "official notifChannel is an enum row, not a submenu picker; canvas=\n{notification_text}"
        );

        for snapshot in &snapshots {
            snapshot.assert_unchanged();
        }
        // CC `:1987-1989`: the language to userSettings.
        let user: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(config_home.join("settings.json")).expect("user settings written"),
        )
        .unwrap();
        assert_eq!(user, serde_json::json!({ "language": "Korean" }));
        // CC `:1946-1948` and `:396-398`: the output style and reduce motion
        // to localSettings.
        let local: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(cwd.join(".claude/settings.local.json"))
                .expect("local settings written"),
        )
        .unwrap();
        assert_eq!(
            local,
            serde_json::json!({ "outputStyle": "Explanatory", "prefersReducedMotion": true })
        );
        assert!(
            !crate::utils::session_storage::is_session_write_enabled(),
            "Settings changes must keep session writes disabled"
        );

        let _ = fs::remove_dir_all(temp_root);
    }

    #[test]
    fn config_theme_submenu_enter_applies_preview_and_closes_submenu() {
        // Frame-driven: Down and Enter go to the picker once it is on screen.
        let canvases = drive_config_with_provider(vec![
            open_theme_submenu(),
            vec![press(KeyCode::Down)],
            vec![press(KeyCode::Enter)],
        ]);
        let text = canvas_lines(canvases.last().unwrap()).join("\n");

        assert!(
            text.contains("Light mode"),
            "selecting a Theme submenu option should update the displayed value; canvas=\n{text}"
        );
        assert!(
            !text.contains("Choose the text style")
                && !text.contains("Enter to select · Esc to cancel"),
            "submenu should close after selecting a value; canvas=\n{text}"
        );
    }

    /// What the rest of the app sees of the provider while Config drives it,
    /// with a count of every key press (a bypass listener, so Config's
    /// consumption does not hide one) that makes each key produce a frame.
    #[component]
    fn ProviderThemeEcho(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let (current, value) = use_theme(&hooks);
        let streaming = crate::state::app_state::use_app_state(&mut hooks, |state| {
            state.settings.streaming_text_display.clone()
        });
        let mut keys = hooks.use_state(|| 0usize);
        hooks.use_terminal_events(move |event| {
            if matches!(event, TerminalEvent::Key(key) if key.kind == KeyEventKind::Press) {
                keys.set(keys.get() + 1);
            }
        });
        element! {
            Text(content: format!(
                "keys={} provider setting={} current={} streaming={}",
                keys.get(),
                value.theme_setting().setting_value(),
                current.setting_value(),
                streaming.as_deref().unwrap_or("unset"),
            ))
        }
    }

    #[component]
    fn ConfigWithProviderEchoHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        use crate::components::design_system::theme_provider::{ThemeProvider, ThemeSaveHandler};
        let keybinding_runtime =
            crate::keybindings::keybinding_provider_setup::use_keybinding_setup(
                &mut hooks,
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings(),
            );
        element! {
            ContextProvider(value: Context::owned(keybinding_runtime)) {
                ThemeProvider(
                    initial_state: Some(ThemeSetting::Named(ThemeName::Dark)),
                    on_theme_save: Some(std::sync::Arc::new(|_| {}) as ThemeSaveHandler),
                ) {
                    crate::state::app_state::AppStateProvider(
                        children: crate::state::app_state::ProviderChildren::new(|| element! {
                            View(flex_direction: FlexDirection::Column) {
                                Config(max_visible: Some(12u32), header_focused: false)
                                ProviderThemeEcho
                            }
                        }.into_any()),
                    )
                }
            }
        }
    }

    /// Search "theme", leave the search box and open its submenu.
    fn open_theme_submenu() -> Vec<TerminalEvent> {
        let mut open = text_events("theme");
        open.push(press(KeyCode::Enter));
        open.push(press(KeyCode::Char(' ')));
        open
    }

    /// Drives `ConfigWithProviderEchoHarness` one key batch at a time and
    /// returns the canvas each batch's last key produced, after the mount
    /// canvas. The echo's key count makes every key produce a frame.
    fn drive_config_with_provider(batches: Vec<Vec<TerminalEvent>>) -> Vec<Canvas> {
        drive_harness(element!(ConfigWithProviderEchoHarness).into_any(), batches)
    }

    /// Drives a harness one key batch at a time (`play_keys` adds the key
    /// count echo it waits on); returns the mount canvas and, for each batch,
    /// the last canvas drawn once its keys were handled. Everything the keys
    /// led to synchronously is in it; only background work (a load on another
    /// thread) can still change the screen, and such a view is waited for by
    /// its marker.
    fn drive_harness(app: AnyElement<'static>, batches: Vec<Vec<TerminalEvent>>) -> Vec<Canvas> {
        drive_harness_waiting(
            app,
            batches.into_iter().map(|batch| (None, batch)).collect(),
        )
    }

    /// `drive_harness` where a batch paired with a marker also waits for a
    /// frame showing it — for a submenu that loads after it opens (CC's
    /// OutputStylePicker takes no keys until its styles load). An empty last
    /// batch sends nothing: it only waits for its marker, and its frame ends
    /// the list.
    fn drive_harness_waiting(
        app: AnyElement<'static>,
        batches: Vec<(Option<&'static str>, Vec<TerminalEvent>)>,
    ) -> Vec<Canvas> {
        let ends_on_marker = batches.last().is_some_and(|(_, keys)| keys.is_empty());
        let batches = batches
            .into_iter()
            .map(|(wait_for, keys)| match wait_for {
                Some(marker) => KeyBatch::after(marker, keys),
                None => KeyBatch::new(keys),
            })
            .collect();
        let mut settled = play_keys(app, (110, 40), batches).settled;
        if ends_on_marker {
            // The frame showing every key handled is that marker's frame.
            settled.pop();
        }
        settled
    }

    /// `drive_config_with_provider` with one key per frame, as a terminal
    /// delivers them; returns the text of the frame the last key produced.
    fn drive_config_keys_text(events: Vec<TerminalEvent>) -> String {
        let canvases =
            drive_config_with_provider(events.into_iter().map(|event| vec![event]).collect());
        canvas_lines(canvases.last().unwrap()).join("\n")
    }

    /// Search "style", leave the search box and open the Output style
    /// submenu; then, once its styles have loaded, send `after_load` one key
    /// per frame. Returns the text of the frame the last key produced.
    fn drive_output_style_submenu_text(after_load: Vec<TerminalEvent>) -> String {
        let mut open = text_events("style");
        open.push(press(KeyCode::Enter));
        open.push(press(KeyCode::Char(' ')));
        let mut batches: Vec<_> = open.into_iter().map(|event| (None, vec![event])).collect();
        let mut after_load = after_load.into_iter();
        // The first key after opening waits for the Explanatory row; with
        // no keys, an empty batch waits for it and ends the run.
        batches.push((Some("Explanatory"), after_load.next().into_iter().collect()));
        batches.extend(after_load.map(|event| (None, vec![event])));
        let canvases =
            drive_harness_waiting(element!(ConfigWithProviderEchoHarness).into_any(), batches);
        canvas_lines(canvases.last().unwrap()).join("\n")
    }

    #[test]
    fn config_theme_submenu_drives_the_provider_and_escape_reverts_it() {
        // CC ThemePicker.tsx:132-149 previews and saves through the
        // ThemeProvider, so the whole app follows; Config's Escape
        // `revertChanges` restores the mount-time theme (Config.tsx:1477-1479).
        // Frame-driven: each key batch is followed by the frame its last key
        // counts to, and the provider state is read off that frame. The
        // selection sets `isDirty`, so the Escape writes the settings
        // snapshots back; they land in this test's own directories.
        let _lock = env_lock().lock().unwrap();
        let _writes = IsolatedSettingsWrites::new();
        let steps = futures::executor::block_on(async {
            let (keys, events) = async_channel::unbounded();
            let mut app = element!(ConfigWithProviderEchoHarness);
            let mut render_loop = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(110, 40),
            ));
            let mut open = text_events("theme");
            open.push(press(KeyCode::Enter));
            open.push(press(KeyCode::Char(' ')));
            let batches = [
                open,
                vec![press(KeyCode::Down)],
                vec![press(KeyCode::Enter)],
                vec![press(KeyCode::Esc)],
            ];
            let mut sent = 0;
            let mut batch = 0;
            let mut steps = Vec::new();
            while let Some(canvas) = render_loop.next().await {
                let text = canvas_lines(&canvas).join("\n");
                assert!(
                    text.contains("provider setting="),
                    "the echo stopped rendering:\n{text}"
                );
                if !text.contains(&format!("keys={sent} ")) {
                    continue;
                }
                steps.push(text);
                let Some(next) = batches.get(batch) else {
                    break;
                };
                sent += next.len();
                for event in next.iter().cloned() {
                    keys.send(event).await.unwrap();
                }
                batch += 1;
            }
            steps
        });
        let expected = [
            (None, "provider setting=dark current=dark"),
            // Opening previews the focused (current) theme.
            (
                Some("Choose the text style"),
                "provider setting=dark current=dark",
            ),
            // Down previews the next option for the whole app.
            (
                Some("Choose the text style"),
                "provider setting=dark current=light",
            ),
            // Enter saves it and closes the submenu.
            (None, "provider setting=light current=light"),
            // Escape closes /config and restores the mount-time theme.
            (None, "provider setting=dark current=dark"),
        ];
        assert_eq!(steps.len(), expected.len(), "steps={steps:#?}");
        for (step, (picker, provider)) in steps.iter().zip(expected) {
            assert!(step.contains(provider), "expected {provider:?} in\n{step}");
            if let Some(picker) = picker {
                assert!(step.contains(picker), "expected {picker:?} in\n{step}");
            }
        }
        assert!(!steps[3].contains("Choose the text style"), "{}", steps[3]);
    }

    #[test]
    fn config_theme_picker_renders_official_preview_and_syntax_footer() {
        let mut events = text_events("theme");
        events.push(press(KeyCode::Enter));
        events.push(press(KeyCode::Char(' ')));
        let text = render_text_with_events(events);

        assert!(text.contains("Theme"), "canvas=\n{text}");
        assert!(
            text.contains("Choose the text style that looks best with your terminal"),
            "canvas=\n{text}"
        );
        // StructuredDiff's filePath only picks the language: no header row.
        assert!(!text.contains("demo.js"), "canvas=\n{text}");
        assert!(text.contains("Hello, World!"), "canvas=\n{text}");
        assert!(text.contains("Hello, Claude!"), "canvas=\n{text}");
        assert!(
            text.contains("Syntax theme: Monokai Extended (ctrl+t to disable)"),
            "canvas=\n{text}"
        );
        assert!(
            text.contains("Enter to select · Esc to cancel"),
            "canvas=\n{text}"
        );
        assert!(
            !text.contains("Default dark color palette"),
            "ThemePicker options should not use the old invented descriptions; canvas=\n{text}"
        );
    }

    #[test]
    fn config_theme_picker_focus_previews_selected_palette_colors() {
        // Frame-driven: Down goes out once the picker is on screen, since the
        // picker, not Config, owns the submenu's keys.
        let canvases =
            drive_config_with_provider(vec![open_theme_submenu(), vec![press(KeyCode::Down)]]);
        let canvas = canvases
            .last()
            .expect("mock render should produce a canvas");
        let (title_x, title_y) = find_text(canvas, "Theme").expect("Theme title should render");
        let (added_x, added_y) =
            find_text(canvas, "Hello, Claude!").expect("diff preview should render added line");
        let (added_word_x, added_word_y) =
            find_text(canvas, "Claude").expect("word-level added highlight should render");
        let (removed_word_x, removed_word_y) =
            find_text(canvas, "World").expect("word-level removed highlight should render");

        assert_eq!(
            canvas
                .cell(title_x, title_y)
                .and_then(|cell| cell.text_style())
                .and_then(|style| style.color),
            Some(theme::LIGHT.permission)
        );
        assert_eq!(
            canvas
                .cell(added_x, added_y)
                .and_then(|cell| cell.background_color),
            Some(theme::LIGHT.diff_added)
        );
        assert_eq!(
            canvas
                .cell(added_word_x, added_word_y)
                .and_then(|cell| cell.background_color),
            Some(theme::LIGHT.diff_added_word)
        );
        assert_eq!(
            canvas
                .cell(removed_word_x, removed_word_y)
                .and_then(|cell| cell.background_color),
            Some(theme::LIGHT.diff_removed_word)
        );
    }

    #[test]
    fn config_theme_picker_escape_cancels_preview_palette() {
        // Down previews Light (checked, so the cancel is not vacuous); the
        // frame Esc produces must be back on Dark. It is read directly: a
        // reopened picker would preview the saved theme on mount and hide a
        // missing cancel.
        let canvases = drive_config_with_provider(vec![
            open_theme_submenu(),
            vec![press(KeyCode::Down)],
            vec![press(KeyCode::Esc)],
        ]);
        let (x, y) = find_text(&canvases[2], "Theme").expect("Theme title should render");
        assert_eq!(
            canvases[2]
                .cell(x, y)
                .and_then(|cell| cell.text_style())
                .and_then(|style| style.color),
            Some(theme::LIGHT.permission)
        );
        let after_escape = canvas_lines(&canvases[3]).join("\n");
        assert!(
            after_escape.contains("provider setting=dark current=dark")
                && !after_escape.contains("Choose the text style"),
            "{after_escape}"
        );
    }

    #[test]
    fn config_theme_submenu_ctrl_t_reaches_the_picker_binding() {
        // CC ThemePicker.tsx:61-83: inside the Theme submenu ctrl+t is the
        // picker's `theme:toggleSyntaxHighlighting` (its context outranks
        // Global's `app:toggleTodos`), and the toggle writes user settings,
        // so the config dir is a throwaway one.
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let dir = std::env::temp_dir().join(format!(
            "cometix-config-theme-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &dir);
        let _syntax = EnvVarGuard::unset("CLAUDE_CODE_SYNTAX_HIGHLIGHT");
        // Frame-driven: ctrl+t goes out once the picker registered its context.
        let canvases = drive_config_with_provider(vec![open_theme_submenu(), vec![ctrl_char('t')]]);
        let text = canvas_lines(canvases.last().unwrap()).join("\n");
        let _ = fs::remove_dir_all(&dir);

        assert!(
            text.contains("Syntax highlighting disabled (ctrl+t to enable)"),
            "canvas=\n{text}"
        );
    }

    /// Opens the Model submenu and, once the picker shows, plays `keys`, one
    /// per frame (as `drive_output_style_submenu_text`).
    fn drive_model_submenu_text(keys: Vec<TerminalEvent>) -> String {
        let mut open = text_events("model");
        open.push(press(KeyCode::Enter));
        open.push(press(KeyCode::Char(' ')));
        let mut batches: Vec<_> = open.into_iter().map(|event| (None, vec![event])).collect();
        let mut keys = keys.into_iter();
        batches.push((Some("Select model"), keys.next().into_iter().collect()));
        batches.extend(keys.map(|event| (None, vec![event])));
        let canvases =
            drive_harness_waiting(element!(ConfigWithProviderEchoHarness).into_any(), batches);
        canvas_lines(canvases.last().unwrap()).join("\n")
    }

    /// The model list's second entry, which Down then Enter selects: CC
    /// `modelOptions.ts:325-341` (first-party pay-as-you-go: Sonnet 1M after
    /// the default) and `:272-288` (internal: merged Opus 1M). The row shows
    /// the raw value (`Config.tsx:949`).
    fn second_model_option() -> &'static str {
        use crate::utils::build_profile::{InternalCapability, has_internal_capability};
        if has_internal_capability(InternalCapability::Models) {
            "opus[1m]"
        } else {
            "sonnet[1m]"
        }
    }

    audience_tests!(#[test] fn config_model_picker_renders_official_modelpicker_shape);

    fn config_model_picker_renders_official_modelpicker_shape(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        use crate::utils::build_profile::{InternalCapability, has_internal_capability};
        let _isolated = IsolatedModelOptions::locked();
        let text = drive_model_submenu_text(Vec::new());
        let default_description = if has_internal_capability(InternalCapability::Models) {
            "Use the default model for Ants (currently Opus 4.6 (1M context))"
        } else {
            "Use the default model (currently Sonnet 4.6)"
        };

        assert!(text.contains("Select model"), "canvas=\n{text}");
        assert!(
            text.contains("Switch between Claude models."),
            "ModelPicker header copy should match official; canvas=\n{text}"
        );
        assert!(
            text.contains("specify with --model."),
            "ModelPicker header should include official --model hint; canvas=\n{text}"
        );
        assert!(
            text.lines().any(|line| {
                line.contains("Default (recommended)") && line.contains(default_description)
            }),
            "ModelPicker should use official compact rows with inline descriptions; canvas=\n{text}"
        );
        assert!(
            text.contains("● High effort (default)"),
            "ModelPicker should render the effort indicator; canvas=\n{text}"
        );
        assert!(
            text.contains("← → to adjust"),
            "ModelPicker should render effort adjustment hint; canvas=\n{text}"
        );
        assert!(
            text.contains("Enter to confirm · Esc to cancel"),
            "Config-owned ModelPicker footer should match official KeyboardShortcutHint copy; canvas=\n{text}"
        );
        assert!(
            !text.contains("Enter confirm · Esc cancel"),
            "ModelPicker footer should not use the old non-official terse copy; canvas=\n{text}"
        );
    }

    #[test]
    fn config_model_picker_effort_cycle_updates_visual_preview_only() {
        let _isolated = IsolatedModelOptions::locked();
        let text = drive_model_submenu_text(vec![press(KeyCode::Down), press(KeyCode::Right)]);

        assert!(
            text.contains("◈ Max effort"),
            "Right should walk High → Max without confirming the submenu; canvas=\n{text}"
        );
        assert!(
            !crate::utils::session_storage::is_session_write_enabled(),
            "ModelPicker effort previews must not imply session writes"
        );
    }

    audience_tests!(#[test] fn config_model_selection_sets_the_main_loop_model_the_row_shows);

    fn config_model_selection_sets_the_main_loop_model_the_row_shows(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        // CC `Config.tsx:309-334`: selecting sets AppState `mainLoopModel`
        // (which `onChangeAppState` persists); the row reads it back (`:949`).
        let _isolated = IsolatedModelOptions::locked();
        let text = drive_model_submenu_text(vec![press(KeyCode::Down), press(KeyCode::Enter)]);

        assert!(
            text.lines()
                .any(|line| line.contains("Model") && line.contains(second_model_option())),
            "selecting a ModelPicker option should set the model the row shows; canvas=\n{text}"
        );
        assert!(
            !text.contains("Select model"),
            "ModelPicker should close after selection; canvas=\n{text}"
        );
        assert!(
            !crate::utils::session_storage::is_session_write_enabled(),
            "ModelPicker selections must not imply session writes"
        );
    }

    #[test]
    fn config_output_style_picker_renders_official_built_in_options() {
        let _lock = env_lock().lock().unwrap();
        let temp_root = std::env::temp_dir().join(format!(
            "cometix-config-output-style-{}",
            uuid::Uuid::new_v4()
        ));
        let cwd = temp_root.join("repo");
        let config_home = temp_root.join("config");
        fs::create_dir_all(&cwd).unwrap();
        fs::create_dir_all(&config_home).unwrap();
        let _config_guard = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_home);
        let _cwd_guard = CurrentDirGuard::set(&cwd);
        let text = drive_output_style_submenu_text(Vec::new());
        let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let _ = fs::remove_dir_all(&temp_root);

        assert!(
            normalized.contains("Preferred output style"),
            "OutputStylePicker title should render; canvas=\n{text}"
        );
        assert!(
            normalized.contains("This changes how Claude Code communicates with you"),
            "official OutputStylePicker copy should render; canvas=\n{text}"
        );
        assert!(
            normalized.contains(
                "Claude completes coding tasks efficiently and provides concise responses"
            ),
            "Default output style description should match official fallback copy; canvas=\n{text}"
        );
        assert!(
            normalized.contains("Claude explains its implementation choices and codebase patterns"),
            "Explanatory output style description should match official copy; canvas=\n{text}"
        );
        assert!(
            normalized.contains(
                "Claude pauses and asks you to write small pieces of code for hands-on practice"
            ),
            "Learning output style description should match official copy; canvas=\n{text}"
        );
        assert!(
            text.lines().any(|line| {
                line.contains("Default")
                    && line.contains(
                        "Claude completes coding tasks efficiently and provides concise responses",
                    )
            }),
            "OutputStylePicker should use official compact two-column rows, not expanded description rows; canvas=\n{text}"
        );
        assert!(
            text.contains("Enter to confirm · Esc to cancel"),
            "Config-owned footer should render outside the hideInputGuide picker; canvas=\n{text}"
        );
        assert!(
            !text.contains("Concise"),
            "invented OutputStyle option should be removed; canvas=\n{text}"
        );
        assert!(
            !text.contains("Completes coding tasks efficiently and concisely"),
            "old non-official description should not render; canvas=\n{text}"
        );
    }

    #[test]
    fn config_output_style_escape_and_n_close_the_picker() {
        // CC OutputStylePicker.tsx:72 `<Dialog onCancel={onCancel}>` and
        // Config.tsx:1959-1962. The port's Dialog had a no-op cancel that
        // swallowed both keys. F12 is a key nothing binds: its frame shows
        // the settled cancel.
        for key in [KeyCode::Esc, KeyCode::Char('n')] {
            let text = drive_output_style_submenu_text(vec![press(key), press(KeyCode::F(12))]);
            assert!(
                !text.contains("Preferred output style"),
                "{key:?}: canvas=\n{text}"
            );
            assert!(
                text.lines()
                    .any(|line| line.contains("Output style") && line.contains("default")),
                "{key:?}: the row keeps its value; canvas=\n{text}"
            );
        }
    }

    #[test]
    fn config_root_takes_the_full_width_under_a_row_parent() {
        // CC Config.tsx:1789-1791 `width="100%"`: under a row parent — CC's
        // Tab (Tabs.tsx:308), or this harness's root — Config would shrink to
        // its widest row without it. The search box stretches across Config.
        let canvases = render_with_config(Vec::new(), (100, 24));
        let lines = canvas_lines(canvases.last().unwrap());
        let top = lines
            .iter()
            .find(|line| line.contains('╭'))
            .unwrap_or_else(|| panic!("no search box; canvas=\n{}", lines.join("\n")));
        assert_eq!(top.trim_end().chars().count(), 100, "{top:?}");
        assert!(
            top.starts_with('╭') && top.trim_end().ends_with('╮'),
            "{top:?}"
        );
    }

    #[test]
    fn config_list_ignores_ctrl_and_alt_letters_instead_of_searching() {
        // CC Config.tsx:1770 `if (e.ctrl || e.meta) return`: a modified
        // letter neither starts a search nor is consumed. Ctrl+W and Alt+Q
        // are bound nowhere by default.
        for modifier in [KeyModifiers::CONTROL, KeyModifiers::ALT] {
            let letter = if modifier == KeyModifiers::CONTROL {
                'w'
            } else {
                'q'
            };
            let mut modified = KeyEvent::new(KeyEventKind::Press, KeyCode::Char(letter));
            modified.modifiers = modifier;
            let text =
                drive_config_keys_text(vec![press(KeyCode::Enter), TerminalEvent::Key(modified)]);
            assert!(
                !text.contains(&format!("⌕ {letter}")),
                "{modifier:?}: canvas=\n{text}"
            );
            assert!(
                text.contains("Search settings"),
                "{modifier:?}: canvas=\n{text}"
            );
        }
    }

    #[test]
    fn config_tab_right_and_left_preview_streaming_text_like_space() {
        // CC Config.tsx:1761-1765: Left/Right/Tab run `toggleSetting()`, the
        // function select:accept (Space in Settings) runs, so each sets the
        // Streaming text mode in AppState and localSettings as Space does.
        // Shift+Tab is `tab` to Ink and BackTab to crossterm.
        let _lock = env_lock().lock().unwrap();
        for key in [
            KeyCode::Tab,
            KeyCode::BackTab,
            KeyCode::Right,
            KeyCode::Left,
            KeyCode::Char(' '),
        ] {
            let writes = IsolatedSettingsWrites::new();
            let mut keys = text_events("streaming");
            keys.push(press(KeyCode::Enter));
            keys.push(press(key));
            let text = drive_config_keys_text(keys);
            assert!(text.contains("streaming=line"), "{key:?}: canvas=\n{text}");
            assert_eq!(
                writes.local_settings(),
                Some(serde_json::json!({ "streamingTextDisplay": "line" })),
                "{key:?}"
            );
        }
    }

    #[test]
    fn config_output_style_selection_writes_local_settings() {
        // CC `Config.tsx:1939-1948`: the row shows the style and it is
        // written to localSettings.
        let _lock = env_lock().lock().unwrap();
        let writes = IsolatedSettingsWrites::new();
        let text = drive_output_style_submenu_text(vec![
            press(KeyCode::Down),
            press(KeyCode::Enter),
            press(KeyCode::F(12)),
        ]);

        assert!(
            text.contains("Output style") && text.contains("Explanatory"),
            "selecting an OutputStylePicker option should update the row value; canvas=\n{text}"
        );
        assert!(
            !text.contains("Preferred output style"),
            "OutputStylePicker should close after selection; canvas=\n{text}"
        );
        assert_eq!(
            writes.local_settings(),
            Some(serde_json::json!({ "outputStyle": "Explanatory" }))
        );
        assert!(
            !crate::utils::session_storage::is_session_write_enabled(),
            "the output style write must not imply session writes"
        );
    }

    #[test]
    fn config_language_submenu_uses_official_free_text_input() {
        let mut events = text_events("language");
        events.push(press(KeyCode::Enter));
        events.push(press(KeyCode::Char(' ')));
        let text = render_text_with_events(events);

        assert!(
            text.contains("Enter your preferred response and voice language:"),
            "Language submenu should render the official free-text prompt; canvas=\n{text}"
        );
        assert!(
            text.contains("e.g., Japanese") && text.contains("Español"),
            "Language submenu should show the official free-text placeholder; canvas=\n{text}"
        );
        assert!(
            !text.contains("Respond in Japanese"),
            "Language submenu should no longer render the old preset list seam; canvas=\n{text}"
        );
        assert!(
            text.contains("Enter to confirm · Esc to cancel"),
            "Config embeds the official Byline footer around LanguagePicker; canvas=\n{text}"
        );
        assert!(
            !text.contains("Enter confirm · Esc cancel"),
            "LanguagePicker footer copy should use official KeyboardShortcutHint text; canvas=\n{text}"
        );
    }

    #[test]
    fn config_language_submenu_styles_match_official_text_defaults() {
        let mut events = text_events("language");
        events.push(press(KeyCode::Enter));
        events.push(press(KeyCode::Char(' ')));
        let canvases = render_with_config(events, (100, 24));
        let canvas = canvases
            .last()
            .expect("mock render should produce a canvas");
        let text = canvas_lines(canvas).join("\n");

        let (pointer_x, pointer_y) = find_text(canvas, POINTER).expect("pointer should render");
        let pointer_style = canvas
            .resolved_text_style(pointer_x, pointer_y)
            .expect("pointer style should resolve");
        assert_eq!(
            pointer_style.color, None,
            "Official LanguagePicker pointer uses terminal/default foreground; canvas=\n{text}"
        );

        let (footer_x, footer_y) = find_text(canvas, "Leave empty for default (English)")
            .expect("dim footer should render");
        let footer_style = canvas
            .resolved_text_style(footer_x, footer_y)
            .expect("footer style should resolve");
        assert_eq!(
            footer_style.color,
            Some(theme::current().inactive),
            "Official LanguagePicker dimColor maps to the inactive foreground; canvas=\n{text}"
        );

        let (byline_x, byline_y) = find_text(canvas, "Enter to confirm · Esc to cancel")
            .expect("Config-owned LanguagePicker byline should render");
        let byline_style = canvas
            .resolved_text_style(byline_x, byline_y)
            .expect("byline style should resolve");
        assert_eq!(
            byline_style.color,
            Some(theme::current().inactive),
            "Config-owned LanguagePicker footer uses official dimColor styling; canvas=\n{text}"
        );
    }

    #[test]
    fn config_language_free_text_submit_writes_the_language() {
        // CC `Config.tsx:1980-1989`: the row shows the language and it is
        // written to userSettings.
        let _lock = env_lock().lock().unwrap();
        let writes = IsolatedSettingsWrites::new();
        let mut events = text_events("language");
        events.push(press(KeyCode::Enter));
        events.push(press(KeyCode::Char(' ')));
        events.extend("Korean".chars().map(|ch| press(KeyCode::Char(ch))));
        events.push(press(KeyCode::Enter));
        let text = render_text_with_events(events);

        assert!(
            text.contains("Korean"),
            "Language free-text submit should update the displayed value; canvas=\n{text}"
        );
        assert!(
            !text.contains("Enter to confirm · Esc to cancel"),
            "Language submenu should close after submit; canvas=\n{text}"
        );
        assert_eq!(
            writes.user_settings(),
            Some(serde_json::json!({ "language": "Korean" }))
        );
        assert!(
            !crate::utils::session_storage::is_session_write_enabled(),
            "the language write must not imply session writes"
        );
    }

    #[test]
    fn config_language_picker_types_settings_keys_as_text() {
        // CC LanguagePicker.tsx:23-25: the Settings context keeps `n` (and
        // the list's j / k / space) as text while the picker is open.
        let _lock = env_lock().lock().unwrap();
        let _writes = IsolatedSettingsWrites::new();
        let mut events = text_events("language");
        events.push(press(KeyCode::Enter));
        events.push(press(KeyCode::Char(' ')));
        events.extend("nj k".chars().map(|ch| press(KeyCode::Char(ch))));
        events.push(press(KeyCode::Enter));
        let text = render_text_with_events(events);

        assert!(
            text.contains("nj k"),
            "keys bound in the Settings list must be typed into the picker; canvas=\n{text}"
        );
        assert!(
            !text.contains("Enter to confirm · Esc to cancel"),
            "Enter should submit and close the picker; canvas=\n{text}"
        );
    }

    #[test]
    fn config_language_picker_escape_cancels_without_applying() {
        // TextInput's Escape arms the "Esc again to clear" notification
        // timer before confirm:no cancels (CC useTextInput.ts:320-329).
        crate::utils::process_runtime::initialize_test_process_runtime();
        let mut events = text_events("language");
        events.push(press(KeyCode::Enter));
        events.push(press(KeyCode::Char(' ')));
        events.extend("Korean".chars().map(|ch| press(KeyCode::Char(ch))));
        events.push(press(KeyCode::Esc));
        let text = render_text_with_events(events);

        assert!(
            !text.contains("Enter your preferred response and voice language:"),
            "confirm:no should close the picker; canvas=\n{text}"
        );
        assert!(
            !text.contains("Korean") && text.contains("Default (English)"),
            "a cancelled picker leaves the language row unchanged; canvas=\n{text}"
        );
    }
    #[component]
    fn ConfigSearchPeerFrame(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let header = hooks.use_state(|| false);
        let mut forwarded = hooks.use_state(String::new);
        let mut owns_escape = hooks.use_state(|| false);
        // Observe events only after the real Config child has had its turn.
        // No app:interrupt handler is registered: source Settings owns C/D.
        hooks.use_propagated_terminal_events(move |event| {
            if let TerminalEvent::Key(key) = event.event() {
                if key.kind != KeyEventKind::Release
                    && key.modifiers.contains(KeyModifiers::CONTROL)
                {
                    if let KeyCode::Char(c @ ('c' | 'd')) = key.code {
                        let mut next = forwarded.read().clone();
                        next.push(c);
                        forwarded.set(next);
                        event.stop_propagation();
                    }
                }
            }
        });
        element! {
            View(flex_direction: FlexDirection::Column) {
                Text(content: format!("peer-header={} forwarded={} owns-escape={}", header.get(), forwarded.read().as_str(), owns_escape.get()))
                Config(
                    max_visible: Some(8u32),
                    header_focused: header.get(),
                    on_focus_header: move |_| { let mut header = header; header.set(true); },
                    on_is_search_mode_change: move |value| owns_escape.set(value),
                )
            }
        }
    }

    #[component]
    fn ConfigSearchPeerHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let runtime = crate::keybindings::keybinding_provider_setup::use_keybinding_setup(
            &mut hooks,
            crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings(),
        );
        let store =
            hooks.use_const(|| crate::state::store::AppStore::new(Default::default(), None));
        element! {
            ContextProvider(value: Context::owned(runtime)) {

                ContextProvider(value: Context::owned(*theme::current())) {
                    ContextProvider(value: Context::owned(store.clone())) {
                        FocusScope(handle_keys: false) { ConfigSearchPeerFrame }
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn config_search_matches_official_paste_header_and_ctrl_passthrough() {
        // Actual source Config.tsx:278-285 options + full useSearchInput were
        // executed in consumer-search-peer-oracle.json. Meta+Backspace on an
        // empty query stays active; C/D passthrough leaves query untouched;
        // Up invokes focusHeader without clearing query or committing search.
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let (sender, receiver) = async_channel::unbounded();
        let mut app = element! { ConfigSearchPeerHarness };
        let mut frames = Box::pin(app.mock_terminal_render_loop(
            MockTerminalConfig::with_events(receiver).with_size(100, 24),
        ));
        let mut step = 0usize;
        loop {
            let canvas = frames
                .next()
                .await
                .expect("Config terminal must stay mounted");
            let last = canvas_lines(&canvas).join("\n");
            let before = step;
            match step {
                0 if last.contains("Search settings") && last.contains("owns-escape=true") => {
                    let mut key = KeyEvent::new(KeyEventKind::Press, KeyCode::Backspace);
                    key.modifiers = KeyModifiers::ALT;
                    sender.send(TerminalEvent::Key(key)).await.unwrap();
                    sender
                        .send(TerminalEvent::Paste("zz-search🙂".to_string()))
                        .await
                        .unwrap();
                    step = 1;
                }
                1 if last.contains("zz-search🙂") => {
                    assert!(
                        last.contains("peer-header=false forwarded= owns-escape=true"),
                        "{last}"
                    );
                    let mut key = KeyEvent::new(KeyEventKind::Press, KeyCode::Char('c'));
                    key.modifiers = KeyModifiers::CONTROL;
                    sender.send(TerminalEvent::Key(key)).await.unwrap();
                    step = 2;
                }
                2 if last.contains("forwarded=c owns-escape=true") => {
                    assert!(
                        last.contains("zz-search🙂"),
                        "Ctrl+C must not clear search: {last}"
                    );
                    let mut key = KeyEvent::new(KeyEventKind::Press, KeyCode::Char('d'));
                    key.modifiers = KeyModifiers::CONTROL;
                    sender.send(TerminalEvent::Key(key)).await.unwrap();
                    step = 3;
                }
                3 if last.contains("forwarded=cd owns-escape=true") => {
                    assert!(
                        last.contains("zz-search🙂"),
                        "Ctrl+D must not delete search: {last}"
                    );
                    sender
                        .send(TerminalEvent::Key(KeyEvent::new(
                            KeyEventKind::Press,
                            KeyCode::Up,
                        )))
                        .await
                        .unwrap();
                    step = 4;
                }
                4 if last.contains("peer-header=true forwarded=cd owns-escape=false") => {
                    assert!(last.contains("zz-search🙂"), "Up must retain query: {last}");
                    break;
                }
                _ => {}
            }
            if step != before {
                eprintln!("Config search flow: step {step}");
            }
        }
        assert_eq!(step, 4);
    }

    /// A config directory and a project of the test's own for the settings a
    /// row or submenu writes. `update_settings_for_source` does not consult
    /// the write gate, so without this a test that changes a settings row
    /// writes into the run's shared harness config directory and project.
    /// Global config writes stay dry runs (writes are not enabled).
    struct IsolatedSettingsWrites {
        config_dir: PathBuf,
        project: crate::utils::test_env::TempProjectDir,
        _config: EnvVarGuard,
    }

    impl IsolatedSettingsWrites {
        fn new() -> Self {
            let config_dir = crate::utils::node_os::tmpdir().join(format!(
                "cometix-config-settings-{}",
                uuid::Uuid::new_v4().simple()
            ));
            fs::create_dir_all(&config_dir).unwrap();
            let config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_dir);
            let project = crate::utils::test_env::TempProjectDir::with_files(&[]);
            crate::utils::settings::settings_cache::reset_settings_cache();
            Self {
                config_dir,
                project,
                _config: config,
            }
        }

        fn read(path: &std::path::Path) -> Option<serde_json::Value> {
            let text = fs::read_to_string(path).ok()?;
            Some(serde_json::from_str(&text).unwrap())
        }

        fn user_settings(&self) -> Option<serde_json::Value> {
            Self::read(&self.config_dir.join("settings.json"))
        }

        fn local_settings(&self) -> Option<serde_json::Value> {
            Self::read(&self.project.path().join(".claude/settings.local.json"))
        }
    }

    impl Drop for IsolatedSettingsWrites {
        fn drop(&mut self) {
            crate::utils::settings::settings_cache::reset_settings_cache();
            let _ = fs::remove_dir_all(&self.config_dir);
        }
    }

    type CloseLog = Arc<std::sync::Mutex<Vec<crate::types::command::LocalCommandUiDone>>>;

    #[derive(Default, Props)]
    struct ConfigWriteHarnessProps {
        store: Option<crate::state::store::AppStore>,
        closes: Option<CloseLog>,
        has_assistant_messages: bool,
        /// Mount Config inside Settings, as `/config` does, rather than alone.
        through_settings: bool,
        is_connected_to_ide: bool,
    }

    /// How the write fixture mounts Config: the command context values
    /// Settings hands down, and whether Settings is there at all.
    #[derive(Clone, Copy, Default)]
    struct ConfigMount {
        has_assistant_messages: bool,
        through_settings: bool,
        is_connected_to_ide: bool,
    }

    /// The project entry [`ProjectEntryWriter`] writes, standing for another
    /// session's (or the trust dialog's) write while /config is open.
    const PROBE_PROJECT: &str = "/probe/other-project";

    /// Writes a trusted project entry to the global config when F11 arrives:
    /// a write made while the dialog is open, by code other than Config.
    #[component]
    fn ProjectEntryWriter(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        hooks.use_terminal_events(|event| {
            if let TerminalEvent::Key(KeyEvent {
                code: KeyCode::F(11),
                kind: KeyEventKind::Press,
                ..
            }) = event
            {
                crate::utils::config::save_global_config(|config| {
                    config
                        .projects
                        .entry(PROBE_PROJECT.to_string())
                        .or_default()
                        .has_trust_dialog_accepted = Some(true);
                })
                .unwrap();
            }
        });
        element!(View)
    }

    #[component]
    fn ConfigWriteHarness(
        props: &ConfigWriteHarnessProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        use crate::components::design_system::theme_provider::{ThemeProvider, ThemeSaveHandler};
        let keybinding_runtime =
            crate::keybindings::keybinding_provider_setup::use_keybinding_setup(
                &mut hooks,
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings(),
            );
        let store = props.store.clone().expect("the fixture supplies a store");
        let closes = props
            .closes
            .clone()
            .expect("the fixture supplies a close log");
        let has_assistant_messages = props.has_assistant_messages;
        let through_settings = props.through_settings;
        let is_connected_to_ide = props.is_connected_to_ide;
        // CC `ThemeProvider.tsx:51` `defaultSaveTheme`: the theme goes to the
        // global config and nowhere else.
        let save_theme: ThemeSaveHandler = std::sync::Arc::new(|setting: ThemeSetting| {
            let value = setting.setting_value().to_string();
            crate::utils::config::save_global_config(move |config| {
                config.theme = Some(value.clone())
            })
            .unwrap();
        });
        element! {
            ContextProvider(value: Context::owned(keybinding_runtime)) {
                ThemeProvider(
                    initial_state: Some(ThemeSetting::Named(ThemeName::Dark)),
                    on_theme_save: Some(save_theme),
                ) {
                    crate::state::app_state::AppStateProvider(
                        prebuilt_store: Some(store),
                        children: crate::state::app_state::ProviderChildren::new(move || {
                            let closes = closes.clone();
                            let config = if through_settings {
                                element! {
                                    super::super::Settings(
                                        default_tab: Some(super::super::SettingsTab::Config),
                                        has_assistant_messages: has_assistant_messages,
                                        is_connected_to_ide: is_connected_to_ide,
                                        on_close: move |done| {
                                            closes.lock().unwrap().push(done);
                                        },
                                    )
                                }
                                .into_any()
                            } else {
                                element! {
                                    Config(
                                        max_visible: Some(40u32),
                                        header_focused: false,
                                        has_assistant_messages: has_assistant_messages,
                                        is_connected_to_ide: is_connected_to_ide,
                                        on_close: move |done| {
                                            closes.lock().unwrap().push(done);
                                        },
                                    )
                                }
                                .into_any()
                            };
                            element! {
                                View(flex_direction: FlexDirection::Column) {
                                    ProjectEntryWriter
                                    #(config)
                                }
                            }
                            .into_any()
                        }),
                    )
                }
            }
        }
    }

    /// A Config with config writes on, against a config directory and a
    /// project of its own, so a test reads back what the rows wrote. The
    /// global config is read from disk (no test override), as
    /// `{ ...getGlobalConfig() }` re-reads it after each write.
    struct ConfigWriteFixture {
        config_dir: PathBuf,
        project: crate::utils::test_env::TempProjectDir,
        store: crate::state::store::AppStore,
        closes: CloseLog,
        _guards: Vec<EnvVarGuard>,
    }

    impl ConfigWriteFixture {
        fn new(
            global_config: serde_json::Value,
            user_settings: Option<serde_json::Value>,
            local_settings: Option<serde_json::Value>,
        ) -> Self {
            Self::with_project_settings(global_config, user_settings, local_settings, None)
        }

        fn with_project_settings(
            global_config: serde_json::Value,
            user_settings: Option<serde_json::Value>,
            local_settings: Option<serde_json::Value>,
            project_settings: Option<serde_json::Value>,
        ) -> Self {
            let mut files = Vec::new();
            if let Some(local) = local_settings {
                files.push((".claude/settings.local.json".to_string(), local.to_string()));
            }
            if let Some(project) = project_settings {
                files.push((".claude/settings.json".to_string(), project.to_string()));
            }
            Self::with_project_files(global_config, user_settings, files)
        }

        fn with_project_files(
            global_config: serde_json::Value,
            user_settings: Option<serde_json::Value>,
            project_files: Vec<(String, String)>,
        ) -> Self {
            let config_dir = crate::utils::node_os::tmpdir().join(format!(
                "cometix-config-writes-{}",
                uuid::Uuid::new_v4().simple()
            ));
            fs::create_dir_all(&config_dir).unwrap();
            let mut guards = vec![
                EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_dir),
                EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1"),
                EnvVarGuard::unset("ANTHROPIC_API_KEY"),
            ];
            // The Model submenu reads `getModelOptions`; the fresh config
            // directory has no credentials, and these pin the rest.
            guards.extend(IsolatedModelOptions::clear_model_env());
            fs::write(
                crate::utils::env::get_global_claude_file(),
                global_config.to_string(),
            )
            .unwrap();
            if let Some(user) = user_settings {
                fs::write(config_dir.join("settings.json"), user.to_string()).unwrap();
            }
            let files: Vec<(&str, &str)> = project_files
                .iter()
                .map(|(path, contents)| (path.as_str(), contents.as_str()))
                .collect();
            let project = crate::utils::test_env::TempProjectDir::with_files(&files);
            crate::utils::config::set_test_global_config(None);
            crate::utils::settings::settings_cache::reset_settings_cache();
            let mut initial = crate::state::app_state_store::AppState::default();
            initial.settings = Arc::new(crate::utils::settings::get_initial_settings());
            let store = crate::state::store::AppStore::new(initial, None);
            Self {
                config_dir,
                project,
                store,
                closes: Arc::default(),
                _guards: guards,
            }
        }

        fn play(&self, events: Vec<TerminalEvent>) -> Vec<Canvas> {
            play_events(
                element!(ConfigWriteHarness(
                    store: Some(self.store.clone()),
                    closes: Some(self.closes.clone()),
                ))
                .into_any(),
                (100, 60),
                events,
            )
        }

        /// One key per batch with the command context's assistant messages
        /// set as given; returns the settled frames, `keys.len() + 1` of
        /// them, the `i`th showing the first `i` keys handled.
        fn play_settled(
            &self,
            events: Vec<TerminalEvent>,
            has_assistant_messages: bool,
        ) -> Vec<String> {
            self.play_settled_mounted(
                events,
                ConfigMount {
                    has_assistant_messages,
                    ..ConfigMount::default()
                },
            )
        }

        /// [`Self::play_settled`] with Config inside Settings.
        fn play_settled_in_settings(
            &self,
            events: Vec<TerminalEvent>,
            has_assistant_messages: bool,
        ) -> Vec<String> {
            self.play_settled_mounted(
                events,
                ConfigMount {
                    has_assistant_messages,
                    through_settings: true,
                    ..ConfigMount::default()
                },
            )
        }

        /// The last settled canvas after `events`, for cell styles.
        fn play_settled_canvas(&self, events: Vec<TerminalEvent>) -> Canvas {
            play_keys(
                element!(ConfigWriteHarness(
                    store: Some(self.store.clone()),
                    closes: Some(self.closes.clone()),
                ))
                .into_any(),
                (140, 60),
                KeyBatch::each(events),
            )
            .settled
            .pop()
            .expect("a settled frame")
        }

        fn play_settled_mounted(
            &self,
            events: Vec<TerminalEvent>,
            mount: ConfigMount,
        ) -> Vec<String> {
            play_keys(
                element!(ConfigWriteHarness(
                    store: Some(self.store.clone()),
                    closes: Some(self.closes.clone()),
                    has_assistant_messages: mount.has_assistant_messages,
                    through_settings: mount.through_settings,
                    is_connected_to_ide: mount.is_connected_to_ide,
                ))
                .into_any(),
                (140, 60),
                KeyBatch::each(events),
            )
            .settled
            .iter()
            .map(|canvas| canvas_lines(canvas).join("\n"))
            .collect()
        }

        fn global_config_file(&self) -> serde_json::Value {
            let text = fs::read_to_string(crate::utils::env::get_global_claude_file()).unwrap();
            serde_json::from_str(&text).unwrap()
        }

        fn user_settings_file(&self) -> serde_json::Value {
            let text = fs::read_to_string(self.config_dir.join("settings.json")).unwrap();
            serde_json::from_str(&text).unwrap()
        }

        fn local_settings_file(&self) -> serde_json::Value {
            let text = fs::read_to_string(self.project.path().join(".claude/settings.local.json"))
                .unwrap();
            serde_json::from_str(&text).unwrap()
        }

        fn closes(&self) -> Vec<(Option<String>, bool)> {
            self.closes
                .lock()
                .unwrap()
                .iter()
                .map(|done| {
                    (
                        done.result.clone(),
                        done.display == Some(crate::types::command::CommandResultDisplay::System),
                    )
                })
                .collect()
        }
    }

    impl Drop for ConfigWriteFixture {
        fn drop(&mut self) {
            crate::utils::settings::settings_cache::reset_settings_cache();
            let _ = fs::remove_dir_all(&self.config_dir);
        }
    }

    fn dismissed() -> (Option<String>, bool) {
        (Some("Config dialog dismissed".to_string()), true)
    }

    /// CC `Config.tsx:363-365`, `:1383-1390`, `:1451-1452`: the row writes
    /// the global config at once; Enter only reports it.
    #[test]
    fn config_global_rows_write_the_global_config_and_enter_reports_them() {
        let _lock = env_lock().lock().unwrap();
        let fixture = ConfigWriteFixture::new(serde_json::json!({}), None, None);
        let mut events = text_events("auto-compact");
        events.extend([
            press(KeyCode::Enter),
            press(KeyCode::Char(' ')),
            press(KeyCode::Enter),
        ]);
        fixture.play(events);

        assert_eq!(
            fixture.global_config_file()["autoCompactEnabled"],
            serde_json::json!(false)
        );
        assert_eq!(
            fixture.closes(),
            vec![(Some("Disabled auto-compact".to_string()), false)]
        );
    }

    /// CC `:770-789` and `:1342-1349`: an enum row writes its next option.
    #[test]
    fn config_enum_rows_write_their_next_option_to_the_global_config() {
        let _lock = env_lock().lock().unwrap();
        let fixture = ConfigWriteFixture::new(serde_json::json!({}), None, None);
        let mut events = text_events("notifications");
        events.extend([
            press(KeyCode::Enter),
            press(KeyCode::Char(' ')),
            press(KeyCode::Enter),
        ]);
        fixture.play(events);

        assert_eq!(
            fixture.global_config_file()["preferredNotifChannel"],
            serde_json::json!("iterm2")
        );
        assert_eq!(
            fixture.closes(),
            vec![(
                Some(format!("Set notifications to {}", bold("iterm2"))),
                false
            )]
        );
    }

    /// CC `:1557-1565`, `:1483`: Escape after a change writes the mount-time
    /// global config back, then dismisses.
    #[test]
    fn config_escape_after_a_change_restores_the_mount_time_global_config() {
        let _lock = env_lock().lock().unwrap();
        let fixture =
            ConfigWriteFixture::new(serde_json::json!({ "editorMode": "vim" }), None, None);
        let mut events = text_events("auto-compact");
        events.extend([
            press(KeyCode::Enter),
            press(KeyCode::Char(' ')),
            press(KeyCode::Esc),
        ]);
        fixture.play(events);

        let config = crate::utils::config::load_global_config();
        assert_eq!(config.auto_compact_enabled, Some(true));
        assert_eq!(config.editor_mode.as_deref(), Some("vim"));
        assert_eq!(fixture.closes(), vec![dismissed()]);
    }

    /// CC `:269-271`: without a change, Escape writes nothing.
    #[test]
    fn config_open_then_escape_writes_nothing() {
        let _lock = env_lock().lock().unwrap();
        let fixture =
            ConfigWriteFixture::new(serde_json::json!({ "editorMode": "vim" }), None, None);
        let before = fs::read_to_string(crate::utils::env::get_global_claude_file()).unwrap();
        fixture.play(vec![press(KeyCode::Enter), press(KeyCode::Esc)]);

        assert_eq!(
            fs::read_to_string(crate::utils::env::get_global_claude_file()).unwrap(),
            before
        );
        assert!(!fixture.config_dir.join("settings.json").exists());
        assert!(
            !fixture
                .project
                .path()
                .join(".claude/settings.local.json")
                .exists()
        );
        assert_eq!(fixture.closes(), vec![dismissed()]);
    }

    /// CC `:336-353`: `changes` drops `verbose` when it was already there, so
    /// toggling twice closes as "dismissed"; the config and AppState are back
    /// at false.
    #[test]
    fn config_verbose_toggled_twice_leaves_no_summary_line() {
        let _lock = env_lock().lock().unwrap();
        let fixture = ConfigWriteFixture::new(serde_json::json!({}), None, None);
        let mut events = text_events("verbose");
        events.extend([
            press(KeyCode::Enter),
            press(KeyCode::Char(' ')),
            press(KeyCode::Char(' ')),
            press(KeyCode::Enter),
        ]);
        fixture.play(events);

        // A value equal to the default is filtered from the file on write.
        assert_eq!(
            crate::utils::config::load_global_config().verbose,
            Some(false)
        );
        assert!(!fixture.store.get().verbose);
        assert_eq!(fixture.closes(), vec![dismissed()]);
    }

    /// CC `:1484-1545`: Escape restores AppState and writes the settings keys
    /// back from the per-source snapshots, keeping the user's permission
    /// arrays (the snapshot's own keys, not nulls for every absent field).
    #[test]
    fn config_escape_restores_app_state_and_keeps_snapshot_settings() {
        let _lock = env_lock().lock().unwrap();
        let fixture = ConfigWriteFixture::new(
            serde_json::json!({}),
            Some(serde_json::json!({
                "permissions": { "allow": ["Bash(ls)"], "defaultMode": "plan" },
                "language": "French",
            })),
            Some(serde_json::json!({ "spinnerTipsEnabled": false })),
        );
        let mut events = text_events("verbose");
        events.extend([
            press(KeyCode::Enter),
            press(KeyCode::Char(' ')),
            press(KeyCode::Esc),
        ]);
        fixture.play(events);

        assert!(!fixture.store.get().verbose);
        assert_eq!(
            crate::utils::config::load_global_config().verbose,
            Some(false)
        );
        assert_eq!(
            fixture.user_settings_file(),
            serde_json::json!({
                "permissions": { "allow": ["Bash(ls)"], "defaultMode": "plan" },
                "language": "French",
            })
        );
        assert_eq!(
            fixture.local_settings_file(),
            serde_json::json!({ "spinnerTipsEnabled": false })
        );
        assert_eq!(fixture.closes(), vec![dismissed()]);
    }

    /// CC `:688`: the row shows `globalConfig.respectGitignore`, whatever the
    /// settings key the file picker also consults says.
    #[test]
    fn config_respect_gitignore_row_reads_the_global_config() {
        let _lock = env_lock().lock().unwrap();
        let fixture = ConfigWriteFixture::new(
            serde_json::json!({ "respectGitignore": false }),
            Some(serde_json::json!({ "respectGitignore": true })),
            None,
        );
        let frames = fixture.play(text_events("gitignore"));
        let text = canvas_lines(frames.last().expect("a frame")).join("\n");
        let row = text
            .lines()
            .find(|line| line.contains("Respect .gitignore"))
            .unwrap_or_else(|| panic!("the row should render; canvas=\n{text}"));
        assert!(row.contains("false"), "{row}");
    }

    /// CC `:1517-1520`: the snapshot's own permission keys, with
    /// `defaultMode` always present so a missing one deletes.
    #[test]
    fn permissions_restore_value_keeps_snapshot_keys_and_an_explicit_default_mode() {
        let mut settings = SettingsJson::default();
        assert_eq!(
            permissions_restore_value(Some(&settings)),
            serde_json::Value::Null
        );
        assert_eq!(permissions_restore_value(None), serde_json::Value::Null);
        settings.permissions = Some(crate::utils::settings::types::PermissionsSettings {
            allow: Some(vec!["Bash(ls)".to_string()]),
            ..Default::default()
        });
        assert_eq!(
            permissions_restore_value(Some(&settings)),
            serde_json::json!({ "allow": ["Bash(ls)"], "defaultMode": null })
        );
    }

    /// CC `:1486-1492`: a key the snapshot lacked restores as `undefined`.
    #[test]
    fn settings_restore_patch_deletes_keys_the_snapshot_lacked() {
        let mut settings = SettingsJson::default();
        settings.spinner_tips_enabled = Some(false);
        let patch = settings_restore_patch(
            Some(&settings),
            &["spinnerTipsEnabled", "prefersReducedMotion"],
        );
        assert_eq!(
            serde_json::Value::Object(patch),
            serde_json::json!({ "spinnerTipsEnabled": false, "prefersReducedMotion": null })
        );
        assert_eq!(
            serde_json::Value::Object(settings_restore_patch(None, &["language"])),
            serde_json::json!({ "language": null })
        );
    }

    /// The revert key lists name real `SettingsJson` keys: a misspelled one
    /// would restore nothing (serde camelCase acronyms have bitten here).
    #[test]
    fn config_revert_keys_are_settings_json_keys() {
        let value = serde_json::to_value(SettingsJson::default()).unwrap();
        let keys = value.as_object().unwrap();
        for key in LOCAL_SETTINGS_REVERT_KEYS
            .iter()
            .chain(USER_SETTINGS_REVERT_KEYS)
            .chain(&["useAutoModeDuringPlan", "permissions"])
        {
            assert!(keys.contains_key(*key), "{key} is not a SettingsJson key");
        }
    }

    /// CC `:958-959`, `:1053-1054`, `:858-862`, `:1097-1101`: each enum row's
    /// options in CC's cycling order and its value when the key is unset.
    #[test]
    fn config_rows_follow_cc_option_orders_and_unset_values() {
        let rows = items::default_items();
        let enum_row = |id: &str| {
            let row = rows.iter().find(|row| row.id == id).unwrap();
            let SettingValue::Enum { options, .. } = &row.value else {
                panic!("{id} should be an enum row");
            };
            (options.clone(), row.display_value())
        };
        assert_eq!(
            enum_row("diffTool"),
            (
                vec!["terminal".to_string(), "auto".to_string()],
                "auto".to_string()
            )
        );
        assert_eq!(
            enum_row("teammateMode"),
            (
                vec![
                    "auto".to_string(),
                    "tmux".to_string(),
                    "in-process".to_string()
                ],
                "auto".to_string()
            )
        );
        assert_eq!(
            enum_row("defaultView"),
            (
                vec![
                    "transcript".to_string(),
                    "chat".to_string(),
                    "default".to_string()
                ],
                "default".to_string()
            )
        );
        assert_eq!(
            enum_row("remoteControlAtStartup"),
            (
                vec![
                    "true".to_string(),
                    "false".to_string(),
                    "default".to_string()
                ],
                "default".to_string()
            )
        );
    }

    /// CC `config.ts:822-823`: the Escape's full overwrite keeps the project
    /// entries on disk, so one written while the dialog was open survives.
    #[test]
    fn config_escape_keeps_project_entries_written_while_open() {
        let _lock = env_lock().lock().unwrap();
        let fixture = ConfigWriteFixture::new(serde_json::json!({}), None, None);
        let mut events = text_events("auto-compact");
        events.extend([
            press(KeyCode::Enter),
            press(KeyCode::Char(' ')),
            press(KeyCode::F(11)),
            press(KeyCode::Esc),
        ]);
        fixture.play(events);

        let config = crate::utils::config::load_global_config();
        assert_eq!(config.auto_compact_enabled, Some(true));
        assert_eq!(
            config
                .projects
                .get(PROBE_PROJECT)
                .and_then(|project| project.has_trust_dialog_accepted),
            Some(true),
            "the project entry written while /config was open must survive"
        );
        assert_eq!(fixture.closes(), vec![dismissed()]);
    }

    /// CC: `setTheme` saves the theme but never calls `setGlobalConfig`, so
    /// the theme reaches `globalConfig` — and the summary — only with the
    /// next global-config row's `{ ...getGlobalConfig(), … }` re-read.
    #[test]
    fn config_theme_reaches_the_summary_with_the_next_global_change() {
        let _lock = env_lock().lock().unwrap();
        let fixture = ConfigWriteFixture::new(serde_json::json!({}), None, None);
        let mut events = text_events("theme");
        events.extend([
            press(KeyCode::Enter),
            press(KeyCode::Char(' ')),
            press(KeyCode::Down),
            press(KeyCode::Enter),
            press(KeyCode::Char('/')),
        ]);
        events.extend(text_events("auto-compact"));
        events.extend([
            press(KeyCode::Enter),
            press(KeyCode::Char(' ')),
            press(KeyCode::Enter),
        ]);
        fixture.play(events);

        assert_eq!(
            fixture.closes(),
            vec![(
                Some(format!(
                    "Set theme to {}\nDisabled auto-compact",
                    bold("light")
                )),
                false
            )]
        );
    }

    /// The other half: a theme change alone never reaches `globalConfig`, so
    /// Enter closes as "dismissed".
    #[test]
    fn config_theme_alone_closes_as_dismissed() {
        let _lock = env_lock().lock().unwrap();
        let fixture = ConfigWriteFixture::new(serde_json::json!({}), None, None);
        let mut events = text_events("theme");
        events.extend([
            press(KeyCode::Enter),
            press(KeyCode::Char(' ')),
            press(KeyCode::Down),
            press(KeyCode::Enter),
            press(KeyCode::Enter),
        ]);
        fixture.play(events);

        assert_eq!(
            crate::utils::config::load_global_config().theme.as_deref(),
            Some("light")
        );
        assert_eq!(fixture.closes(), vec![dismissed()]);
    }

    fn select_second_model() -> Vec<TerminalEvent> {
        let mut events = text_events("model");
        events.extend([
            press(KeyCode::Enter),
            press(KeyCode::Char(' ')),
            press(KeyCode::Down),
            press(KeyCode::Enter),
        ]);
        events
    }

    /// CC `:328-331`: `onChangeMainModelConfig` deletes `model` before adding
    /// it back, so a model chosen again after another change prints last.
    #[test]
    fn config_model_chosen_again_moves_last_in_the_summary() {
        let _lock = env_lock().lock().unwrap();
        let fixture = ConfigWriteFixture::new(serde_json::json!({}), None, None);
        let mut events = select_second_model();
        events.push(press(KeyCode::Char('/')));
        events.extend(text_events("verbose"));
        events.extend([
            press(KeyCode::Enter),
            press(KeyCode::Char(' ')),
            press(KeyCode::Char('/')),
        ]);
        events.extend(text_events("model"));
        events.extend([
            press(KeyCode::Enter),
            press(KeyCode::Char(' ')),
            press(KeyCode::Enter),
            press(KeyCode::Enter),
        ]);
        fixture.play(events);

        let closes = fixture.closes();
        assert_eq!(closes.len(), 1, "{closes:?}");
        let summary = closes[0].0.clone().unwrap();
        let lines: Vec<&str> = summary.lines().collect();
        assert_eq!(lines.len(), 2, "{summary}");
        assert!(lines[0].starts_with("Set verbose to"), "{summary}");
        assert!(lines[1].starts_with("Set model to"), "{summary}");
    }

    /// CC `:1526`: Escape restores the mount-time `mainLoopModel`.
    #[test]
    fn config_escape_restores_the_main_loop_model() {
        let _lock = env_lock().lock().unwrap();
        let fixture = ConfigWriteFixture::new(serde_json::json!({}), None, None);
        let initial = fixture.store.get().main_loop_model.clone();
        let mut events = select_second_model();
        events.push(press(KeyCode::Esc));
        fixture.play(events);

        assert_eq!(fixture.store.get().main_loop_model, initial);
        assert_eq!(fixture.closes(), vec![dismissed()]);
    }

    /// CC `:1612-1613`: opening a submenu does not set `isDirty` (only its
    /// completion does), so cancelling it and closing writes nothing.
    #[test]
    fn config_cancelled_submenu_leaves_escape_writing_nothing() {
        let _lock = env_lock().lock().unwrap();
        let fixture = ConfigWriteFixture::new(serde_json::json!({}), None, None);
        let mut events = text_events("theme");
        events.extend([
            press(KeyCode::Enter),
            press(KeyCode::Char(' ')),
            press(KeyCode::Esc),
            press(KeyCode::Esc),
        ]);
        fixture.play(events);

        assert!(!fixture.config_dir.join("settings.json").exists());
        assert!(
            !fixture
                .project
                .path()
                .join(".claude/settings.local.json")
                .exists()
        );
        assert_eq!(fixture.closes(), vec![dismissed()]);
    }

    /// CC `:1486-1521`: Escape writes the touched settings keys back from the
    /// per-source snapshots; keys the snapshots lacked are deleted.
    #[test]
    fn config_escape_restores_local_and_user_settings_keys() {
        let _lock = env_lock().lock().unwrap();
        let fixture = ConfigWriteFixture::new(serde_json::json!({}), None, None);
        let mut events = text_events("reduce motion");
        events.extend([
            press(KeyCode::Enter),
            press(KeyCode::Char(' ')),
            press(KeyCode::Char('/')),
        ]);
        events.extend(text_events("thinking"));
        events.extend([
            press(KeyCode::Enter),
            press(KeyCode::Char(' ')),
            press(KeyCode::Esc),
        ]);
        fixture.play(events);

        assert_eq!(fixture.local_settings_file(), serde_json::json!({}));
        assert_eq!(fixture.user_settings_file(), serde_json::json!({}));
        assert_eq!(fixture.closes(), vec![dismissed()]);
    }

    /// D1 (SECURITY DEVIATION): only `permissions.defaultMode` is written, so
    /// the project's rules do not leak into userSettings and the user's own
    /// permission keys stay.
    #[test]
    fn config_default_permission_mode_writes_only_the_mode() {
        let _lock = env_lock().lock().unwrap();
        let fixture = ConfigWriteFixture::with_project_settings(
            serde_json::json!({}),
            Some(serde_json::json!({ "permissions": { "allow": ["Bash(ls)"] } })),
            None,
            Some(serde_json::json!({
                "permissions": { "allow": ["Bash(make)"], "deny": ["Read(secret)"] }
            })),
        );
        let mut events = text_events("default permission");
        events.extend([
            press(KeyCode::Enter),
            press(KeyCode::Char(' ')),
            press(KeyCode::Enter),
        ]);
        fixture.play(events);

        assert_eq!(
            fixture.user_settings_file(),
            serde_json::json!({ "permissions": { "allow": ["Bash(ls)"], "defaultMode": "plan" } })
        );
        assert_eq!(
            fixture.closes(),
            vec![(
                Some(format!("Set defaultPermissionMode to {}", bold("plan"))),
                false
            )]
        );
    }

    /// The keys that put the Thinking mode row first in the list and then
    /// press it `toggles` times; the settled frame after the `n`th toggle is
    /// at `THINKING_KEYS_BEFORE_TOGGLE + n`.
    fn thinking_toggles(toggles: usize) -> Vec<TerminalEvent> {
        let mut events = text_events("thinking");
        events.push(press(KeyCode::Enter));
        events.extend(std::iter::repeat_with(|| press(KeyCode::Char(' '))).take(toggles));
        events
    }

    const THINKING_KEYS_BEFORE_TOGGLE: usize = "thinking".len() + 1;

    fn shows_thinking_warning(frame: &str) -> bool {
        frame.contains("Changing thinking mode mid-conversation will increase latency")
    }

    /// CC `:1592-1600`, `:1689-1690`: toggling away from the mount-time value
    /// warns once the conversation has an assistant message, and moving the
    /// selection clears it.
    #[test]
    fn config_thinking_toggle_warns_once_the_conversation_has_replies() {
        let _lock = env_lock().lock().unwrap();
        let fixture = ConfigWriteFixture::new(serde_json::json!({}), None, None);
        fixture
            .store
            .replace_with(|state| state.thinking_enabled = Some(true));
        let mut events = thinking_toggles(1);
        events.push(press(KeyCode::Down));
        let settled = fixture.play_settled(events, true);

        let toggled = &settled[THINKING_KEYS_BEFORE_TOGGLE + 1];
        assert!(shows_thinking_warning(toggled), "{toggled}");
        let moved = &settled[THINKING_KEYS_BEFORE_TOGGLE + 2];
        assert!(!shows_thinking_warning(moved), "{moved}");
    }

    /// CC `:1594-1596`: back at the mount-time value, the warning hides.
    #[test]
    fn config_thinking_toggled_back_hides_the_warning() {
        let _lock = env_lock().lock().unwrap();
        let fixture = ConfigWriteFixture::new(serde_json::json!({}), None, None);
        fixture
            .store
            .replace_with(|state| state.thinking_enabled = Some(true));
        let settled = fixture.play_settled(thinking_toggles(2), true);

        assert!(shows_thinking_warning(
            &settled[THINKING_KEYS_BEFORE_TOGGLE + 1]
        ));
        let back = &settled[THINKING_KEYS_BEFORE_TOGGLE + 2];
        assert!(!shows_thinking_warning(back), "{back}");
    }

    /// CC `:1597`: without an assistant message there is nothing to warn
    /// about.
    #[test]
    fn config_thinking_toggle_without_replies_never_warns() {
        let _lock = env_lock().lock().unwrap();
        let fixture = ConfigWriteFixture::new(serde_json::json!({}), None, None);
        let settled = fixture.play_settled(thinking_toggles(2), false);
        assert!(
            !settled.iter().any(|frame| shows_thinking_warning(frame)),
            "{}",
            settled.last().unwrap()
        );
    }

    /// CC's `thinkingEnabled` is a boolean on every interactive path
    /// (`main.tsx:3515-3540`, and `getDefaultAppState` takes
    /// `shouldEnableThinkingByDefault()`); only Rust's `AppState::default()`
    /// leaves it unset (`main.rs` sets it). This pins the comparison's shape
    /// there: CC's `===` against the mount-time value, which no boolean
    /// equals when unset, so toggling back to the shown `true` still warns.
    #[test]
    fn config_thinking_warning_with_an_unset_initial_value_stays_like_cc() {
        let _lock = env_lock().lock().unwrap();
        let fixture = ConfigWriteFixture::new(serde_json::json!({}), None, None);
        assert_eq!(fixture.store.get().thinking_enabled, None);
        let settled = fixture.play_settled(thinking_toggles(2), true);
        let back = &settled[THINKING_KEYS_BEFORE_TOGGLE + 2];
        assert!(
            back.contains("Thinking mode") && back.contains("true"),
            "{back}"
        );
        assert!(shows_thinking_warning(back), "{back}");
    }

    fn open_teammate_model() -> Vec<TerminalEvent> {
        let mut events = text_events("teammate model");
        events.extend([press(KeyCode::Enter), press(KeyCode::Char(' '))]);
        events
    }

    /// CC `:1866-1896`: choosing a teammate model writes the global config
    /// and reports it; `teammateModelDisplayString` names it.
    #[test]
    fn config_teammate_model_writes_the_global_config_and_reports_it() {
        let _lock = env_lock().lock().unwrap();
        let _swarms = EnvVarGuard::set("CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS", "1");
        let fixture = ConfigWriteFixture::new(serde_json::json!({}), None, None);
        let mut events = open_teammate_model();
        events.extend([
            press(KeyCode::Down),
            press(KeyCode::Enter),
            press(KeyCode::Enter),
        ]);
        fixture.play(events);

        let written = crate::utils::config::load_global_config()
            .teammate_default_model
            .expect("the choice is written")
            .expect("a model, not the leader's");
        assert_eq!(
            fixture.closes(),
            vec![(
                Some(format!(
                    "Set teammateDefaultModel to {}",
                    bold(&items::teammate_model_display_string(Some(Some(&written))))
                )),
                false
            )]
        );
    }

    /// CC `:1869-1877`: from unset, confirming the highlighted Default (null)
    /// would switch the Opus fallback to following the leader, so it does
    /// nothing.
    #[test]
    fn config_teammate_model_default_from_unset_is_a_no_op() {
        let _lock = env_lock().lock().unwrap();
        let _swarms = EnvVarGuard::set("CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS", "1");
        let fixture = ConfigWriteFixture::new(serde_json::json!({}), None, None);
        let mut events = open_teammate_model();
        events.extend([press(KeyCode::Enter), press(KeyCode::Enter)]);
        fixture.play(events);

        assert_eq!(
            crate::utils::config::load_global_config().teammate_default_model,
            None
        );
        assert_eq!(fixture.closes(), vec![dismissed()]);
    }

    /// CC `:1878`: a teammate model choice sets `isDirty`, so Escape's
    /// `revertChanges` puts the global config back, unset again.
    #[test]
    fn config_escape_restores_the_teammate_model() {
        let _lock = env_lock().lock().unwrap();
        let _swarms = EnvVarGuard::set("CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS", "1");
        let fixture = ConfigWriteFixture::new(serde_json::json!({}), None, None);
        let mut events = open_teammate_model();
        events.extend([
            press(KeyCode::Down),
            press(KeyCode::Enter),
            press(KeyCode::Esc),
        ]);
        fixture.play(events);

        assert_eq!(
            crate::utils::config::load_global_config().teammate_default_model,
            None
        );
        assert_eq!(fixture.closes(), vec![dismissed()]);
    }

    /// CC `Settings.tsx:93` hands Config its `context`; the warning's
    /// assistant-message check reaches Config through Settings.
    #[test]
    fn config_thinking_warning_reaches_config_through_settings() {
        let _lock = env_lock().lock().unwrap();
        let fixture = ConfigWriteFixture::new(serde_json::json!({}), None, None);
        fixture
            .store
            .replace_with(|state| state.thinking_enabled = Some(true));
        let settled = fixture.play_settled_in_settings(thinking_toggles(1), true);

        assert!(
            settled.iter().any(|frame| shows_thinking_warning(frame)),
            "{}",
            settled.last().unwrap()
        );
        assert_eq!(fixture.store.get().thinking_enabled, Some(false));
    }

    /// CC `:1146-1165`, `:1914-1934`: a CLAUDE.md that imports a file outside
    /// the project shows the row; its dialog's "Yes" approves the imports in
    /// the current project's config.
    #[test]
    fn config_external_includes_row_approves_the_project_imports() {
        let _lock = env_lock().lock().unwrap();
        let (_outside, fixture) = external_include_fixture();
        let mut events = text_events(EXTERNAL_INCLUDES_QUERY);
        events.extend([
            press(KeyCode::Enter),
            press(KeyCode::Char(' ')),
            press(KeyCode::Enter),
        ]);
        let settled = fixture.play_settled(events, false);

        let typed = EXTERNAL_INCLUDES_QUERY.len();
        let before = external_includes_row(&settled[typed + 1]).expect("the row shows");
        assert!(before.contains("false"), "{before}");
        assert!(
            settled[typed + 2].contains("Allow external CLAUDE.md file imports?"),
            "{}",
            settled[typed + 2]
        );
        let project = crate::utils::config::get_current_project_config();
        assert_eq!(project.has_claude_md_external_includes_approved, Some(true));
        assert_eq!(
            project.has_claude_md_external_includes_warning_shown,
            Some(true)
        );
        let after = external_includes_row(settled.last().unwrap()).expect("back on the list");
        assert!(after.contains("true"), "{after}");
    }

    /// CC `ClaudeMdExternalIncludesDialog.tsx`: Escape answers no, which is
    /// written like a choice (approved false, warning shown); `Config.tsx`'s
    /// `onDone` only closes the submenu, so the dialog stays open.
    #[test]
    fn config_external_includes_escape_declines_and_returns_to_the_list() {
        let _lock = env_lock().lock().unwrap();
        let (_outside, fixture) = external_include_fixture();
        let mut events = text_events(EXTERNAL_INCLUDES_QUERY);
        events.extend([
            press(KeyCode::Enter),
            press(KeyCode::Char(' ')),
            press(KeyCode::Esc),
        ]);
        let settled = fixture.play_settled(events, false);

        let project = crate::utils::config::get_current_project_config();
        assert_eq!(
            project.has_claude_md_external_includes_approved,
            Some(false)
        );
        assert_eq!(
            project.has_claude_md_external_includes_warning_shown,
            Some(true)
        );
        assert!(fixture.closes().is_empty(), "{:?}", fixture.closes());
        let row = external_includes_row(settled.last().unwrap()).expect("back on the list");
        assert!(row.contains("false"), "{row}");
    }

    /// CC `Config.tsx:1725-1745`: choosing Default with a model set writes
    /// `null`, the leader's model, and reports it with
    /// `teammateModelDisplayString(null)`.
    #[test]
    fn config_teammate_model_default_from_a_set_model_writes_null() {
        let _lock = env_lock().lock().unwrap();
        let _swarms = EnvVarGuard::set("CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS", "1");
        let fixture = ConfigWriteFixture::new(
            serde_json::json!({"teammateDefaultModel": "haiku"}),
            None,
            None,
        );
        let mut events = open_teammate_model();
        // Default is the first option in every audience (`getModelOptions`
        // starts with it); its number selects it whatever the list holds.
        events.push(press(KeyCode::Char('1')));
        events.push(press(KeyCode::Enter));
        let settled = fixture.play_settled(events, false);

        assert_eq!(
            crate::utils::config::load_global_config().teammate_default_model,
            Some(None)
        );
        let text = fs::read_to_string(crate::utils::env::get_global_claude_file()).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&text).unwrap()["teammateDefaultModel"],
            serde_json::Value::Null,
            "{text}"
        );
        let row = settled[settled.len() - 2]
            .lines()
            .find(|line| line.contains("Default teammate model"))
            .map(str::to_string)
            .expect("back on the list");
        assert!(row.contains("Default (leader's model)"), "{row}");
        assert_eq!(
            fixture.closes(),
            vec![(
                Some(format!(
                    "Set teammateDefaultModel to {}",
                    bold("Default (leader's model)")
                )),
                false
            )]
        );
    }

    /// CC `Config.tsx:1610`, `:1616`: moving the selection clears the
    /// warning, Up as well as Down.
    #[test]
    fn config_thinking_warning_cleared_by_moving_up() {
        let _lock = env_lock().lock().unwrap();
        let fixture = ConfigWriteFixture::new(serde_json::json!({}), None, None);
        fixture
            .store
            .replace_with(|state| state.thinking_enabled = Some(true));
        let mut events = thinking_toggles(1);
        events.push(press(KeyCode::Up));
        let settled = fixture.play_settled(events, true);

        assert!(shows_thinking_warning(
            &settled[THINKING_KEYS_BEFORE_TOGGLE + 1]
        ));
        let up = &settled[THINKING_KEYS_BEFORE_TOGGLE + 2];
        assert!(!shows_thinking_warning(up), "{up}");
    }

    /// Only the ExternalIncludes row's label holds it; "external" also finds
    /// "Auto-connect to IDE (external terminal)", which shows outside a
    /// supported IDE terminal and comes first.
    const EXTERNAL_INCLUDES_QUERY: &str = "claude.md";

    /// A directory outside the project, removed on drop however the test ends.
    struct OutsideDir(PathBuf);

    impl Drop for OutsideDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A project whose CLAUDE.md imports a file outside it, so the
    /// ExternalIncludes row shows (CC `Config.tsx:1146`).
    fn external_include_fixture() -> (OutsideDir, ConfigWriteFixture) {
        let outside = OutsideDir(crate::utils::node_os::tmpdir().join(format!(
            "cometix-config-outside-include-{}",
            uuid::Uuid::new_v4().simple()
        )));
        fs::create_dir_all(&outside.0).unwrap();
        let included = outside.0.join("shared.md");
        fs::write(&included, "shared instructions").unwrap();
        let fixture = ConfigWriteFixture::with_project_files(
            serde_json::json!({}),
            None,
            vec![(
                "CLAUDE.md".to_string(),
                format!("@{}\n", included.display()),
            )],
        );
        (outside, fixture)
    }

    fn external_includes_row(frame: &str) -> Option<String> {
        frame
            .lines()
            .find(|line| line.contains("External CLAUDE.md includes"))
            .map(str::to_string)
    }

    fn row_line(frame: &str, label: &str) -> Option<String> {
        frame
            .lines()
            .find(|line| line.contains(label))
            .map(str::to_string)
    }

    /// CC `Config.tsx:1249-1257`: the query matches a row's `id` or its
    /// `searchText ?? label`, lowercased; nothing else is searched.
    #[test]
    fn config_search_matches_the_id_or_the_label_as_cc_does() {
        let rows = items::default_items();
        let matching = |query: &str| {
            rows.iter()
                .filter(|row| item_matches_query(row, &query.to_lowercase()))
                .map(|row| row.id)
                .collect::<Vec<_>>()
        };
        // The id alone: no label holds "notifchannel".
        assert_eq!(matching("notifChannel"), vec!["notifChannel"]);
        // The label alone.
        assert_eq!(matching("show tips"), vec!["spinnerTipsEnabled"]);
        assert_eq!(matching("copy picker"), vec!["copyFullResponse"]);
        // Words in neither, which per-row keywords used to match.
        for word in [
            "version",
            "clipboard",
            "locale",
            "keybinding",
            "swarm",
            "bridge",
            "sound",
            "daltonized",
            "typewriter",
            "bell",
            "inflection",
            "reasoning",
            "badge",
        ] {
            assert!(matching(word).is_empty(), "{word}: {:?}", matching(word));
        }
    }

    /// CC `:295-297`, `:953`: the Diff tool row shows only when the command
    /// context's MCP clients hold a connected IDE, which Settings hands
    /// Config.
    #[test]
    fn config_diff_tool_row_shows_when_connected_to_an_ide() {
        let _lock = env_lock().lock().unwrap();
        let fixture = ConfigWriteFixture::new(serde_json::json!({}), None, None);
        for through_settings in [false, true] {
            let shown = fixture.play_settled_mounted(
                text_events("diff"),
                ConfigMount {
                    is_connected_to_ide: true,
                    through_settings,
                    ..ConfigMount::default()
                },
            );
            let last = shown.last().unwrap();
            let row = row_line(last, "Diff tool")
                .unwrap_or_else(|| panic!("through_settings={through_settings}:\n{last}"));
            assert!(row.contains("auto"), "{row}");
        }
        let hidden = fixture.play_settled(text_events("diff"), false);
        let last = hidden.last().unwrap();
        assert!(row_line(last, "Diff tool").is_none(), "{last}");
    }

    /// CC `:1166-1178`: with `ANTHROPIC_API_KEY` set, the apiKey row names
    /// the normalized key after its label, and the search goes by its
    /// `searchText`, which leaves the key out.
    #[test]
    fn config_api_key_row_names_the_key_and_searches_by_its_search_text() {
        let _lock = env_lock().lock().unwrap();
        let fixture = ConfigWriteFixture::new(serde_json::json!({}), None, None);
        let _homespace = EnvVarGuard::unset("COO_RUNNING_ON_HOMESPACE");
        let key = "sk-ant-api03-0123456789abcdefghijklmnopqrstuvwxyz";
        let _key = EnvVarGuard::set("ANTHROPIC_API_KEY", key);
        let normalized = crate::utils::auth_portable::normalize_api_key_for_config(key);

        let settled = fixture.play_settled(text_events("custom api"), false);
        let last = settled.last().unwrap();
        let row = row_line(last, "Use custom API key").unwrap_or_else(|| panic!("{last}"));
        assert!(
            row.contains(&format!("Use custom API key: {normalized}")),
            "{row}"
        );
        assert!(row.contains("false"), "{row}");
        // `:1171-1176`: the key in a nested `<Text bold>`, the label not.
        let canvas = fixture.play_settled_canvas(text_events("custom api"));
        let (key_x, key_y) = cell_of(&canvas, &normalized);
        let (label_x, label_y) = cell_of(&canvas, "Use custom API key");
        assert!(cell_style(&canvas, key_x, key_y, |style| style.is_bold()));
        assert!(!cell_style(&canvas, label_x, label_y, |style| style.is_bold()));

        let by_key = fixture.play_settled(text_events("wxyz"), false);
        let last = by_key.last().unwrap();
        assert!(row_line(last, "Use custom API key").is_none(), "{last}");
    }

    /// CC `:2185-2192`, `:2320-2355`: the channel's label in the row's color
    /// with its protocol suffix in a nested `<Text dimColor>`.
    #[test]
    fn config_notification_channel_dims_its_protocol_suffix() {
        let _lock = env_lock().lock().unwrap();
        let fixture = ConfigWriteFixture::new(
            serde_json::json!({ "preferredNotifChannel": "iterm2" }),
            None,
            None,
        );
        let canvas = fixture.play_settled_canvas(text_events("notif"));
        let lines = canvas_lines(&canvas).join("\n");
        assert!(
            row_line(&lines, "Notifications").is_some_and(|row| row.contains("iTerm2 (OSC 9)")),
            "{lines}"
        );
        let (name_x, name_y) = cell_of(&canvas, "iTerm2 (OSC 9)");
        let (suffix_x, suffix_y) = cell_of(&canvas, "(OSC 9)");
        assert!(!cell_style(&canvas, name_x, name_y, |style| style.is_dim()));
        assert!(cell_style(&canvas, suffix_x, suffix_y, |style| style.is_dim()));
    }

    /// The cell where `needle` first starts on the canvas.
    fn cell_of(canvas: &Canvas, needle: &str) -> (usize, usize) {
        canvas_lines(canvas)
            .iter()
            .enumerate()
            .find_map(|(y, line)| {
                line.find(needle)
                    .map(|byte| (line[..byte].chars().count(), y))
            })
            .unwrap_or_else(|| panic!("{needle:?} not on the canvas"))
    }

    fn cell_style(
        canvas: &Canvas,
        x: usize,
        y: usize,
        test: impl Fn(&iocraft::CanvasTextStyle) -> bool,
    ) -> bool {
        canvas
            .cell(x, y)
            .and_then(|cell| cell.text_style())
            .is_some_and(test)
    }

    audience_tests!(#[test] fn config_auto_mode_opt_in_shows_the_plan_row_and_the_auto_option);

    /// CC `:215-217`, `:594-611`, `:652`: the auto-mode opt-in in the user
    /// settings shows "Use auto mode during plan" and puts `auto` among the
    /// default permission modes, written as is; without it, neither.
    fn config_auto_mode_opt_in_shows_the_plan_row_and_the_auto_option(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        let _lock = env_lock().lock().unwrap();
        let cycle_permission_mode = || {
            let mut events = text_events("default permission");
            events.push(press(KeyCode::Enter));
            events.extend(std::iter::repeat_with(|| press(KeyCode::Char(' '))).take(4));
            events
        };
        {
            let fixture = ConfigWriteFixture::new(
                serde_json::json!({}),
                Some(serde_json::json!({ "skipAutoPermissionPrompt": true })),
                None,
            );
            let plan = fixture.play_settled(text_events("auto mode during plan"), false);
            let last = plan.last().unwrap();
            assert!(
                row_line(last, "Use auto mode during plan").is_some(),
                "{last}"
            );
            let mut events = cycle_permission_mode();
            events.push(press(KeyCode::Enter));
            let settled = fixture.play_settled(events, false);
            // CC `:614-618`: an internal build stores `auto`; an external one
            // stores (and shows) `toExternalPermissionMode('auto')`, Default.
            let internal = crate::utils::build_profile::build_audience().is_internal();
            let (written, shown) = if internal {
                ("auto", "Auto mode")
            } else {
                ("default", "Default")
            };
            let before_enter = &settled[settled.len() - 2];
            let row = row_line(before_enter, "Default permission mode")
                .unwrap_or_else(|| panic!("{before_enter}"));
            assert_eq!(value_column(&row), shown, "{row}");
            assert_eq!(
                fixture.user_settings_file()["permissions"]["defaultMode"],
                written
            );
            // `:643` records the chosen option either way.
            assert_eq!(
                fixture.closes(),
                vec![(
                    Some(format!("Set defaultPermissionMode to {}", bold("auto"))),
                    false
                )]
            );
        }

        let fixture = ConfigWriteFixture::new(serde_json::json!({}), None, None);
        let plan = fixture.play_settled(text_events("auto mode during plan"), false);
        let last = plan.last().unwrap();
        assert!(
            row_line(last, "Use auto mode during plan").is_none(),
            "{last}"
        );
        // Four modes, so four toggles come back round to Default.
        let settled = fixture.play_settled(cycle_permission_mode(), false);
        let last = settled.last().unwrap();
        let row = row_line(last, "Default permission mode").unwrap_or_else(|| panic!("{last}"));
        assert_eq!(value_column(&row), "Default", "{row}");
        assert_eq!(
            fixture.user_settings_file()["permissions"]["defaultMode"],
            "default"
        );
    }

    /// CC `settings.ts:890-911`: a project's own settings cannot opt in to
    /// auto mode, so neither the plan row nor the `auto` option appears.
    #[test]
    fn config_project_settings_opt_in_does_not_show_auto() {
        let _lock = env_lock().lock().unwrap();
        let fixture = ConfigWriteFixture::with_project_settings(
            serde_json::json!({}),
            None,
            None,
            Some(serde_json::json!({ "skipAutoPermissionPrompt": true })),
        );
        let plan = fixture.play_settled(text_events("auto mode during plan"), false);
        let last = plan.last().unwrap();
        assert!(
            row_line(last, "Use auto mode during plan").is_none(),
            "{last}"
        );
        let row = items::default_items()
            .into_iter()
            .find(|row| row.id == "defaultPermissionMode")
            .expect("the row exists");
        let SettingValue::Enum { options, .. } = row.value else {
            panic!("an enum row");
        };
        assert!(!options.contains(&"auto".to_string()), "{options:?}");
    }

    /// The value column of a rendered row: what follows CC's 44-column label
    /// box (`:2154`).
    fn value_column(row: &str) -> String {
        row.chars()
            .skip(LABEL_WIDTH as usize)
            .collect::<String>()
            .trim()
            .to_string()
    }

    /// CC `:980`, `:1000`: exactly one of the two IDE rows shows, by whether
    /// the terminal is a supported IDE terminal.
    #[test]
    fn config_ide_rows_follow_the_supported_terminal() {
        let rows = items::default_items();
        let visible = |id: &str| rows.iter().find(|row| row.id == id).unwrap().visible;
        let supported = crate::utils::ide::is_supported_terminal();
        assert_eq!(visible("autoConnectIde"), !supported);
        assert_eq!(visible("autoInstallIdeExtension"), supported);
    }
}
