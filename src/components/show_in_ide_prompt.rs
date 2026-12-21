//! Maps to: CC `components/ShowInIDEPrompt.tsx`.
//!
//! Safety boundary: official code asks runtime IDE helpers whether the current
//! terminal is VS Code and uses `getCwd()` for symlink display. Cometix accepts
//! explicit snapshot props and emits callback results only.

use crate::components::custom_select::select::{Select, SelectLayout, SelectOptionData};
use crate::components::design_system::pane::Pane;
use iocraft::prelude::*;
use std::path::Path;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShowInIDEPermissionOptionType {
    AcceptOnce,
    Reject,
    Other,
}

impl Default for ShowInIDEPermissionOptionType {
    fn default() -> Self {
        Self::Other
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ShowInIDEPermissionOption {
    pub value: String,
    pub label: String,
    pub description: Option<String>,
    /// Maps to CC `PermissionOption.type`.
    pub option_type: ShowInIDEPermissionOptionType,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ShowInIDEChange {
    pub option: ShowInIDEPermissionOption,
    pub input: String,
    pub feedback: Option<String>,
}

#[derive(Default, Props)]
pub struct ShowInIDEPromptProps<'a> {
    pub file_path: String,
    pub input: String,
    pub options: Vec<ShowInIDEPermissionOption>,
    pub ide_name: String,
    pub symlink_target: Option<String>,
    pub cwd: String,
    pub reject_feedback: String,
    pub accept_feedback: String,
    pub focused_option: String,
    pub yes_input_mode: bool,
    pub no_input_mode: bool,
    pub is_supported_vscode_terminal: bool,
    pub on_change: HandlerMut<'a, ShowInIDEChange>,
    pub set_focused_option: HandlerMut<'a, String>,
    pub on_input_mode_toggle: HandlerMut<'a, String>,
}

/// Maps to the symlink warning branch in CC `ShowInIDEPrompt`.
pub fn show_in_ide_symlink_warning(symlink_target: &str, cwd: &str) -> String {
    let outside = cwd.is_empty() || Path::new(symlink_target).strip_prefix(cwd).is_err();
    if outside {
        format!("This will modify {symlink_target} (outside working directory) via a symlink")
    } else {
        format!("Symlink target: {symlink_target}")
    }
}

pub fn show_in_ide_basename(file_path: &str) -> String {
    Path::new(file_path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(file_path)
        .to_string()
}

fn trim_feedback(feedback: &str) -> Option<String> {
    let trimmed = feedback.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[component]
pub fn ShowInIDEPrompt<'a>(
    props: &mut ShowInIDEPromptProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let mut pending_change = hooks.use_state(|| Option::<ShowInIDEChange>::None);
    let mut pending_focus = hooks.use_state(|| Option::<String>::None);
    let mut pending_toggle = hooks.use_state(|| Option::<String>::None);

    let focused_index = props
        .options
        .iter()
        .position(|option| option.value == props.focused_option)
        .unwrap_or(0);
    let focused_option = props
        .options
        .get(focused_index)
        .cloned()
        .unwrap_or_else(|| ShowInIDEPermissionOption {
            value: "no".to_string(),
            label: "No".to_string(),
            description: None,
            option_type: ShowInIDEPermissionOptionType::Reject,
        });
    let input = props.input.clone();
    let reject_feedback = props.reject_feedback.clone();
    let accept_feedback = props.accept_feedback.clone();
    let options_for_input = props.options.clone();
    let focused_value = focused_option.value.clone();
    hooks.use_terminal_events({
        let mut pending_change = pending_change;
        let mut pending_focus = pending_focus;
        let mut pending_toggle = pending_toggle;
        move |event| {
            let TerminalEvent::Key(key) = event else {
                return;
            };
            if key.kind == KeyEventKind::Release {
                return;
            }
            match key.code {
                KeyCode::Enter => {
                    let option = focused_option.clone();
                    let feedback = match option.option_type {
                        ShowInIDEPermissionOptionType::Reject => trim_feedback(&reject_feedback),
                        ShowInIDEPermissionOptionType::AcceptOnce => {
                            trim_feedback(&accept_feedback)
                        }
                        ShowInIDEPermissionOptionType::Other => None,
                    };
                    pending_change.set(Some(ShowInIDEChange {
                        option,
                        input: input.clone(),
                        feedback,
                    }));
                }
                KeyCode::Esc => {
                    pending_change.set(Some(ShowInIDEChange {
                        option: ShowInIDEPermissionOption {
                            value: "no".to_string(),
                            label: "No".to_string(),
                            description: None,
                            option_type: ShowInIDEPermissionOptionType::Reject,
                        },
                        input: input.clone(),
                        feedback: None,
                    }));
                }
                KeyCode::Tab => pending_toggle.set(Some(focused_value.clone())),
                KeyCode::Up => {
                    if !options_for_input.is_empty() {
                        let next = focused_index.saturating_sub(1);
                        pending_focus.set(Some(options_for_input[next].value.clone()));
                    }
                }
                KeyCode::Down => {
                    if !options_for_input.is_empty() {
                        let next = (focused_index + 1).min(options_for_input.len() - 1);
                        pending_focus.set(Some(options_for_input[next].value.clone()));
                    }
                }
                _ => {}
            }
        }
    });

    let pending = { pending_change.read().clone() };
    if let Some(change) = pending {
        pending_change.set(None);
        (props.on_change)(change);
    }
    let focus = { pending_focus.read().clone() };
    if let Some(value) = focus {
        pending_focus.set(None);
        (props.set_focused_option)(value);
    }
    let toggle = { pending_toggle.read().clone() };
    if let Some(value) = toggle {
        pending_toggle.set(None);
        (props.on_input_mode_toggle)(value);
    }

    let select_options: Vec<SelectOptionData> = props
        .options
        .iter()
        .map(|option| SelectOptionData {
            label: option.label.clone(),
            description: option.description.clone(),
            // CC passes no `dimDescription`: Select's default dims it.
            dim_description: true,
            value: option.value.clone(),
            disabled: false,
            input: None,
        })
        .collect();
    let basename = show_in_ide_basename(&props.file_path);
    let show_tab_hint = (props.focused_option == "yes" && !props.yes_input_mode)
        || (props.focused_option == "no" && !props.no_input_mode);

    element! {
        Pane(color: Some(theme.permission)) {
            View(flex_direction: FlexDirection::Column, gap: 1u32) {
                Text(content: format!("Opened changes in {} ⧉", props.ide_name), color: theme.permission, weight: Weight::Bold)
                #(props.symlink_target.as_ref().map(|target| element! {
                    Text(content: show_in_ide_symlink_warning(target, &props.cwd), color: theme.warning)
                }))
                #(if props.is_supported_vscode_terminal {
                    Some(element! { Text(content: "Save file to continue…".to_string(), color: theme.inactive) })
                } else { None })
                View(flex_direction: FlexDirection::Column) {
                    View(flex_direction: FlexDirection::Row) {
                        Text(content: "Do you want to make this edit to ".to_string())
                        Text(content: basename, weight: Weight::Bold)
                        Text(content: "?".to_string())
                    }
                    Select(
                        options: select_options,
                        focused_index: focused_index,
                        selected_value: Some(props.focused_option.clone()),
                        layout: SelectLayout::Compact,
                    )
                }
                View(margin_top: 1u32, flex_direction: FlexDirection::Row) {
                    Text(content: if show_tab_hint { "Esc to cancel · Tab to amend".to_string() } else { "Esc to cancel".to_string() }, color: theme.inactive)
                }
            }
        }
    }
}
