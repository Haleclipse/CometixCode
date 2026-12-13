//! Maps to: CC `components/BypassPermissionsModeDialog.tsx`.
//!
//! Safety boundary: the official dialog logs analytics, writes
//! `skipDangerousModePermissionPrompt` to user settings on accept, and calls
//! `gracefulShutdownSync(...)` on decline/Escape. Cometix preserves the dialog,
//! option, and `onAccept` boundary only. Decline/Escape intentionally perform no
//! process exit or settings write in this safe UI slice.

use crate::components::custom_select::{Select, SelectLayout, SelectOptionData};
use crate::components::design_system::dialog::Dialog;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BypassPermissionsModeChoice {
    Accept,
    Decline,
}

impl BypassPermissionsModeChoice {
    fn value(self) -> &'static str {
        match self {
            Self::Accept => "accept",
            Self::Decline => "decline",
        }
    }
}

/// Maps to: CC `components/BypassPermissionsModeDialog.tsx` `Select` options.
pub fn bypass_permissions_mode_options() -> Vec<SelectOptionData> {
    vec![
        SelectOptionData {
            label: "No, exit".to_string(),
            value: BypassPermissionsModeChoice::Decline.value().to_string(),
            ..SelectOptionData::default()
        },
        SelectOptionData {
            label: "Yes, I accept".to_string(),
            value: BypassPermissionsModeChoice::Accept.value().to_string(),
            ..SelectOptionData::default()
        },
    ]
}

fn choice_from_value(value: &str) -> BypassPermissionsModeChoice {
    match value {
        "accept" => BypassPermissionsModeChoice::Accept,
        _ => BypassPermissionsModeChoice::Decline,
    }
}

#[derive(Default, Props)]
pub struct BypassPermissionsModeDialogProps<'a> {
    pub on_accept: HandlerMut<'a, ()>,
}

/// Maps to: CC `components/BypassPermissionsModeDialog.tsx`
/// `BypassPermissionsModeDialog`.
#[component]
pub fn BypassPermissionsModeDialog<'a>(
    props: &mut BypassPermissionsModeDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let focused_index = hooks.use_state(|| 0usize);
    let mut pending_choice = hooks.use_state(|| Option::<BypassPermissionsModeChoice>::None);
    let options = bypass_permissions_mode_options();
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
            BypassPermissionsModeChoice::Accept => {
                (props.on_accept)(());
            }
            BypassPermissionsModeChoice::Decline => {
                // Official path: `gracefulShutdownSync(1)` from select or
                // `gracefulShutdownSync(0)` from Escape. Safe Cometix path:
                // no process exit from render-only dialog slice.
            }
        }
    }

    element! {
        Dialog(
            title: "WARNING: Claude Code running in Bypass Permissions mode".to_string(),
            color: Some(theme.error),
            on_cancel: move |_| {
                pending_choice.set(Some(BypassPermissionsModeChoice::Decline));
            },
        ) {
            View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
                Text(
                    content: "In Bypass Permissions mode, Claude Code will not ask for your approval\nbefore running potentially dangerous commands.\nThis mode should only be used in a sandboxed container/VM that has\nrestricted internet access and can easily be restored if damaged.".to_string(),
                    wrap: TextWrap::Wrap,
                )
                Text(
                    content: "By proceeding, you accept all responsibility for actions taken while\nrunning in Bypass Permissions mode.".to_string(),
                    wrap: TextWrap::Wrap,
                )
                Link(url: "https://code.claude.com/docs/en/security".to_string())
            }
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
