//! Maps to: CC `components/WorktreeExitDialog.tsx`.
//!
//! Safety boundary: the official component shells out to git, calls
//! `cleanupWorktree`/`keepWorktree`/`killTmuxSession`, changes process cwd,
//! clears the plans-directory cache, writes session worktree state, and logs
//! analytics. Cometix preserves the official render branches, option copy,
//! subtitle/result-message construction, and callbacks from an explicit
//! `WorktreeSession` snapshot. Runtime cleanup/tmux/chdir/session writes remain
//! deferred to the worktree runtime slice.

use crate::components::custom_select::{Select, SelectLayout, SelectOptionData};
use crate::components::design_system::dialog::Dialog;
use crate::components::spinner::Spinner;
use crate::types::command::{CommandResultDisplay, LocalCommandUiDone};
use crate::utils::worktree::{
    WorktreeExitAction, WorktreeSession, worktree_exit_action_from_value, worktree_exit_options,
    worktree_exit_result_message, worktree_exit_subtitle,
};
use iocraft::prelude::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WorktreeExitStatus {
    Loading,
    #[default]
    Asking,
    Keeping,
    Removing,
    Done,
}

#[derive(Default, Props)]
pub struct WorktreeExitDialogProps<'a> {
    pub on_done: HandlerMut<'a, LocalCommandUiDone>,
    pub on_cancel: HandlerMut<'a, ()>,
    pub session: Option<WorktreeSession>,
    pub status: WorktreeExitStatus,
    pub changes: Vec<String>,
    pub commit_count: usize,
}

fn option_data(options: &[crate::utils::worktree::WorktreeExitOption]) -> Vec<SelectOptionData> {
    options
        .iter()
        .map(|option| SelectOptionData {
            label: option.label.clone(),
            value: option.value.clone(),
            description: Some(option.description.clone()),
            ..SelectOptionData::default()
        })
        .collect()
}

/// Maps to: CC `components/WorktreeExitDialog.tsx` `WorktreeExitDialog`.
#[component]
pub fn WorktreeExitDialog<'a>(
    props: &mut WorktreeExitDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let mut reported_no_session = hooks.use_state(|| false);
    let mut focused_index = hooks.use_state(|| 0usize);
    let mut pending_action = hooks.use_state(|| Option::<WorktreeExitAction>::None);
    let mut pending_cancel = hooks.use_state(|| false);

    // CC calls every hook of this dialog above its early returns
    // (`WorktreeExitDialog.tsx:106-114`, `:203-219`); the keys below belong to
    // the `<Select>` it renders only with a session and while asking
    // (`:287-298`). The handler is registered on every render so the hook
    // sequence never changes, and stays inert whenever that Select would not
    // be mounted.
    let changed_file_count = props.changes.len();
    let commit_count = props.commit_count;
    let select_mounted = props.status == WorktreeExitStatus::Asking && props.session.is_some();
    let (options, default_value) = match props.session.as_ref() {
        Some(session) if select_mounted => {
            let (worktree_options, default_value) =
                worktree_exit_options(session, changed_file_count, commit_count);
            (option_data(&worktree_options), default_value)
        }
        _ => (Vec::new(), String::new()),
    };

    hooks.use_terminal_events({
        let mut focused_index = focused_index;
        let mut pending_action = pending_action;
        let options = options.clone();
        move |event| {
            if !select_mounted {
                return;
            }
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
                        if let Some(action) = worktree_exit_action_from_value(&option.value) {
                            pending_action.set(Some(action));
                        }
                    }
                }
                _ => {}
            }
        }
    });

    let Some(session) = props.session.clone() else {
        if !reported_no_session.get() {
            reported_no_session.set(true);
            (props.on_done)(LocalCommandUiDone {
                result: Some("No active worktree session found".to_string()),
                display: Some(CommandResultDisplay::System),
                ..Default::default()
            });
        }
        return element! { View() }.into_any();
    };

    match props.status {
        WorktreeExitStatus::Loading | WorktreeExitStatus::Done => {
            return element! { View() }.into_any();
        }
        WorktreeExitStatus::Keeping => {
            return element! {
                View(flex_direction: FlexDirection::Row, margin_y: 1u32) {
                    Spinner
                    Text(content: "Keeping worktree…".to_string())
                }
            }
            .into_any();
        }
        WorktreeExitStatus::Removing => {
            return element! {
                View(flex_direction: FlexDirection::Row, margin_y: 1u32) {
                    Spinner
                    Text(content: "Removing worktree…".to_string())
                }
            }
            .into_any();
        }
        WorktreeExitStatus::Asking => {}
    }

    let subtitle = worktree_exit_subtitle(&session, changed_file_count, commit_count);
    let option_count = options.len().max(1);
    let default_index = options
        .iter()
        .position(|option| option.value == default_value)
        .unwrap_or(0);
    if focused_index.get() >= options.len() && !options.is_empty() {
        focused_index.set(default_index);
    }

    let action = { pending_action.read().clone() };
    if let Some(action) = action {
        pending_action.set(None);
        let result =
            worktree_exit_result_message(&session, changed_file_count, commit_count, action);
        (props.on_done)(LocalCommandUiDone {
            result: Some(result),
            display: None,
            ..Default::default()
        });
    }

    if pending_cancel.get() {
        pending_cancel.set(false);
        (props.on_cancel)(());
    }

    element! {
        Dialog(
            title: "Exiting worktree session".to_string(),
            subtitle: Some(subtitle),
            on_cancel: move |_| {
                // Official behavior calls `onCancel` when provided; otherwise it
                // falls back to selecting `keep`. Cometix exposes the explicit
                // callback path in this safe UI boundary.
                pending_cancel.set(true);
            },
        ) {
            Select(
                options: options,
                focused_index: focused_index.get().min(option_count - 1),
                selected_value: Some(default_value),
                visible_option_count: option_count,
                layout: SelectLayout::Compact,
                hide_indexes: true,
            )
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_render::{KeyBatch, play_keys};
    use crate::utils::theme;
    use std::sync::{Arc, Mutex};

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    fn session(tmux: bool) -> WorktreeSession {
        WorktreeSession {
            original_cwd: "/repo".to_string(),
            worktree_path: "/repo-feature".to_string(),
            worktree_name: "feature".to_string(),
            worktree_branch: Some("cometix/feature".to_string()),
            original_branch: Some("main".to_string()),
            original_head_commit: Some("abc123".to_string()),
            session_id: "session-1".to_string(),
            tmux_session_name: tmux.then(|| "repo_cometix_feature".to_string()),
            hook_based: None,
            creation_duration_ms: None,
            used_sparse_paths: None,
        }
    }

    /// Mounts the dialog while loading and moves it to asking on the same
    /// instance, the way CC's own `status` state moves
    /// (`WorktreeExitDialog.tsx:42-99`).
    #[component]
    fn LoadingThenAskingHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let mut status = hooks.use_state(|| WorktreeExitStatus::Loading);
        hooks.use_effect(move || status.set(WorktreeExitStatus::Asking), ());
        element! {
            WorktreeExitDialog(session: Some(session(false)), status: status.get())
        }
    }

    /// The key hook used to sit after the loading return, so the asking render
    /// called one hook more than the first and iocraft panicked "Unexpected
    /// hook type!".
    #[test]
    fn worktree_exit_dialog_survives_loading_then_asking_on_one_instance() {
        use futures::StreamExt as _;
        futures::executor::block_on(async {
            let mut app = element! {
                ContextProvider(value: Context::owned(*theme::current())) {
                    LoadingThenAskingHarness
                }
            };
            let mut frames = Box::pin(
                app.mock_terminal_render_loop(MockTerminalConfig::default().with_size(120, 24)),
            );
            // A panic on the asking render fails the test at once; options
            // that never show leave it to the harness timeout.
            while !frames
                .next()
                .await
                .expect("the asking render never showed the options")
                .to_string()
                .contains("Keep worktree")
            {}
        });
    }
}
