//! Pure LocalShellTask kill helpers.
//!
//! Maps to: CC `tasks/LocalShellTask/killShellTasks.ts:1-76`.

use super::guards::LocalShellTaskState;
use crate::state::store::AppStore;
use crate::tasks::types::TaskState;

/// Maps to CC `killTask(taskId, setAppState)` (`killShellTasks.ts:16-45`).
/// CC kills the process and calls `unregisterCleanup` inside the updater;
/// here the updater takes them out and they run after it, so it stays free of
/// side effects. Returns whether a running task was killed.
pub fn kill_task(task_id: &str, store: &AppStore) -> bool {
    let mut handles = None;
    super::update_task(task_id, store, |task| {
        if task.status != "running" {
            return None;
        }
        handles = Some((task.shell_command.clone(), task.unregister_cleanup.clone()));
        Some(LocalShellTaskState {
            status: "killed".to_string(),
            notified: true,
            shell_command: None,
            unregister_cleanup: None,
            end_time_ms: Some(chrono::Utc::now().timestamp_millis()),
            ..task.clone()
        })
    });
    let Some((shell_command, cleanup)) = handles else {
        return false;
    };
    crate::utils::debug::log_for_debugging(&format!("LocalShellTask {task_id} kill requested"));
    if let Some(shell_command) = shell_command {
        shell_command.kill();
        shell_command.cleanup();
    }
    if let Some(cleanup) = cleanup {
        cleanup.unregister();
    }
    // CC `:45` `void evictTaskOutput(taskId)` not performed: the Rust
    // `evict_task_output` is a no-op stub (`utils/task/disk_output.rs`).
    // Revisit when it gains a body.
    true
}

/// Maps to CC `killShellTasksForAgent(agentId, getAppState, setAppState)`
/// (`killShellTasks.ts:53-76`): `store` stands for both handles, as the
/// caller (`runAgent.ts:847`) reads the same store it writes.
pub fn kill_shell_tasks_for_agent(agent_id: &str, store: &AppStore) {
    let running = store
        .get()
        .tasks
        .values()
        .filter_map(|task| match task.as_ref() {
            TaskState::LocalShell(shell)
                if shell.agent_id.as_deref() == Some(agent_id) && shell.status == "running" =>
            {
                Some(shell.id.clone())
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    for task_id in running {
        crate::utils::debug::log_for_debugging(&format!(
            "killShellTasksForAgent: killing orphaned shell task {task_id} (agent {agent_id} exiting)"
        ));
        kill_task(&task_id, store);
    }
    crate::utils::message_queue_manager::dequeue_all_matching(|command| {
        command.agent_id.as_deref() == Some(agent_id)
    });
}

/// Kills every running shell task in `store`: the test-side stand-in for the
/// per-task cleanup registrations a process exit would run.
#[cfg(test)]
pub fn kill_running_shell_tasks_for_test(store: &AppStore) {
    let running = store
        .get()
        .tasks
        .values()
        .filter_map(|task| match task.as_ref() {
            TaskState::LocalShell(shell) if shell.status == "running" => Some(shell.id.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    for task_id in running {
        kill_task(&task_id, store);
    }
}
