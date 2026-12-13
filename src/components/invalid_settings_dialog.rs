//! Maps to: CC `components/InvalidSettingsDialog.tsx`.
//!
//! The official dialog lets the caller decide whether `onExit` terminates the
//! process and whether `onContinue` skips invalid files. This component mirrors
//! the render/selection boundary only.

use crate::components::custom_select::{Select, SelectLayout, SelectOptionData};
use crate::components::design_system::dialog::Dialog;
use crate::components::validation_errors_list::ValidationErrorsList;
use crate::utils::settings::ValidationError;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvalidSettingsChoice {
    Exit,
    Continue,
}

impl InvalidSettingsChoice {
    fn value(self) -> &'static str {
        match self {
            Self::Exit => "exit",
            Self::Continue => "continue",
        }
    }
}

/// Maps to: CC `components/InvalidSettingsDialog.tsx` `Select` options.
pub fn invalid_settings_options() -> Vec<SelectOptionData> {
    vec![
        SelectOptionData {
            label: "Exit and fix manually".to_string(),
            value: InvalidSettingsChoice::Exit.value().to_string(),
            ..SelectOptionData::default()
        },
        SelectOptionData {
            label: "Continue without these settings".to_string(),
            value: InvalidSettingsChoice::Continue.value().to_string(),
            ..SelectOptionData::default()
        },
    ]
}

fn choice_from_value(value: &str) -> InvalidSettingsChoice {
    match value {
        "continue" => InvalidSettingsChoice::Continue,
        _ => InvalidSettingsChoice::Exit,
    }
}

#[derive(Default, Props)]
pub struct InvalidSettingsDialogProps<'a> {
    pub settings_errors: Vec<ValidationError>,
    pub on_continue: HandlerMut<'a, ()>,
    pub on_exit: HandlerMut<'a, ()>,
}

/// Maps to: CC `components/InvalidSettingsDialog.tsx` `InvalidSettingsDialog`.
#[component]
pub fn InvalidSettingsDialog<'a>(
    props: &mut InvalidSettingsDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let focused_index = hooks.use_state(|| 0usize);
    let mut pending_choice = hooks.use_state(|| Option::<InvalidSettingsChoice>::None);
    let options = invalid_settings_options();
    let option_count = options.len().max(1);

    hooks.use_terminal_events({
        let mut focused_index = focused_index;
        let mut pending_choice = pending_choice;
        let options = options.clone();
        move |event| {
            let TerminalEvent::Key(KeyEvent { code, kind, .. }) = event else {
                return;
            };
            if kind == KeyEventKind::Release {
                return;
            }
            match code {
                KeyCode::Up | KeyCode::Char('k') => {
                    focused_index.set(focused_index.get().saturating_sub(1));
                }
                KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                    focused_index
                        .set((focused_index.get() + 1).min(options.len().saturating_sub(1)));
                }
                KeyCode::Enter => {
                    if let Some(option) = options.get(focused_index.get()) {
                        pending_choice.set(Some(choice_from_value(&option.value)));
                    }
                }
                _ => {}
            }
        }
    });

    let choice = { pending_choice.read().clone() };
    if let Some(choice) = choice {
        pending_choice.set(None);
        match choice {
            InvalidSettingsChoice::Exit => (props.on_exit)(()),
            InvalidSettingsChoice::Continue => (props.on_continue)(()),
        }
    }

    element! {
        Dialog(
            title: "Settings Error".to_string(),
            color: Some(theme.warning),
            on_cancel: move |_| {
                pending_choice.set(Some(InvalidSettingsChoice::Exit));
            },
        ) {
            ValidationErrorsList(errors: props.settings_errors.clone())
            Text(
                content: "Files with errors are skipped entirely, not just the invalid settings.".to_string(),
                color: theme.inactive,
                wrap: TextWrap::Wrap,
            )
            Select(
                options: options,
                focused_index: focused_index.get().min(option_count - 1),
                visible_option_count: option_count,
                layout: SelectLayout::CompactVertical,
                hide_indexes: true,
            )
        }
    }
}
