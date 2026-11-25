//! REPL wrapper for the cron scheduler.
//!
//! Maps to: CC `hooks/useScheduledTasks.ts`.
//! Fired prompts go into the command queue as `later` priority; REPL drains
//! them between turns (same role as `useQueueProcessor`).

use chrono::{Datelike, Local, Timelike};

use crate::tools::schedule_cron_tool::prompt::is_kairos_cron_enabled;
use crate::utils::cron_scheduler::{CHECK_INTERVAL_MS, CronScheduler, CronSchedulerOptions};
use crate::utils::cron_tasks::{CronTask, DEFAULT_CRON_JITTER_CONFIG};
use crate::utils::message_queue_manager::{QueuedCommand, enqueue_pending_notification};

pub use crate::utils::cron_scheduler::CHECK_INTERVAL_MS as SCHEDULED_TASKS_INTERVAL_MS;

/// Maps to: CC `useScheduledTasks.ts` `formatCronFireTime`.
pub fn format_cron_fire_time(d: chrono::DateTime<Local>) -> String {
    // en-US-ish: "Jul 14 4:55pm"
    let months = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let month = months[(d.month0() as usize).min(11)];
    let day = d.day();
    let hour = d.hour();
    let minute = d.minute();
    let (h12, ampm) = match hour {
        0 => (12, "am"),
        1..=11 => (hour, "am"),
        12 => (12, "pm"),
        _ => (hour - 12, "pm"),
    };
    format!("{month} {day} {h12}:{minute:02}{ampm}")
}

/// System-message content for a normal fire.
/// Maps to: CC `createScheduledTaskFireMessage` content string.
pub fn scheduled_task_fire_content() -> String {
    format!(
        "Running scheduled task ({})",
        format_cron_fire_time(Local::now())
    )
}

/// Enqueue a fired cron prompt for the lead REPL.
/// Maps to: CC `useScheduledTasks.ts` `enqueueForLead` (:71-82), tagged
/// `WORKLOAD_CRON` for the billing header's `cc_workload`: a turn of such
/// prompts alone runs in that workload (`handlePromptSubmit.ts:453-472`,
/// `handle_prompt_submit::turn_workload`); batched with a typed prompt, or
/// taken mid-turn as a queued command, it runs in that turn's.
pub fn enqueue_cron_fire_prompt(prompt: &str) {
    enqueue_pending_notification(QueuedCommand {
        value: prompt.to_string(),
        value_blocks: None,
        pre_expansion_value: None,
        pasted_contents: Default::default(),
        mode: "prompt".to_string(),
        priority: crate::utils::message_queue_manager::QueuePriority::Later,
        agent_id: None,
        is_meta: true,
        origin: None,
        uuid: None,
        skip_slash_commands: false,
        workload: Some(crate::utils::workload_context::WORKLOAD_CRON.to_string()),
        orphaned_permission: None,
    });
}

/// Create the REPL cron scheduler (session-only).
/// Maps to: CC `useScheduledTasks` effect body constructing `createCronScheduler`.
pub fn create_repl_cron_scheduler(assistant_mode: bool) -> CronScheduler {
    CronScheduler::create(CronSchedulerOptions {
        // CC `useScheduledTasks.ts:85-89`: `onFire: enqueueForLead`, which
        // only the missed-task notification reaches.
        on_fire: Box::new(enqueue_cron_fire_prompt),
        assistant_mode,
        get_jitter_config: Some(Box::new(|| DEFAULT_CRON_JITTER_CONFIG.clone())),
        is_killed: Some(Box::new(|| !is_kairos_cron_enabled())),
    })
}

/// Maps to: CC `useScheduledTasks.ts:92-115` `onFireTask`. A teammate's task
/// goes to that teammate while it lives; one whose teammate is gone is
/// removed, so a recurring task stops firing into nowhere. The lead's own
/// task returns its fire notice: the caller appends it and then queues the
/// prompt (`:113-114`, [`enqueue_cron_fire_prompt`]).
pub fn on_fire_task(task: &CronTask, store: &crate::state::store::AppStore) -> Option<String> {
    // `if (task.agentId)`: an empty id is the lead's.
    if let Some(agent_id) = task.agent_id.as_deref().filter(|id| !id.is_empty()) {
        let live_teammate = {
            let state = store.get();
            crate::tasks::in_process_teammate_task::find_teammate_task_by_agent_id(
                agent_id,
                &state.tasks,
            )
            .filter(|teammate| !crate::task::is_terminal_task_status(&teammate.status))
            .map(|teammate| teammate.task_id.clone())
        };
        // The teammate can end on its own thread between the read and the
        // injection, which then drops the message; that is the teammate CC
        // would have found gone.
        if let Some(teammate_id) = live_teammate
            && crate::tasks::in_process_teammate_task::inject_user_message_to_teammate(
                &teammate_id,
                task.prompt.clone(),
                store,
            )
        {
            return None;
        }
        crate::utils::debug::log_for_debugging(&format!(
            "[ScheduledTasks] teammate {agent_id} gone, removing orphaned cron {}",
            task.id
        ));
        if let Err(error) = crate::utils::cron_tasks::remove_cron_tasks(&[task.id.clone()]) {
            crate::utils::debug::log_for_debugging(&format!(
                "[ScheduledTasks] failed to remove orphaned cron {}: {error}",
                task.id
            ));
        }
        return None;
    }
    Some(scheduled_task_fire_content())
}

pub const fn check_interval_ms() -> u64 {
    CHECK_INTERVAL_MS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn teammate_cron(id: &str, agent_id: &str) -> CronTask {
        CronTask {
            id: id.to_string(),
            cron: "*/5 * * * *".to_string(),
            prompt: "check the build".to_string(),
            created_at: 0,
            last_fired_at: None,
            recurring: true,
            permanent: false,
            durable: Some(false),
            agent_id: Some(agent_id.to_string()),
        }
    }

    /// CC `useScheduledTasks.ts:92-115`: a teammate's task goes to that
    /// teammate while it runs, and is left in place; once the teammate is
    /// gone or done the task is removed instead of firing into nowhere.
    /// Neither adds a fire notice. The lead's own task returns the notice and
    /// leaves the queueing to the caller, which appends the notice first.
    #[test]
    fn a_teammate_task_reaches_its_teammate_or_is_removed_like_official() {
        crate::utils::cron_tasks::reset_cron_tasks_for_test();
        let mut initial = crate::state::app_state_store::AppState::default();
        let mut finished =
            crate::tasks::in_process_teammate_task::in_process_teammate_task_state_for_test(
                "task-beta",
                "beta",
                "team",
            );
        finished.status = "completed".to_string();
        for teammate in [
            crate::tasks::in_process_teammate_task::in_process_teammate_task_state_for_test(
                "task-alpha",
                "alpha",
                "team",
            ),
            finished,
        ] {
            Arc::make_mut(&mut initial.tasks).insert(
                teammate.task_id.clone(),
                Arc::new(crate::tasks::types::TaskState::InProcessTeammate(teammate)),
            );
        }
        let store = crate::state::store::AppStore::new(initial, None);
        let live = teammate_cron("cron-live", "alpha@team");
        let orphaned = teammate_cron("cron-orphaned", "gone@team");
        let finished_cron = teammate_cron("cron-finished", "beta@team");
        crate::utils::cron_tasks::add_session_cron_task(live.clone());
        crate::utils::cron_tasks::add_session_cron_task(orphaned.clone());
        crate::utils::cron_tasks::add_session_cron_task(finished_cron.clone());

        assert_eq!(on_fire_task(&live, &store), None);
        let pending = match store
            .get()
            .tasks
            .get("task-alpha")
            .map(|task| task.as_ref())
        {
            Some(crate::tasks::types::TaskState::InProcessTeammate(teammate)) => {
                teammate.pending_user_messages.clone()
            }
            _ => Vec::new(),
        };
        assert_eq!(pending, vec!["check the build".to_string()]);

        assert_eq!(on_fire_task(&orphaned, &store), None);
        assert_eq!(on_fire_task(&finished_cron, &store), None);
        let remaining = crate::utils::cron_tasks::get_session_cron_tasks()
            .into_iter()
            .map(|task| task.id)
            .collect::<Vec<_>>();
        assert_eq!(remaining, vec!["cron-live".to_string()]);

        crate::utils::message_queue_manager::clear_command_queue();
        let lead = CronTask {
            agent_id: None,
            ..teammate_cron("cron-lead", "")
        };
        let notice = on_fire_task(&lead, &store).expect("the lead's notice");
        assert!(notice.starts_with("Running scheduled task ("), "{notice}");
        assert_eq!(
            crate::utils::message_queue_manager::get_command_queue_length(),
            0,
            "the caller queues the prompt after appending the notice"
        );
    }
}
