//! Maps to: CC `components/RemoteEnvironmentDialog.tsx`.
//!
//! Safety boundary: official `RemoteEnvironmentDialog` fetches environments via
//! Claude.ai OAuth (`getEnvironmentSelectionInfo`) and writes
//! `remote.defaultEnvironmentId` with `updateSettingsForSource('localSettings',
//! ...)` when a selection is made. Cometix preserves the official component
//! branches, visible copy, source suffix logic, selection callbacks, and loading
//! states from an explicit `EnvironmentSelectionInfo` snapshot. OAuth/network
//! calls and settings writes are deferred to the remote runtime/settings slice.

use crate::components::configurable_shortcut_hint::ConfigurableShortcutHint;
use crate::components::custom_select::select::SelectOptionLabel;
use crate::components::custom_select::{
    Select, SelectInputOptionMeta, SelectLayout, SelectOptionData, UseSelectInputOptions,
    UseSelectStateProps, use_select_input, use_select_state,
};
use crate::components::design_system::byline::Byline;
use crate::components::design_system::dialog::Dialog;
use crate::components::design_system::keyboard_shortcut_hint::{
    KeyboardShortcutHint, KeyboardShortcutHintStyleContext,
};
use crate::components::design_system::loading_state::LoadingState;
use crate::constants::figures;
use crate::utils::settings::{SettingSource, get_setting_source_name};
use crate::utils::teleport::environment_selection::EnvironmentSelectionInfo;
use crate::utils::teleport::environments::EnvironmentResource;
use iocraft::prelude::*;
use std::collections::BTreeMap;

pub const REMOTE_ENVIRONMENT_DIALOG_TITLE: &str = "Select Remote Environment";
pub const REMOTE_ENVIRONMENT_SETUP_HINT: &str = "Configure environments at: https://claude.ai/code";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RemoteEnvironmentLoadingState {
    #[default]
    Loading,
    Updating,
    Ready,
}

#[derive(Default, Props)]
pub struct RemoteEnvironmentDialogProps<'a> {
    /// Maps to official `onDone(message?: string)`. `None` means no message.
    pub on_done: HandlerMut<'a, Option<String>>,
    pub loading_state: RemoteEnvironmentLoadingState,
    pub info: EnvironmentSelectionInfo,
    pub error: Option<String>,
}

/// Maps to: CC `RemoteEnvironmentDialog.tsx` `sourceSuffix` construction.
pub fn remote_environment_source_suffix(source: Option<SettingSource>) -> String {
    match source {
        Some(source) if source != SettingSource::Local => {
            format!(" (from {} settings)", get_setting_source_name(source))
        }
        _ => String::new(),
    }
}

/// Maps to: CC `RemoteEnvironmentDialog.tsx:141-151#EnvironmentLabel` — one
/// `<Text>` with the name `bold` and the id `dimColor` (ThemedText's inactive
/// foreground).
pub fn remote_environment_label(
    environment: &EnvironmentResource,
    inactive: Color,
) -> Vec<StyledSegment> {
    let mut name = StyledSegment::new(environment.name.clone());
    name.styles.bold = Some(true);
    let mut id = StyledSegment::new(format!("({})", environment.environment_id));
    id.styles.color = Some(inactive);
    vec![
        StyledSegment::new(format!("{} Using ", figures::get().tick)),
        name,
        StyledSegment::new(" "),
        id,
    ]
}

/// Maps to: CC `RemoteEnvironmentDialog.tsx:86-88` selection success message,
/// the name in `chalk.bold`.
pub fn remote_environment_success_message(environment: &EnvironmentResource) -> String {
    format!(
        "Set default remote environment to {} ({})",
        chalk::bold(&environment.name),
        environment.environment_id
    )
}

/// Maps to: CC `RemoteEnvironmentDialog.tsx` multiple-environment `Select`
/// options.
pub fn remote_environment_options(environments: &[EnvironmentResource]) -> Vec<SelectOptionData> {
    environments
        .iter()
        .map(|environment| SelectOptionData {
            label: format!("{} ({})", environment.name, environment.environment_id),
            value: environment.environment_id.clone(),
            ..SelectOptionData::default()
        })
        .collect()
}

/// Maps to: CC `RemoteEnvironmentDialog.tsx:211-215`, each option's label
/// `<Text>{env.name} <Text dimColor>({env.environment_id})</Text></Text>`;
/// the id takes ThemedText's inactive foreground over the row colour.
fn remote_environment_option_labels(
    environments: &[EnvironmentResource],
    inactive: Color,
) -> BTreeMap<String, SelectOptionLabel> {
    environments
        .iter()
        .map(|environment| {
            let mut id = StyledSegment::new(format!("({})", environment.environment_id));
            id.styles.color = Some(inactive);
            (
                environment.environment_id.clone(),
                vec![StyledSegment::new(format!("{} ", environment.name)), id],
            )
        })
        .collect()
}

#[derive(Default, Props)]
struct RemoteEnvironmentSelectProps<'a> {
    options: Vec<SelectOptionData>,
    option_labels: BTreeMap<String, SelectOptionLabel>,
    default_value: String,
    on_change: HandlerMut<'a, String>,
    on_cancel: HandlerMut<'a, ()>,
}

/// Maps to CC's `<Select options defaultValue onChange onCancel
/// layout="compact-vertical">` (`RemoteEnvironmentDialog.tsx:209-222`): the
/// default viewport of five rows with scroll arrows, the indexes and their
/// number keys, focus starting on the first option (no `defaultFocusValue`;
/// `use-select-navigation.ts:439-441`) and the default value marked. L1
/// (inline Select state carrier, PORTING.md).
#[component]
fn RemoteEnvironmentSelect<'a>(
    props: &mut RemoteEnvironmentSelectProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let state = use_select_state(
        &mut hooks,
        UseSelectStateProps {
            visible_option_count: Some(5),
            values: props
                .options
                .iter()
                .map(|option| option.value.clone())
                .collect(),
            default_value: Some(props.default_value.clone()),
            focus_value: None,
        },
    );
    let events = use_select_input(
        &mut hooks,
        state,
        UseSelectInputOptions {
            has_on_cancel: true,
            option_metas: props
                .options
                .iter()
                .map(|option| SelectInputOptionMeta {
                    value: option.value.clone(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        },
    );
    // One event per render: an accept and a cancel arriving together reach
    // the parent in CC's order (`onChange` before `onCancel`), since the
    // parent consumes its pending cancel before its pending selection.
    if let Some(value) = events.take_accepted() {
        (props.on_change)(value);
    } else if events.take_cancelled() {
        (props.on_cancel)(());
    }
    let navigation = state.navigation.snapshot();
    element! {
        Select(
            options: props.options.clone(),
            option_labels: props.option_labels.clone(),
            focused_index: navigation.focused_index().unwrap_or(0),
            selected_value: state.committed_value(),
            visible_option_count: navigation.visible_option_count,
            visible_from_index: navigation.visible_from_index,
            layout: SelectLayout::CompactVertical,
        )
    }
}

/// Maps to: CC `components/RemoteEnvironmentDialog.tsx`.
#[component]
pub fn RemoteEnvironmentDialog<'a>(
    props: &mut RemoteEnvironmentDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let mut pending_done = hooks.use_state(|| Option::<Option<String>>::None);
    let mut pending_select = hooks.use_state(|| Option::<String>::None);
    let environments = props.info.available_environments.clone();
    let options = remote_environment_options(&environments);
    let ready = props.loading_state == RemoteEnvironmentLoadingState::Ready
        && props.error.as_deref().unwrap_or_default().is_empty();
    let has_selected_environment = props.info.selected_environment.is_some();
    let single_active = ready && has_selected_environment && environments.len() == 1;
    let runtime = hooks
        .try_use_context::<crate::keybindings::keybinding_context::KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    crate::keybindings::use_keybinding::use_keybinding(
        &mut hooks,
        runtime,
        "confirm:yes",
        crate::keybindings::types::ContextName::Confirmation,
        move || single_active,
        move || {
            pending_done.set(Some(None));
            true
        },
    );

    let done_message = {
        let pending = pending_done.read();
        pending.clone()
    };
    if let Some(message) = done_message {
        pending_done.set(None);
        (props.on_done)(message);
    }

    match props.loading_state {
        RemoteEnvironmentLoadingState::Loading => {
            return element! {
                Dialog(
                    title: REMOTE_ENVIRONMENT_DIALOG_TITLE.to_string(),
                    hide_input_guide: true,
                    on_cancel: move |_| pending_done.set(Some(None)),
                ) {
                    LoadingState(message: "Loading environments…".to_string())
                }
            }
            .into_any();
        }
        RemoteEnvironmentLoadingState::Updating | RemoteEnvironmentLoadingState::Ready => {}
    }

    if let Some(error) = props.error.clone().filter(|error| !error.is_empty()) {
        return element! {
            Dialog(
                title: REMOTE_ENVIRONMENT_DIALOG_TITLE.to_string(),
                on_cancel: move |_| pending_done.set(Some(None)),
            ) {
                Text(content: format!("Error: {error}"), color: theme.error)
            }
        }
        .into_any();
    }

    let Some(selected_environment) = props.info.selected_environment.clone() else {
        return element! {
            Dialog(
                title: REMOTE_ENVIRONMENT_DIALOG_TITLE.to_string(),
                subtitle: Some(REMOTE_ENVIRONMENT_SETUP_HINT.to_string()),
                on_cancel: move |_| pending_done.set(Some(None)),
            ) {
                Text(content: "No remote environments available.".to_string())
            }
        }
        .into_any();
    };

    let default_value = selected_environment.environment_id.clone();
    if environments.len() == 1 {
        return element! {
            Dialog(
                title: REMOTE_ENVIRONMENT_DIALOG_TITLE.to_string(),
                subtitle: Some(REMOTE_ENVIRONMENT_SETUP_HINT.to_string()),
                on_cancel: move |_| pending_done.set(Some(None)),
            ) {
                Text(segments: Some(remote_environment_label(&selected_environment, theme.inactive)))
            }
        }
        .into_any();
    }

    let selected_id = {
        let pending = pending_select.read();
        pending.clone()
    };
    if let Some(selected_id) = selected_id {
        pending_select.set(None);
        let message = environments
            .iter()
            .find(|environment| environment.environment_id == selected_id)
            .map(remote_environment_success_message)
            .unwrap_or_else(|| "Error: Selected environment not found".to_string());
        (props.on_done)(Some(message));
    }

    let option_labels = remote_environment_option_labels(&environments, theme.inactive);
    let source_suffix = remote_environment_source_suffix(props.info.selected_environment_source);
    // CC `:191-196` `<Text>Currently using: <Text bold>{name}</Text>
    // {sourceSuffix}</Text>` (the suffix from `:186-189`), inside Dialog's
    // `dimColor` subtitle.
    let mut selected_name = StyledSegment::new(selected_environment.name.clone());
    selected_name.styles.bold = Some(true);
    let subtitle = vec![
        StyledSegment::new("Currently using: "),
        selected_name,
        StyledSegment::new(source_suffix),
    ];

    element! {
        Dialog(
            title: REMOTE_ENVIRONMENT_DIALOG_TITLE.to_string(),
            subtitle_segments: Some(subtitle),
            hide_input_guide: true,
            on_cancel: move |_| pending_done.set(Some(None)),
        ) {
            // CC `:205` `<Text dimColor>`: ThemedText's inactive foreground.
            Text(content: REMOTE_ENVIRONMENT_SETUP_HINT.to_string(), color: theme.inactive)
            #(if props.loading_state == RemoteEnvironmentLoadingState::Updating {
                Some(element! {
                    LoadingState(message: "Updating…".to_string())
                }.into_any())
            } else {
                Some(element! {
                    RemoteEnvironmentSelect(
                        options: options,
                        option_labels: option_labels,
                        default_value: default_value,
                        // CC `onChange={onSelect}`: `handleSelect` takes the
                        // literal `'cancel'` as `onDone()` (`:65-69`).
                        on_change: move |value: String| {
                            if value == "cancel" {
                                pending_done.set(Some(None));
                            } else {
                                pending_select.set(Some(value));
                            }
                        },
                        // CC `:220` `onCancel={() => onSelect('cancel')}` —
                        // `handleSelect('cancel')` is `onDone()` (`:65-69`).
                        on_cancel: move |_| pending_done.set(Some(None)),
                    )
                }.into_any())
            })
            // CC `:224-234` `<Text dimColor><Byline>…</Byline></Text>`: the
            // hints inherit ThemedText's inactive foreground, not SGR dim.
            View(flex_direction: FlexDirection::Row) {
                ContextProvider(value: Context::owned(KeyboardShortcutHintStyleContext {
                    dim: false,
                    italic: false,
                    color: Some(theme.inactive),
                })) {
                    Byline {
                        KeyboardShortcutHint(shortcut: "Enter".to_string(), action: "select".to_string())
                        ConfigurableShortcutHint(
                            action: "confirm:no".to_string(),
                            context: "Confirmation".to_string(),
                            fallback: "Esc".to_string(),
                            description: "cancel".to_string(),
                        )
                    }
                }
            }
        }
    }
    .into_any()
}
