//! Maps to: CC `components/sandbox/SandboxSettings.tsx`.
//!
//! The `/sandbox` panel: CC's `Tabs` (the header starts focused, ↓ hands
//! focus to a tab's Select), a Mode tab and an Overrides tab that own their
//! Selects, and the Config and Dependencies tabs. Settings writes go through
//! `utils/sandbox/sandbox_adapter.rs`; no sandbox runtime initialization or
//! command wrapping happens in this UI component.

use super::sandbox_config_tab::SandboxConfigTab;
use super::sandbox_dependencies_tab::SandboxDependenciesTab;
use super::sandbox_overrides_tab::SandboxOverridesTab;
use crate::components::custom_select::select::SelectOptionLabel;
use crate::components::custom_select::{
    Select, SelectInputOptionMeta, SelectLayout, SelectOptionData, UseSelectInputOptions,
    UseSelectStateProps, use_select_input, use_select_state,
};
use crate::components::design_system::pane::Pane;
use crate::components::design_system::tabs::{Tab, Tabs, use_tab_header_focus};
use crate::keybindings::keybinding_context::KeybindingRuntime;
use crate::keybindings::types::ContextName;
use crate::utils::sandbox::sandbox_adapter::{
    SandboxDependencyCheck, SandboxSettingsUpdate, are_sandbox_settings_locked_by_policy,
    are_unsandboxed_commands_allowed, check_dependencies_readonly, get_sandbox_enabled_setting,
    is_auto_allow_bash_if_sandboxed_enabled, is_platform_in_enabled_list, is_supported_platform,
    set_sandbox_settings,
};
use crate::utils::settings::get_initial_settings;
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SandboxMode {
    AutoAllow,
    Regular,
    Disabled,
}

impl SandboxMode {
    fn value(self) -> &'static str {
        match self {
            Self::AutoAllow => "auto-allow",
            Self::Regular => "regular",
            Self::Disabled => "disabled",
        }
    }

    fn from_value(value: &str) -> Option<Self> {
        match value {
            "auto-allow" => Some(Self::AutoAllow),
            "regular" => Some(Self::Regular),
            "disabled" => Some(Self::Disabled),
            _ => None,
        }
    }
}

pub fn current_sandbox_mode(enabled: bool, auto_allow: bool) -> SandboxMode {
    if !enabled {
        SandboxMode::Disabled
    } else if auto_allow {
        SandboxMode::AutoAllow
    } else {
        SandboxMode::Regular
    }
}

/// Maps to: CC `SandboxSettings.tsx:48-70`. The labels carry the
/// `(current)` suffix as text; `current_indicator_labels` renders it green.
pub fn sandbox_mode_options(current_mode: SandboxMode) -> Vec<SelectOptionData> {
    [
        (SandboxMode::AutoAllow, "Sandbox BashTool, with auto-allow"),
        (
            SandboxMode::Regular,
            "Sandbox BashTool, with regular permissions",
        ),
        (SandboxMode::Disabled, "No Sandbox"),
    ]
    .into_iter()
    .map(|(mode, label)| SelectOptionData {
        label: if mode == current_mode {
            format!("{label} (current)")
        } else {
            label.to_string()
        },
        description: None,
        dim_description: true,
        value: mode.value().to_string(),
        disabled: false,
        input: None,
    })
    .collect()
}

/// Maps to: CC `SandboxSettings.tsx:46`
/// `color('success', theme)('(current)')`, a coloured span inside the
/// current option's label string.
fn current_indicator_labels(
    options: &[SelectOptionData],
    current_value: &str,
    theme: &Theme,
) -> BTreeMap<String, SelectOptionLabel> {
    options
        .iter()
        .filter(|option| option.value == current_value)
        .map(|option| {
            let base = option.label.trim_end_matches(" (current)");
            let mut indicator = StyledSegment::new("(current)");
            indicator.styles.color = Some(theme.success);
            (
                option.value.clone(),
                vec![StyledSegment::new(format!("{base} ")), indicator],
            )
        })
        .collect()
}

pub fn sandbox_mode_completion_and_update(
    mode: SandboxMode,
) -> (&'static str, SandboxSettingsUpdate) {
    match mode {
        SandboxMode::AutoAllow => (
            "✓ Sandbox enabled with auto-allow for bash commands",
            SandboxSettingsUpdate {
                enabled: Some(true),
                auto_allow_bash_if_sandboxed: Some(true),
                allow_unsandboxed_commands: None,
            },
        ),
        SandboxMode::Regular => (
            "✓ Sandbox enabled with regular bash permissions",
            SandboxSettingsUpdate {
                enabled: Some(true),
                auto_allow_bash_if_sandboxed: Some(false),
                allow_unsandboxed_commands: None,
            },
        ),
        SandboxMode::Disabled => (
            "○ Sandbox disabled",
            SandboxSettingsUpdate {
                enabled: Some(false),
                auto_allow_bash_if_sandboxed: Some(false),
                allow_unsandboxed_commands: None,
            },
        ),
    }
}

#[derive(Default, Props)]
pub struct SandboxSettingsProps<'a> {
    pub dep_check: Option<SandboxDependencyCheck>,
    /// CC `onComplete`, the command's onDone: `onComplete(result)` (default
    /// display, `SandboxSettings.tsx:81-95`, `SandboxOverridesTab.tsx:99`) or
    /// `onComplete(undefined, { display: 'skip' })` (`:102`, `:189`,
    /// `SandboxOverridesTab.tsx:110`). Inside the panel `None` is the skip.
    pub on_complete: HandlerMut<'a, crate::types::command::LocalCommandUiDone>,
}

/// Maps to: CC `SandboxSettings.tsx:25-160`.
#[component]
pub fn SandboxSettings<'a>(
    props: &mut SandboxSettingsProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<Theme>();
    let settings = get_initial_settings();
    // CC's `/sandbox` checks the dependencies once and passes `depCheck` in
    // (sandbox-toggle.tsx:39, :70); without one, probe once per mount rather
    // than on every render.
    let dep_check = hooks.use_const({
        let provided = props.dep_check.clone();
        move || provided.unwrap_or_else(check_dependencies_readonly)
    });
    // CC :30-45. `SandboxManager.isSandboxingEnabled()` is
    // `sandbox_adapter::is_sandboxing_enabled`, spelled out so this
    // component's dependency check stands in for the probe it repeats.
    let current_enabled = is_supported_platform()
        && dep_check.errors.is_empty()
        && is_platform_in_enabled_list()
        && get_sandbox_enabled_setting(&settings);
    let current_auto_allow = is_auto_allow_bash_if_sandboxed_enabled(&settings);
    let has_warnings = !dep_check.warnings.is_empty();
    let allow_all_unix_sockets = settings
        .sandbox
        .as_ref()
        .and_then(|sandbox| sandbox.pointer("/network/allowAllUnixSockets"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let show_socket_warning = has_warnings && !allow_all_unix_sockets;
    let current_mode = current_sandbox_mode(current_enabled, current_auto_allow);

    // The tabs report from their own renders; the result reaches this
    // component's `onComplete` on its next one.
    let pending_result = hooks.use_state(|| None::<Option<String>>);
    let result = pending_result.read().clone();
    if let Some(result) = result {
        let mut pending_result = pending_result;
        pending_result.set(None);
        (props.on_complete)(match result {
            Some(message) => crate::types::command::LocalCommandUiDone {
                result: Some(message),
                ..Default::default()
            },
            None => crate::types::command::LocalCommandUiDone {
                display: Some(crate::types::command::CommandResultDisplay::Skip),
                ..Default::default()
            },
        });
    }
    // The first result of a render stands: Enter and Esc read in one chunk
    // must not let the cancel overwrite the choice already written.
    let complete = Handler::from(move |result: Option<String>| {
        let mut pending_result = pending_result;
        if pending_result.read().is_none() {
            pending_result.set(Some(result));
        }
    });

    // CC :100-105.
    let runtime = hooks
        .try_use_context::<KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    crate::keybindings::use_keybinding::use_keybinding(
        &mut hooks,
        runtime,
        "confirm:no",
        ContextName::Settings,
        || true,
        {
            let complete = complete.clone();
            move || {
                complete(None);
                true
            }
        },
    );

    // CC :72-98 `handleSelect`.
    let handle_select = Handler::from({
        let complete = complete.clone();
        move |mode: SandboxMode| {
            // `setSandboxSettings` logs a failed write and resolves anyway.
            let (message, update) = sandbox_mode_completion_and_update(mode);
            set_sandbox_settings(update);
            complete(Some(message.to_string()));
        }
    });
    let mode_tab = element! {
        Tab(title: "Mode".to_string()) {
            SandboxModeTab(
                show_socket_warning: show_socket_warning,
                current_mode: Some(current_mode),
                on_select: handle_select,
                on_complete: complete.clone(),
            )
        }
    };
    // CC `SandboxOverridesTab.tsx:18-20` reads these from SandboxManager;
    // this component reads the same adapter once per render and hands them
    // down.
    let overrides_tab = element! {
        Tab(title: "Overrides".to_string()) {
            SandboxOverridesTab(
                is_enabled: current_enabled,
                is_locked: are_sandbox_settings_locked_by_policy(),
                current_allow_unsandboxed: are_unsandboxed_commands_allowed(&settings),
                on_complete: complete.clone(),
            )
        }
    };
    let config_tab = element! {
        Tab(title: "Config".to_string()) {
            SandboxConfigTab(settings: settings.clone(), dep_check: dep_check.clone())
        }
    };
    let dependencies_tab = || {
        element! {
            Tab(title: "Dependencies".to_string()) {
                SandboxDependenciesTab(dep_check: dep_check.clone())
            }
        }
    };

    // CC :130-151: missing required dependencies leave only the
    // Dependencies tab; missing optional ones add it after Mode.
    let tabs = if !dep_check.errors.is_empty() {
        vec![dependencies_tab()]
    } else {
        let mut tabs = vec![mode_tab];
        if has_warnings {
            tabs.push(dependencies_tab());
        }
        tabs.push(overrides_tab);
        tabs.push(config_tab);
        tabs
    };

    // CC :153-159.
    element! {
        Pane(color: Some(theme.permission)) {
            Tabs(
                title: Some("Sandbox:".to_string()),
                color: Some(theme.permission),
                default_tab: Some("Mode".to_string()),
            ) {
                #(tabs)
            }
        }
    }
}

#[derive(Default, Props)]
struct SandboxModeTabProps {
    show_socket_warning: bool,
    current_mode: Option<SandboxMode>,
    on_select: Handler<SandboxMode>,
    on_complete: Handler<Option<String>>,
}

/// Maps to: CC `SandboxSettings.tsx:162-211`. The options are built here
/// from the current mode (CC builds them in SandboxSettings, :48-70).
#[component]
fn SandboxModeTab(props: &SandboxModeTabProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<Theme>();
    let focus = use_tab_header_focus(&mut hooks);
    let current_mode = props.current_mode.unwrap_or(SandboxMode::Disabled);
    let options = sandbox_mode_options(current_mode);
    let option_labels = current_indicator_labels(&options, current_mode.value(), &theme);
    // CC :186-192 `<Select options onChange onCancel onUpFromFirstItem
    // isDisabled={headerFocused}>`: the default five-row viewport.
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
            is_disabled: focus.header_focused,
            has_on_cancel: true,
            has_on_up_from_first_item: true,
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
    if let Some(mode) = events
        .take_accepted()
        .as_deref()
        .and_then(SandboxMode::from_value)
    {
        (props.on_select)(mode);
    }
    if events.take_cancelled() {
        (props.on_complete)(None);
    }
    if events.take_up_from_first_item() {
        focus.focus_header();
    }
    let navigation = state.navigation.snapshot();

    let mut auto_allow_heading = StyledSegment::new("Auto-allow mode:");
    auto_allow_heading.styles.bold = Some(true);
    auto_allow_heading.styles.color = Some(theme.inactive);
    let mut auto_allow_body = StyledSegment::new(
        " Commands will try to run in the sandbox automatically, and attempts to run outside of the sandbox fallback to regular permissions. Explicit ask/deny rules are always respected.",
    );
    auto_allow_body.styles.color = Some(theme.inactive);
    let mut learn_more = StyledSegment::new("Learn more: ");
    learn_more.styles.color = Some(theme.inactive);
    let mut link = link_segment(
        "https://code.claude.com/docs/en/sandboxing".to_string(),
        Some("code.claude.com/docs/en/sandboxing".to_string()),
        None,
        None,
    );
    link.styles.color = Some(theme.inactive);

    // CC :175-209.
    element! {
        View(flex_direction: FlexDirection::Column, padding_top: 1u32, padding_bottom: 1u32) {
            #(props.show_socket_warning.then(|| element! {
                View(margin_bottom: 1u32) {
                    Text(
                        content: "Cannot block unix domain sockets (see Dependencies tab)".to_string(),
                        color: theme.warning,
                        wrap: TextWrap::Wrap,
                    )
                }
            }))
            View(margin_bottom: 1u32) {
                Text(content: "Configure Mode:".to_string(), weight: Weight::Bold, wrap: TextWrap::Wrap)
            }
            Select(
                is_disabled: focus.header_focused,
                options: options,
                option_labels: option_labels,
                selected_value: state.committed_value(),
                focused_index: navigation.focused_index().unwrap_or(0),
                visible_option_count: navigation.visible_option_count,
                visible_from_index: navigation.visible_from_index,
                layout: SelectLayout::Compact,
            )
            View(flex_direction: FlexDirection::Column, margin_top: 1u32, gap: 1) {
                Text(segments: Some(vec![auto_allow_heading, auto_allow_body]), wrap: TextWrap::Wrap)
                Text(segments: Some(vec![learn_more, link]), wrap: TextWrap::Wrap)
            }
        }
    }
}
