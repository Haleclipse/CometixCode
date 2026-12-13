//! Maps to: CC `components/InvalidConfigDialog.tsx`.
//!
//! Safety boundary: official `showInvalidConfigDialog` renders an Ink app,
//! writes `defaultConfig` to disk for reset, and calls `process.exit(...)`.
//! Cometix ports the dialog, options, safe theme constant, and exported wrapper
//! boundary, but does not write files or terminate the process in this slice.

use crate::components::custom_select::{Select, SelectLayout, SelectOptionData};
use crate::components::design_system::dialog::Dialog;
use crate::utils::errors::ConfigParseError;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

/// Maps to: CC `components/InvalidConfigDialog.tsx` `SAFE_ERROR_THEME_NAME`.
pub const SAFE_ERROR_THEME_NAME: &str = "dark";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvalidConfigChoice {
    Exit,
    Reset,
}

impl InvalidConfigChoice {
    fn value(self) -> &'static str {
        match self {
            Self::Exit => "exit",
            Self::Reset => "reset",
        }
    }
}

/// Maps to: CC `components/InvalidConfigDialog.tsx` `Select` options.
pub fn invalid_config_options() -> Vec<SelectOptionData> {
    vec![
        SelectOptionData {
            label: "Exit and fix manually".to_string(),
            value: InvalidConfigChoice::Exit.value().to_string(),
            ..SelectOptionData::default()
        },
        SelectOptionData {
            label: "Reset with default configuration".to_string(),
            value: InvalidConfigChoice::Reset.value().to_string(),
            ..SelectOptionData::default()
        },
    ]
}

fn choice_from_value(value: &str) -> InvalidConfigChoice {
    match value {
        "reset" => InvalidConfigChoice::Reset,
        _ => InvalidConfigChoice::Exit,
    }
}

#[derive(Default, Props)]
pub struct InvalidConfigDialogProps<'a> {
    pub file_path: String,
    pub error_description: String,
    pub on_exit: HandlerMut<'a, ()>,
    pub on_reset: HandlerMut<'a, ()>,
}

/// Maps to: CC `components/InvalidConfigDialog.tsx` `InvalidConfigDialog`.
#[component]
pub fn InvalidConfigDialog<'a>(
    props: &mut InvalidConfigDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let focused_index = hooks.use_state(|| 0usize);
    let mut pending_choice = hooks.use_state(|| Option::<InvalidConfigChoice>::None);
    let options = invalid_config_options();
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
            InvalidConfigChoice::Exit => (props.on_exit)(()),
            InvalidConfigChoice::Reset => (props.on_reset)(()),
        }
    }

    element! {
        Dialog(
            title: "Configuration Error".to_string(),
            color: Some(theme.error),
            on_cancel: move |_| {
                pending_choice.set(Some(InvalidConfigChoice::Exit));
            },
        ) {
            View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
                Text(
                    content: format!("The configuration file at {} contains invalid JSON.", props.file_path),
                    wrap: TextWrap::Wrap,
                )
                Text(content: props.error_description.clone(), wrap: TextWrap::Wrap)
            }
            View(flex_direction: FlexDirection::Column) {
                Text(content: "Choose an option:".to_string(), weight: Weight::Bold)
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
}

/// Maps to: CC `components/InvalidConfigDialog.tsx` `showInvalidConfigDialog`.
///
/// Official behavior mounts the dialog, writes default config on reset, unmounts,
/// and exits the process. The Cometix safe wrapper records the same entrypoint
/// and returns without rendering, writing, or exiting until a dedicated startup
/// error runtime slice wires this into the app shell.
pub async fn show_invalid_config_dialog(_error: ConfigParseError) {}
