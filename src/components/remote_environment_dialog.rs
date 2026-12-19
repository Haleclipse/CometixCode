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
use crate::components::custom_select::{Select, SelectLayout, SelectOptionData};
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

fn selected_index(environments: &[EnvironmentResource], selected_id: &str) -> usize {
    environments
        .iter()
        .position(|environment| environment.environment_id == selected_id)
        .unwrap_or(0)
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
    let initial_focus = props
        .info
        .selected_environment
        .as_ref()
        .map(|environment| selected_index(&environments, &environment.environment_id))
        .unwrap_or(0);
    let mut focused_index = hooks.use_state(move || initial_focus);
    let options = remote_environment_options(&environments);
    let ready = props.loading_state == RemoteEnvironmentLoadingState::Ready
        && props.error.as_deref().unwrap_or_default().is_empty();
    let has_selected_environment = props.info.selected_environment.is_some();
    let single_active = ready && has_selected_environment && environments.len() == 1;
    let multiple_active = ready && has_selected_environment && environments.len() > 1;
    let runtime = hooks
        .try_use_context::<crate::keybindings::keybinding_context::KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    crate::keybindings::use_keybinding::use_keybinding(
        &mut hooks,
        runtime.clone(),
        "confirm:yes",
        crate::keybindings::types::ContextName::Confirmation,
        move || single_active,
        move || {
            pending_done.set(Some(None));
            true
        },
    );
    crate::keybindings::use_keybinding::use_keybinding(
        &mut hooks,
        runtime.clone(),
        "select:previous",
        crate::keybindings::types::ContextName::Select,
        move || multiple_active,
        move || {
            focused_index.set(focused_index.get().saturating_sub(1));
            true
        },
    );
    crate::keybindings::use_keybinding::use_keybinding(
        &mut hooks,
        runtime.clone(),
        "select:next",
        crate::keybindings::types::ContextName::Select,
        move || multiple_active,
        {
            let option_count = options.len().max(1);
            move || {
                focused_index.set((focused_index.get() + 1).min(option_count - 1));
                true
            }
        },
    );
    crate::keybindings::use_keybinding::use_keybinding(
        &mut hooks,
        runtime,
        "select:accept",
        crate::keybindings::types::ContextName::Select,
        move || multiple_active,
        {
            let options = options.clone();
            move || {
                if let Some(option) = options.get(focused_index.get()) {
                    pending_select.set(Some(option.value.clone()));
                }
                true
            }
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
    let option_count = options.len().max(1);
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
                    Select(
                        options: options,
                        option_labels: option_labels,
                        focused_index: focused_index.get().min(option_count - 1),
                        selected_value: Some(default_value),
                        visible_option_count: option_count,
                        layout: SelectLayout::CompactVertical,
                        hide_indexes: true,
                    )
                }.into_any())
            })
            // CC `:224-234` `<Text dimColor><Byline>…</Byline></Text>`.
            View(flex_direction: FlexDirection::Row) {
                ContextProvider(value: Context::owned(KeyboardShortcutHintStyleContext {
                    dim: true,
                    italic: false,
                    color: None,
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
