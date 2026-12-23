//! Maps to: CC `components/permissions/FilePermissionDialog/useFilePermissionDialog.ts`.
//!
//! The file dialog's state: the options for the current context and input
//! modes, the two feedback texts, the focused option, `confirm:cycleMode`,
//! and the answer each option gives. The analytics events
//! (`tengu_accept_feedback_mode_entered` and its three siblings) are not
//! sent.

use super::FileOperationType;
use super::permission_options::{
    PermissionOption, PermissionOptionWithLabel, get_file_permission_options,
};
use super::use_permission_handler::{
    PermissionHandlerOptions, PermissionHandlerParams, handle_permission_option,
};
use crate::keybindings::types::ContextName;
use crate::keybindings::use_keybinding::{KeybindingHandlers, use_keybindings};
use crate::tool::ToolPermissionContext;
use crate::types::permissions::PermissionPromptResponse;
use crate::utils::string_utils::JsTrim;
use iocraft::prelude::*;
use std::sync::Arc;

/// Maps to: CC `UseFilePermissionDialogProps` (`:27-36`). CC's
/// `toolUseConfirm`, `onDone` and `onReject` are where the answer goes; here
/// that is `on_select`. `parseInput`'s input is attached by the caller whose
/// input differs from the request's (SedEdit's `_simulatedSedEdit`), and
/// `completionType` and `languageName` feed only the unsent events.
pub struct UseFilePermissionDialogProps {
    pub file_path: String,
    pub operation_type: FileOperationType,
    pub on_select: Handler<PermissionPromptResponse>,
    /// CC `onReject`, the REPL's `handleQueuedCommandOnCancel`, which
    /// `handleReject` calls (`usePermissionHandler.ts:173-175`).
    pub on_reject: Handler<()>,
}

/// The hook's `useState` slots (`:64-71`).
#[derive(Clone, Copy)]
struct FilePermissionDialogStates {
    accept_feedback: State<String>,
    reject_feedback: State<String>,
    focused_option: State<String>,
    yes_input_mode: State<bool>,
    no_input_mode: State<bool>,
    yes_feedback_mode_entered: State<bool>,
    no_feedback_mode_entered: State<bool>,
}

/// Maps to: CC `UseFilePermissionDialogResult` (`:38-48`). The values are
/// this render's; the methods are the returned callbacks.
#[derive(Clone)]
pub struct UseFilePermissionDialogResult {
    pub options: Vec<PermissionOptionWithLabel>,
    pub accept_feedback: String,
    pub reject_feedback: String,
    pub focused_option: String,
    pub yes_input_mode: bool,
    pub no_input_mode: bool,
    states: FilePermissionDialogStates,
    cycle_mode_requested: State<bool>,
    file_path: String,
    operation_type: FileOperationType,
    tool_permission_context: Arc<ToolPermissionContext>,
    on_select: Handler<PermissionPromptResponse>,
    on_reject: Handler<()>,
}

impl UseFilePermissionDialogResult {
    /// Maps to: CC `onChange` (`:89-136`): the option's handler
    /// (`PERMISSION_HANDLERS[option.type]`) shapes the answer from the
    /// subscribed context, with the feedback, and the answer goes to
    /// `on_select`. `input` is `None` when it is the request's own.
    pub fn on_change(
        &self,
        option: &PermissionOption,
        input: Option<serde_json::Value>,
        feedback: Option<String>,
    ) {
        let params = PermissionHandlerParams {
            path: &self.file_path,
            tool_permission_context: &self.tool_permission_context,
            operation_type: self.operation_type,
        };
        let entered_feedback_mode = match option {
            PermissionOption::AcceptOnce => self.states.yes_feedback_mode_entered.get(),
            _ => self.states.no_feedback_mode_entered.get(),
        };
        let scope = match option {
            PermissionOption::AcceptSession { scope } => scope.clone(),
            _ => None,
        };
        let mut response = handle_permission_option(
            option,
            &params,
            PermissionHandlerOptions {
                has_feedback: feedback.as_deref().is_some_and(|text| !text.is_empty()),
                feedback,
                entered_feedback_mode,
                scope,
            },
        );
        // CC `handleReject`: `onDone(); onReject(); toolUseConfirm.onReject(…)`.
        if matches!(option, PermissionOption::Reject) {
            (self.on_reject)(());
        } else if input.is_some() {
            response.updated_input = input;
        }
        (self.on_select)(response);
    }

    /// Maps to: CC `handleCycleMode` (`:139-145`): the first accept-session
    /// option, whatever its scope, answers.
    pub fn handle_cycle_mode(&self) {
        if let Some(session_option) = self
            .options
            .iter()
            .find(|option| matches!(option.option, PermissionOption::AcceptSession { .. }))
        {
            self.on_change(&session_option.option, None, None);
        }
    }

    /// Maps to: CC `handleFocusedOptionChange` (`:154-167`), returned as
    /// `setFocusedOption`: leaving Yes or No closes its input when nothing
    /// was typed in it.
    pub fn set_focused_option(&self, value: &str) {
        let mut states = self.states;
        if value != "yes"
            && states.yes_input_mode.get()
            && states.accept_feedback.read().js_trim().is_empty()
        {
            states.yes_input_mode.set(false);
        }
        if value != "no"
            && states.no_input_mode.get()
            && states.reject_feedback.read().js_trim().is_empty()
        {
            states.no_input_mode.set(false);
        }
        states.focused_option.set(value.to_string());
    }

    /// Maps to: CC `handleInputModeToggle` (`:169-198`): Tab opens or closes
    /// the focused Yes or No input; opening records that feedback mode was
    /// entered.
    pub fn handle_input_mode_toggle(&self, value: &str) {
        let mut states = self.states;
        match value {
            "yes" => {
                if states.yes_input_mode.get() {
                    states.yes_input_mode.set(false);
                } else {
                    states.yes_input_mode.set(true);
                    states.yes_feedback_mode_entered.set(true);
                }
            }
            "no" => {
                if states.no_input_mode.get() {
                    states.no_input_mode.set(false);
                } else {
                    states.no_input_mode.set(true);
                    states.no_feedback_mode_entered.set(true);
                }
            }
            _ => {}
        }
    }

    /// Maps to: CC `setAcceptFeedback`, the Yes input's `onChange`
    /// (`onAcceptFeedbackChange`, `:81`).
    pub fn set_accept_feedback(&self, text: String) {
        let mut states = self.states;
        states.accept_feedback.set(text);
    }

    /// Maps to: CC `setRejectFeedback`, the No input's `onChange`
    /// (`onRejectFeedbackChange`, `:80`).
    pub fn set_reject_feedback(&self, text: String) {
        let mut states = self.states;
        states.reject_feedback.set(text);
    }

    /// Whether `confirm:cycleMode` was pressed since the last render; taking
    /// it clears it. The dialog answers with [`Self::handle_cycle_mode`] only
    /// when the same render has no Select answer (see the hook).
    pub fn take_cycle_mode_request(&self) -> bool {
        let mut requested = self.cycle_mode_requested;
        let was_requested = requested.get();
        if was_requested {
            requested.set(false);
        }
        was_requested
    }
}

/// Maps to: CC `useFilePermissionDialog` (`:53-212`).
pub fn use_file_permission_dialog(
    hooks: &mut Hooks,
    props: UseFilePermissionDialogProps,
) -> UseFilePermissionDialogResult {
    // CC `:63`.
    let tool_permission_context = crate::state::app_state::use_app_state(hooks, |state| {
        Arc::clone(&state.tool_permission_context)
    });
    let states = FilePermissionDialogStates {
        accept_feedback: hooks.use_state(String::new),
        reject_feedback: hooks.use_state(String::new),
        focused_option: hooks.use_state(|| "yes".to_string()),
        yes_input_mode: hooks.use_state(|| false),
        no_input_mode: hooks.use_state(|| false),
        yes_feedback_mode_entered: hooks.use_state(|| false),
        no_feedback_mode_entered: hooks.use_state(|| false),
    };
    let yes_input_mode = states.yes_input_mode.get();
    let no_input_mode = states.no_input_mode.get();

    // CC `:74-86`, memoized on `[filePath, toolPermissionContext,
    // operationType, yesInputMode, noInputMode]`. React compares the context
    // by identity; so does this, by address, and holding the last context
    // seen keeps its address from being reused by the next one.
    let mut last_context = hooks.use_ref(|| Arc::clone(&tool_permission_context));
    let options = hooks.use_memo(
        || {
            get_file_permission_options(
                &props.file_path,
                &tool_permission_context,
                props.operation_type,
                yes_input_mode,
                no_input_mode,
            )
        },
        (
            props.file_path.clone(),
            Arc::as_ptr(&tool_permission_context) as usize,
            props.operation_type,
            yes_input_mode,
            no_input_mode,
        ),
    );
    last_context.set(Arc::clone(&tool_permission_context));

    // CC `:148-151`: `confirm:cycleMode` in the Confirmation context. The
    // key handler cannot reach this render's options, so it asks the next
    // render to answer. CC answers each key as it arrives and the first
    // answer claims the row; here a key handler only records, so a frame
    // whose keys also chose or cancelled in the Select would answer twice —
    // the dialog takes the request and answers with it only when the Select
    // gave no answer in that render, the narrower grant winning.
    let mut cycle_mode_requested = hooks.use_state(|| false);
    let runtime = hooks
        .try_use_context::<crate::keybindings::keybinding_context::KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    let handlers: KeybindingHandlers = vec![(
        "confirm:cycleMode".to_string(),
        Box::new(move || {
            cycle_mode_requested.set(true);
            true
        }),
    )];
    use_keybindings(hooks, runtime, handlers, ContextName::Confirmation, || true);

    UseFilePermissionDialogResult {
        options,
        accept_feedback: states.accept_feedback.read().clone(),
        reject_feedback: states.reject_feedback.read().clone(),
        focused_option: states.focused_option.read().clone(),
        yes_input_mode,
        no_input_mode,
        states,
        cycle_mode_requested,
        file_path: props.file_path,
        operation_type: props.operation_type,
        tool_permission_context,
        on_select: props.on_select,
        on_reject: props.on_reject,
    }
}
