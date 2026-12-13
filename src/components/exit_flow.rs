//! Maps to: CC `components/ExitFlow.tsx`.
//!
//! Official `ExitFlow` calls `gracefulShutdown(0, 'prompt_input_exit')` after
//! invoking `onDone`. Cometix preserves the WorktreeExitDialog delegation,
//! goodbye fallback, and callback shape; the REPL's exit then ends the render
//! loop and the shutdown follows it (`graceful_shutdown::exit_after_render_loop`).

use crate::components::worktree_exit_dialog::{WorktreeExitDialog, WorktreeExitStatus};
use crate::types::command::{CommandResultDisplay, LocalCommandUiDone};
use crate::utils::worktree::WorktreeSession;
use iocraft::prelude::*;

pub const GOODBYE_MESSAGES: &[&str] = &["Goodbye!", "See ya!", "Bye!", "Catch you later!"];

/// Maps to: CC `getRandomGoodbyeMessage()` — `sample(GOODBYE_MESSAGES) ??
/// 'Goodbye!'`. Uniform pick without a rand dependency: UUIDv4 bytes are
/// cryptographically random and already in the tree.
pub fn random_goodbye_message() -> &'static str {
    let roll = uuid::Uuid::new_v4().as_bytes()[0] as usize;
    GOODBYE_MESSAGES[roll % GOODBYE_MESSAGES.len()]
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExitFlowDone {
    pub message: Option<String>,
    pub display: Option<CommandResultDisplay>,
    /// True when official code would have called `gracefulShutdown`.
    pub would_shutdown: bool,
}

#[derive(Default, Props)]
pub struct ExitFlowProps<'a> {
    pub on_done: HandlerMut<'a, ExitFlowDone>,
    pub on_cancel: HandlerMut<'a, ()>,
    pub show_worktree: bool,
    /// Snapshot consumed by the safe WorktreeExitDialog port. Official
    /// `WorktreeExitDialog` reads this from `getCurrentWorktreeSession()`.
    pub worktree_session: Option<WorktreeSession>,
    pub worktree_status: WorktreeExitStatus,
    pub worktree_changes: Vec<String>,
    pub worktree_commit_count: usize,
}

pub fn exit_flow_result_message(result_message: Option<String>) -> String {
    result_message.unwrap_or_else(|| random_goodbye_message().to_string())
}

/// Maps to: CC `components/ExitFlow.tsx` `ExitFlow`.
#[component]
pub fn ExitFlow<'a>(
    props: &mut ExitFlowProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let mut reported_plain_exit = hooks.use_state(|| false);
    let mut pending_done = hooks.use_state(|| Option::<ExitFlowDone>::None);
    let mut pending_cancel = hooks.use_state(|| false);

    let pending = { pending_done.read().clone() };
    if let Some(done) = pending {
        pending_done.set(None);
        (props.on_done)(done);
    }
    if pending_cancel.get() {
        pending_cancel.set(false);
        (props.on_cancel)(());
    }

    if props.show_worktree {
        let mut pending_done_for_dialog = pending_done;
        let mut pending_cancel_for_dialog = pending_cancel;
        return element! {
            WorktreeExitDialog(
                on_done: move |done: LocalCommandUiDone| {
                    pending_done_for_dialog.set(Some(ExitFlowDone {
                        message: Some(exit_flow_result_message(done.result)),
                        display: done.display,
                        would_shutdown: true,
                    }));
                },
                on_cancel: move |_| pending_cancel_for_dialog.set(true),
                session: props.worktree_session.clone(),
                status: props.worktree_status,
                changes: props.worktree_changes.clone(),
                commit_count: props.worktree_commit_count,
            )
        }
        .into_any();
    }

    if !reported_plain_exit.get() {
        reported_plain_exit.set(true);
        (props.on_done)(ExitFlowDone {
            message: Some(random_goodbye_message().to_string()),
            display: None,
            would_shutdown: true,
        });
    }

    element! { View {} }.into_any()
}
