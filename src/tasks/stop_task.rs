//! Shared task stopping logic.
//!
//! Maps to CC `tasks/stopTask.ts`.
//! TaskStopTool and the SDK `stop_task` control both delegate here so lookup,
//! status validation, kill dispatch, and shell-notification suppression have a
//! single production owner.

use crate::state::app_state_store::AppState;
use crate::state::store::AppStore;
use crate::tasks::types::TaskState;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopTaskErrorCode {
    NotFound,
    NotRunning,
    UnsupportedType,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StopTaskError {
    pub code: StopTaskErrorCode,
    message: String,
}

impl StopTaskError {
    fn new(message: impl Into<String>, code: StopTaskErrorCode) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for StopTaskError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for StopTaskError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StopTaskResult {
    pub task_id: String,
    pub task_type: String,
    pub command: Option<String>,
}

fn not_running(task_id: &str, status: &str) -> StopTaskError {
    StopTaskError::new(
        format!("Task {task_id} is not running (status: {status})"),
        StopTaskErrorCode::NotRunning,
    )
}

/// Look up a task, validate it is running, dispatch its concrete kill
/// implementation, and preserve the official shell-only notification
/// suppression rule.
///
/// Maps to CC `tasks/stopTask.ts:38-100`. `app_state` is what the context's
/// `getAppState()` returns (`:43`); `set_app_state` is its `setAppState`, and
/// `None` is one that writes nothing — an async subagent's — so the kill's
/// updater never runs and nothing is killed, while the stop still reports
/// success, as in CC.
pub async fn stop_task(
    task_id: &str,
    app_state: &AppState,
    set_app_state: Option<&AppStore>,
) -> Result<StopTaskResult, StopTaskError> {
    // CC `:44-48`.
    let Some(task) = app_state.tasks.get(task_id) else {
        return Err(StopTaskError::new(
            format!("No task found with ID: {task_id}"),
            StopTaskErrorCode::NotFound,
        ));
    };
    let (status, task_type, description) = (task.status(), task.task_type(), task.description());
    // CC `:50-55`.
    if status != "running" {
        return Err(not_running(task_id, status));
    }

    // CC `:57-65` — `getTaskByType(task.type)` (`tasks.ts:22-39`): local
    // shell, local agent, remote agent and dream, plus the workflow and
    // monitor tasks behind features this build does not carry. In-process
    // teammates are not in that list. The kill's result is not looked at.
    match task_type {
        // `killShellTasks.ts:16-45`. Its `void evictTaskOutput(taskId)` sits
        // outside the updater and runs even with a writer that writes
        // nothing; Rust's is a no-op stub, so the branch skips it with the
        // kill. Revisit when it gains a body.
        "local_bash" => {
            if let Some(store) = set_app_state {
                crate::tasks::local_shell_task::kill_shell_tasks::kill_task(task_id, store);
            }
        }
        "local_agent" => {
            if let Some(store) = set_app_state {
                crate::tasks::local_agent_task::kill_async_agent(task_id, store);
            }
        }
        // `DreamTask.ts:132-157`.
        "dream" => {
            if let Some(store) = set_app_state {
                crate::tasks::dream_task::kill_dream_task(task_id, store);
            }
        }
        // `remote_agent` is in CC's list, but no Rust site creates remote
        // agent tasks and `RemoteAgentTask.kill` is not ported.
        _ => {
            return Err(StopTaskError::new(
                format!("Unsupported task type: {task_type}"),
                StopTaskErrorCode::UnsupportedType,
            ));
        }
    }

    // CC `:70-95` — a shell task not already marked by the kill is marked
    // notified, so its "exit code 137" notification is suppressed. CC's
    // updater checks only `!prevTask || prevTask.notified`; the variant
    // match here is the same test, as a task id never changes type.
    // Suppressing the XML notification suppresses the event print parses out
    // of it, so the SDK hears of the stop directly.
    let shell = crate::tasks::local_shell_task::guards::is_local_shell_task(task);
    if let (Some(shell), Some(store)) = (shell, set_app_state) {
        let mut suppressed = false;
        crate::utils::task::framework::update_task_state(task_id, store, |current| {
            match current.as_ref() {
                TaskState::LocalShell(current) if !current.notified => {
                    suppressed = true;
                    Arc::new(TaskState::LocalShell(
                        crate::tasks::local_shell_task::guards::LocalShellTaskState {
                            notified: true,
                            ..current.clone()
                        },
                    ))
                }
                _ => Arc::clone(current),
            }
        });
        if suppressed {
            crate::utils::sdk_event_queue::emit_task_terminated_sdk(
                task_id,
                crate::utils::sdk_event_queue::SdkTaskStatus::Stopped,
                crate::utils::sdk_event_queue::TaskTerminatedSdkOptions {
                    tool_use_id: shell.tool_use_id.clone(),
                    summary: Some(shell.description.clone()),
                    ..Default::default()
                },
            );
        }
    }

    // CC `:97`.
    let command = match shell {
        Some(shell) => shell.command.clone(),
        None => description.to_string(),
    };
    Ok(StopTaskResult {
        task_id: task_id.to_string(),
        task_type: task_type.to_string(),
        command: Some(command),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stop_task_kills_shell_and_suppresses_completion_notification_like_official() {
        let task_id = format!("task_{}", uuid::Uuid::new_v4().simple());
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        store.replace_with(|state| {
            std::sync::Arc::make_mut(&mut state.tasks).insert(
                task_id.clone(),
                std::sync::Arc::new(crate::tasks::types::TaskState::LocalShell(
                    crate::tasks::local_shell_task::guards::LocalShellTaskState {
                        id: task_id.clone(),
                        task_type: "local_bash".to_string(),
                        command: "sleep 30".to_string(),
                        description: "wait".to_string(),
                        status: "running".to_string(),
                        result: None,
                        notified: false,
                        shell_command: None,
                        unregister_cleanup: None,
                        last_reported_total_lines: 0,
                        is_backgrounded: true,
                        agent_id: None,
                        tool_use_id: Some("toolu_shell".to_string()),
                        kind: None,
                        start_time_ms: 0,
                        end_time_ms: None,
                    },
                )),
            );
        });

        let _env = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _interactive = crate::bootstrap::state::IsInteractiveGuard::capture();
        crate::bootstrap::state::set_is_interactive(false);
        let _ = crate::utils::sdk_event_queue::drain_sdk_events();
        let result = stop_task(&task_id, &store.get(), Some(&store))
            .await
            .unwrap();
        assert_eq!(result.task_type, "local_bash");
        assert_eq!(result.command.as_deref(), Some("sleep 30"));
        let state = store.get();
        let crate::tasks::types::TaskState::LocalShell(task) =
            state.tasks.get(&task_id).unwrap().as_ref()
        else {
            panic!("expected local shell task");
        };
        assert_eq!(task.status, "killed");
        assert!(task.notified);
        // `killTask` already marked it notified (`killShellTasks.ts:34-41`),
        // so `stopTask`'s own mark finds nothing to suppress and emits no
        // terminal event (`stopTask.ts:72-94`).
        assert!(crate::utils::sdk_event_queue::drain_sdk_events().is_empty());
    }

    #[tokio::test]
    async fn stop_task_keeps_agent_notification_available_for_abort_catch() {
        let _lock = crate::tasks::local_agent_task::TEST_LOCAL_AGENT_TASK_LOCK
            .lock()
            .unwrap();
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
        let store = AppStore::new(crate::state::app_state_store::AppState::default(), None);
        let task_id = format!("agent-{}", uuid::Uuid::new_v4());
        crate::tasks::local_agent_task::register_async_agent(
            crate::tasks::local_agent_task::RegisterAsyncAgentParams {
                agent_id: task_id.clone(),
                description: "inspect".to_string(),
                prompt: "read files".to_string(),
                selected_agent: crate::tools::agent_tool::load_agents_dir::AgentDefinition::new(
                    "general-purpose",
                    "Use for general tasks",
                    crate::tools::agent_tool::load_agents_dir::AgentDefinitionSource::BuiltIn,
                ),
                tool_use_id: Some("toolu_agent".to_string()),
            },
            &store,
        );

        let result = stop_task(&task_id, &store.get(), Some(&store))
            .await
            .unwrap();
        assert_eq!(result.task_type, "local_agent");
        let task = crate::tasks::local_agent_task::get_local_agent_task(&task_id, &store).unwrap();
        assert_eq!(task.status, "killed");
        assert!(task.abort_controller.is_aborted());
        assert!(
            !task.notified,
            "agent abort catch owns the partial-result notification"
        );

        let _ = crate::utils::task::disk_output::cleanup_task_output(&task_id);
    }

    /// CC `stopTask.ts:57-63` — `getTaskByType` (`tasks.ts:22-39`) has no
    /// in-process teammate task, so the stop is refused and the teammate keeps
    /// running.
    #[tokio::test]
    async fn stop_task_refuses_an_in_process_teammate_like_official_task_list() {
        let store = AppStore::new(crate::state::app_state_store::AppState::default(), None);
        let task_id = format!("teammate-{}", uuid::Uuid::new_v4());
        let abort_controller = crate::tool::AbortController::default();
        crate::tasks::in_process_teammate_task::register_in_process_teammate_task(
            crate::tasks::in_process_teammate_task::RegisterInProcessTeammateParams {
                task_id: task_id.clone(),
                identity: crate::tasks::in_process_teammate_task::TeammateIdentity {
                    agent_id: "reviewer@team".to_string(),
                    agent_name: "reviewer".to_string(),
                    team_name: "team".to_string(),
                    color: None,
                    plan_mode_required: false,
                    parent_session_id: "parent".to_string(),
                },
                description: "review changes".to_string(),
                prompt: "review".to_string(),
                selected_agent: None,
                model: None,
                permission_mode: crate::types::permissions::PermissionMode::Default,
                tool_use_id: Some("toolu_teammate".to_string()),
                abort_controller: abort_controller.clone(),
                unregister_cleanup: None,
                spinner_verb: None,
                past_tense_verb: None,
            },
            &store,
        );

        let error = stop_task(&task_id, &store.get(), Some(&store))
            .await
            .unwrap_err();
        assert_eq!(error.code, StopTaskErrorCode::UnsupportedType);
        assert_eq!(
            error.to_string(),
            "Unsupported task type: in_process_teammate"
        );
        let task =
            crate::tasks::in_process_teammate_task::get_in_process_teammate_task(&task_id, &store)
                .unwrap();
        assert_eq!(task.status, "running");
        assert!(!abort_controller.is_aborted());
    }

    /// CC `stopTask.ts:65-95`: the kill's result is not looked at, and a
    /// shell the kill left unmarked — here one that finished between the
    /// `getAppState()` read and the kill — is marked notified afterwards,
    /// which suppresses its XML notification, so the SDK hears of the stop
    /// directly. (CC reads and kills in one synchronous run, so it never
    /// meets this; the port's read is the caller's snapshot.)
    #[tokio::test]
    async fn stop_task_marks_a_shell_the_kill_left_unmarked() {
        let _env = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let task_id = format!("task_{}", uuid::Uuid::new_v4().simple());
        let shell = |status: &str| {
            Arc::new(TaskState::LocalShell(
                crate::tasks::local_shell_task::guards::LocalShellTaskState {
                    id: task_id.clone(),
                    task_type: "local_bash".to_string(),
                    command: "sleep 30".to_string(),
                    description: "wait".to_string(),
                    status: status.to_string(),
                    result: None,
                    notified: false,
                    shell_command: None,
                    unregister_cleanup: None,
                    last_reported_total_lines: 0,
                    is_backgrounded: true,
                    agent_id: None,
                    tool_use_id: None,
                    kind: None,
                    start_time_ms: 0,
                    end_time_ms: None,
                },
            ))
        };
        let read_while_running = {
            let mut state = AppState::default();
            Arc::make_mut(&mut state.tasks).insert(task_id.clone(), shell("running"));
            state
        };
        let store = AppStore::new(AppState::default(), None);
        store.replace_with(|state| {
            Arc::make_mut(&mut state.tasks).insert(task_id.clone(), shell("completed"));
        });

        let _interactive = crate::bootstrap::state::IsInteractiveGuard::capture();
        crate::bootstrap::state::set_is_interactive(false);
        let _ = crate::utils::sdk_event_queue::drain_sdk_events();
        let result = stop_task(&task_id, &read_while_running, Some(&store))
            .await
            .expect("CC does not look at the kill's result");
        let closed = crate::utils::sdk_event_queue::drain_sdk_events();
        assert_eq!(closed.len(), 1, "{closed:#?}");
        assert_eq!(closed[0]["status"], "stopped");
        assert_eq!(closed[0]["summary"], "wait");
        assert_eq!(result.command.as_deref(), Some("sleep 30"));
        let state = store.get();
        let TaskState::LocalShell(task) = state.tasks.get(&task_id).unwrap().as_ref() else {
            panic!("expected local shell task");
        };
        assert_eq!(task.status, "completed", "the kill left it alone");
        assert!(task.notified, "the suppression write marked it");
    }

    /// CC `TaskStopTool.ts:109-120` passes the context's `setAppState`, which
    /// writes nothing in an async subagent: the kill's updater never runs,
    /// the shell keeps running, and the stop still reports success.
    #[tokio::test]
    async fn stop_task_without_a_writer_kills_nothing_and_still_succeeds() {
        let task_id = format!("task_{}", uuid::Uuid::new_v4().simple());
        let store = AppStore::new(crate::state::app_state_store::AppState::default(), None);
        store.replace_with(|state| {
            std::sync::Arc::make_mut(&mut state.tasks).insert(
                task_id.clone(),
                std::sync::Arc::new(TaskState::LocalShell(
                    crate::tasks::local_shell_task::guards::LocalShellTaskState {
                        id: task_id.clone(),
                        task_type: "local_bash".to_string(),
                        command: "sleep 30".to_string(),
                        description: "wait".to_string(),
                        status: "running".to_string(),
                        result: None,
                        notified: false,
                        shell_command: None,
                        unregister_cleanup: None,
                        last_reported_total_lines: 0,
                        is_backgrounded: true,
                        agent_id: None,
                        tool_use_id: None,
                        kind: None,
                        start_time_ms: 0,
                        end_time_ms: None,
                    },
                )),
            );
        });

        let result = stop_task(&task_id, &store.get(), None).await.unwrap();
        assert_eq!(result.command.as_deref(), Some("sleep 30"));
        let state = store.get();
        let TaskState::LocalShell(task) = state.tasks.get(&task_id).unwrap().as_ref() else {
            panic!("expected local shell task");
        };
        assert_eq!(task.status, "running");
        assert!(!task.notified);
    }
}
