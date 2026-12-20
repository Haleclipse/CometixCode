//! Maps to: CC `components/TeleportResumeWrapper.tsx`.
//!
//! The official wrapper composes `useTeleportResume`, analytics, keybindings,
//! and `ResumeTask`. Cometix keeps analytics and external teleport execution
//! outside this render boundary; callers provide the same state snapshot.

use crate::components::resume_task::{CodeSession, ResumeTask, ResumeTaskState};
use crate::components::spinner::Spinner;
use iocraft::prelude::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TeleportSource {
    #[default]
    CliArg,
    LocalCommand,
}

impl TeleportSource {
    /// Maps to: CC `hooks/useTeleportResume.tsx#TeleportSource`.
    pub fn as_official_str(self) -> &'static str {
        match self {
            Self::CliArg => "cliArg",
            Self::LocalCommand => "localCommand",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TeleportResumeError {
    pub message: String,
    pub formatted_message: Option<String>,
    pub is_operation_error: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TeleportResumeWrapperState {
    Selecting { resume_task_state: ResumeTaskState },
    Resuming { selected_session: CodeSession },
    Error { error: TeleportResumeError },
}

impl Default for TeleportResumeWrapperState {
    fn default() -> Self {
        Self::Selecting {
            resume_task_state: ResumeTaskState::default(),
        }
    }
}

#[derive(Default, Props)]
pub struct TeleportResumeWrapperProps {
    pub state: TeleportResumeWrapperState,
    pub is_embedded: bool,
    pub source: TeleportSource,
    /// Maps to official optional `onError`: when true, wrapper suppresses the
    /// inline error UI because caller handles the error externally.
    pub has_external_error_handler: bool,
}

/// Maps to: CC `TeleportResumeWrapper.tsx` loading branch.
pub fn teleport_resume_loading_lines(session_title: &str) -> (String, String) {
    (
        "Resuming session…".to_string(),
        format!("Loading \"{session_title}\"…"),
    )
}

/// Maps to: CC `components/TeleportResumeWrapper.tsx#TeleportResumeWrapper`.
#[component]
pub fn TeleportResumeWrapper(
    props: &TeleportResumeWrapperProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<crate::utils::theme::Theme>();
    let _ = props.source.as_official_str();
    match &props.state {
        TeleportResumeWrapperState::Resuming { selected_session } => {
            let (title, detail) = teleport_resume_loading_lines(&selected_session.title);
            element! {
                View(flex_direction: FlexDirection::Column, padding: 1u32) {
                    View(flex_direction: FlexDirection::Row) {
                        Spinner
                        Text(content: title, weight: Weight::Bold, wrap: TextWrap::NoWrap)
                    }
                    Text(content: detail, color: theme.inactive, wrap: TextWrap::NoWrap)
                }
            }
            .into_any()
        }
        TeleportResumeWrapperState::Error { error } => {
            if props.has_external_error_handler {
                return element! { View(width: 0u32, height: 0u32) }.into_any();
            }
            element! {
                View(flex_direction: FlexDirection::Column, padding: 1u32) {
                    // CC `:88-95`: `color="error"`; the `<Text bold>Esc` inside
                    // `<Text dimColor>` takes its `inactive` foreground.
                    Text(content: "Failed to resume session".to_string(), weight: Weight::Bold, color: theme.error, wrap: TextWrap::NoWrap)
                    Text(content: error.message.clone(), color: theme.inactive, wrap: TextWrap::Wrap)
                    // One `<Text dimColor>` flow with the bold key inside it.
                    View(margin_top: 1u32) {
                        Text(
                            segments: Some({
                                let mut key = StyledSegment::new("Esc");
                                key.styles.bold = Some(true);
                                vec![StyledSegment::new("Press "), key, StyledSegment::new(" to cancel")]
                            }),
                            color: theme.inactive,
                            wrap: TextWrap::Wrap,
                        )
                    }
                }
            }
            .into_any()
        }
        TeleportResumeWrapperState::Selecting { resume_task_state } => element! {
            ResumeTask(state: resume_task_state.clone())
        }
        .into_any(),
    }
}
