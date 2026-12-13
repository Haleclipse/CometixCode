//! Maps to: CC `components/permissions/useShellPermissionFeedback.ts`.
//!
//! React hook state is represented here as pure state-transition helpers. The
//! permission dialog components own the iocraft event wiring; this module keeps
//! the official yes/no feedback-mode, focus, and reject semantics reusable for
//! Bash and PowerShell without emitting analytics.

use crate::utils::string_utils::JsTrim;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellPermissionFeedbackState {
    pub yes_input_mode: bool,
    pub no_input_mode: bool,
    pub yes_feedback_mode_entered: bool,
    pub no_feedback_mode_entered: bool,
    pub accept_feedback: String,
    pub reject_feedback: String,
    pub focused_option: String,
}

impl Default for ShellPermissionFeedbackState {
    fn default() -> Self {
        Self {
            yes_input_mode: false,
            no_input_mode: false,
            yes_feedback_mode_entered: false,
            no_feedback_mode_entered: false,
            accept_feedback: String::new(),
            reject_feedback: String::new(),
            focused_option: "yes".to_string(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellFeedbackModeEvent {
    AcceptFeedbackModeEntered,
    AcceptFeedbackModeCollapsed,
    RejectFeedbackModeEntered,
    RejectFeedbackModeCollapsed,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShellFocusOutcome {
    pub user_interaction: bool,
    pub collapsed_yes_input: bool,
    pub collapsed_no_input: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellRejectOutcome {
    pub feedback: Option<String>,
    pub has_feedback: bool,
    pub escape_without_feedback: bool,
    pub explainer_visible: bool,
}

/// Maps to: CC `useShellPermissionFeedback.ts#handleInputModeToggle`.
pub fn handle_shell_input_mode_toggle(
    state: &mut ShellPermissionFeedbackState,
    option: &str,
) -> Option<ShellFeedbackModeEvent> {
    match option {
        "yes" => {
            if state.yes_input_mode {
                state.yes_input_mode = false;
                Some(ShellFeedbackModeEvent::AcceptFeedbackModeCollapsed)
            } else {
                state.yes_input_mode = true;
                state.yes_feedback_mode_entered = true;
                Some(ShellFeedbackModeEvent::AcceptFeedbackModeEntered)
            }
        }
        "no" => {
            if state.no_input_mode {
                state.no_input_mode = false;
                Some(ShellFeedbackModeEvent::RejectFeedbackModeCollapsed)
            } else {
                state.no_input_mode = true;
                state.no_feedback_mode_entered = true;
                Some(ShellFeedbackModeEvent::RejectFeedbackModeEntered)
            }
        }
        _ => None,
    }
}

/// Maps to: CC `useShellPermissionFeedback.ts#handleFocus`.
pub fn handle_shell_focus(
    state: &mut ShellPermissionFeedbackState,
    value: &str,
) -> ShellFocusOutcome {
    let mut outcome = ShellFocusOutcome {
        user_interaction: value != state.focused_option,
        ..ShellFocusOutcome::default()
    };

    if value != "yes" && state.yes_input_mode && state.accept_feedback.js_trim().is_empty() {
        state.yes_input_mode = false;
        outcome.collapsed_yes_input = true;
    }
    if value != "no" && state.no_input_mode && state.reject_feedback.js_trim().is_empty() {
        state.no_input_mode = false;
        outcome.collapsed_no_input = true;
    }
    state.focused_option = value.to_string();
    outcome
}

/// Maps to: CC `useShellPermissionFeedback.ts#handleReject`.
pub fn handle_shell_reject(feedback: Option<&str>, explainer_visible: bool) -> ShellRejectOutcome {
    let trimmed = feedback
        .map(JsTrim::js_trim)
        .filter(|value| !value.is_empty());
    ShellRejectOutcome {
        feedback: trimmed.map(str::to_string),
        has_feedback: trimmed.is_some(),
        escape_without_feedback: trimmed.is_none(),
        explainer_visible,
    }
}

/// Maps to: CC `useShellPermissionFeedback.ts:92-98` — the `escapeCount`
/// half of `handleReject`, for an outcome with
/// [`ShellRejectOutcome::escape_without_feedback`].
pub fn count_shell_permission_escape(store: &crate::state::store::AppStore) {
    store.set_state(|prev| {
        let mut attribution = (*prev.attribution).clone();
        attribution.escape_count += 1;
        let mut next = (**prev).clone();
        next.attribution = std::sync::Arc::new(attribution);
        crate::state::store::UpdateDecision::Replace {
            next: std::sync::Arc::new(next),
            result: (),
        }
    });
}
