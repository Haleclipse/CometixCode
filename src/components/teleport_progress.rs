//! Maps to: CC `components/TeleportProgress.tsx`.
//!
//! The official file also exports `teleportWithProgress(...)`, which performs
//! remote resume and branch checkout side effects. Cometix keeps that runtime
//! flow deferred to the teleport service slice; this component ports the
//! progress UI and step model only.

use crate::constants::figures;
use iocraft::prelude::*;

pub const TELEPORT_SPINNER_FRAMES: &[&str] = &["◐", "◓", "◑", "◒"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TeleportProgressStep {
    #[default]
    Validating,
    FetchingLogs,
    FetchingBranch,
    CheckingOut,
}

impl TeleportProgressStep {
    pub fn key(self) -> &'static str {
        match self {
            Self::Validating => "validating",
            Self::FetchingLogs => "fetching_logs",
            Self::FetchingBranch => "fetching_branch",
            Self::CheckingOut => "checking_out",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TeleportProgressStepDef {
    pub key: TeleportProgressStep,
    pub label: &'static str,
}

/// Maps to: CC `components/TeleportProgress.tsx#STEPS`.
pub const TELEPORT_PROGRESS_STEPS: &[TeleportProgressStepDef] = &[
    TeleportProgressStepDef {
        key: TeleportProgressStep::Validating,
        label: "Validating session",
    },
    TeleportProgressStepDef {
        key: TeleportProgressStep::FetchingLogs,
        label: "Fetching session logs",
    },
    TeleportProgressStepDef {
        key: TeleportProgressStep::FetchingBranch,
        label: "Getting branch info",
    },
    TeleportProgressStepDef {
        key: TeleportProgressStep::CheckingOut,
        label: "Checking out branch",
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TeleportProgressRowState {
    Complete,
    Current,
    Pending,
}

pub fn teleport_progress_step_index(current_step: TeleportProgressStep) -> usize {
    TELEPORT_PROGRESS_STEPS
        .iter()
        .position(|step| step.key == current_step)
        .unwrap_or(0)
}

pub fn teleport_progress_row_state(
    current_step: TeleportProgressStep,
    row_index: usize,
) -> TeleportProgressRowState {
    let current_index = teleport_progress_step_index(current_step);
    if row_index < current_index {
        TeleportProgressRowState::Complete
    } else if row_index == current_index {
        TeleportProgressRowState::Current
    } else {
        TeleportProgressRowState::Pending
    }
}

#[derive(Default, Props)]
pub struct TeleportProgressProps {
    pub current_step: TeleportProgressStep,
    pub session_id: Option<String>,
    /// Maps to official `useAnimationFrame(100)` frame selection; callers pass
    /// the current frame index in deterministic renders/tests.
    pub frame_index: usize,
}

/// Maps to: CC `components/TeleportProgress.tsx#TeleportProgress`.
#[component]
pub fn TeleportProgress(
    props: &TeleportProgressProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let frame = TELEPORT_SPINNER_FRAMES[props.frame_index % TELEPORT_SPINNER_FRAMES.len()];
    // CC `:46` `sessionId && …`: an empty id shows nothing.
    let session_id = props.session_id.clone().filter(|id| !id.is_empty());

    // CC's Texts here all take Ink's default `wrap`.
    element! {
        View(flex_direction: FlexDirection::Column, padding_left: 1u32, padding_right: 1u32, padding_top: 1u32, padding_bottom: 1u32) {
            View(margin_bottom: 1u32) {
                Text(content: format!("{frame} Teleporting session…"), weight: Weight::Bold, color: theme.claude)
            }
            #(session_id.map(|session_id| element! {
                View(margin_bottom: 1u32) {
                    // CC `:47` `<Text dimColor>`: ThemedText's inactive
                    // foreground, not SGR dim.
                    Text(content: session_id, color: theme.inactive)
                }
            }))
            View(flex_direction: FlexDirection::Column, margin_left: 2u32) {
                #(TELEPORT_PROGRESS_STEPS.iter().enumerate().map(|(index, step)| {
                    let state = teleport_progress_row_state(props.current_step, index);
                    // CC `:58-80`. The complete tick's `color = 'green'` is no
                    // theme key, so ThemedText resolves it to `undefined` and
                    // the tick takes the text colour; a pending row is
                    // `dimColor` (inactive, which wins over `color`).
                    let (icon, color, pending, bold) = match state {
                        TeleportProgressRowState::Complete => (figures::get().tick.to_string(), None, false, false),
                        TeleportProgressRowState::Current => (frame.to_string(), Some(theme.claude), false, true),
                        TeleportProgressRowState::Pending => (figures::get().circle.to_string(), Some(theme.inactive), true, false),
                    };
                    let label_color = pending.then_some(theme.inactive);
                    element! {
                        View(flex_direction: FlexDirection::Row) {
                            // CC `:73-77`: the fallback circle `( )` is wider
                            // than this column and wraps inside it, as in CC.
                            View(width: 2u32) {
                                Text(content: icon, color: color)
                            }
                            Text(content: step.label.to_string(), color: label_color, weight: if bold { Weight::Bold } else { Weight::Normal })
                        }
                    }
                }).collect::<Vec<_>>())
            }
        }
    }
}
