//! Maps to: CC `components/tasks/taskStatusUtils.tsx:1-118`.

use crate::utils::theme::Theme;
use iocraft::Color;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskStatus {
    Pending,
    #[default]
    Running,
    Completed,
    Failed,
    Killed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TaskStatusOptions {
    pub is_idle: bool,
    pub awaiting_approval: bool,
    pub has_error: bool,
    pub shutdown_requested: bool,
}

pub fn is_terminal_status(status: TaskStatus) -> bool {
    matches!(
        status,
        TaskStatus::Completed | TaskStatus::Failed | TaskStatus::Killed
    )
}

pub fn get_task_status_icon(status: TaskStatus, options: TaskStatusOptions) -> &'static str {
    let figures = crate::constants::figures::get();
    if options.has_error {
        figures.cross
    } else if options.awaiting_approval {
        figures.question_mark_prefix
    } else if options.shutdown_requested {
        figures.warning
    } else {
        match status {
            TaskStatus::Running if options.is_idle => figures.ellipsis,
            TaskStatus::Running => figures.play,
            TaskStatus::Completed => figures.tick,
            TaskStatus::Failed | TaskStatus::Killed => figures.cross,
            TaskStatus::Pending => figures.bullet,
        }
    }
}

pub fn get_task_status_color(
    theme: &Theme,
    status: TaskStatus,
    options: TaskStatusOptions,
) -> Color {
    if options.has_error || status == TaskStatus::Failed {
        theme.error
    } else if options.awaiting_approval
        || options.shutdown_requested
        || status == TaskStatus::Killed
    {
        theme.warning
    } else if options.is_idle || matches!(status, TaskStatus::Pending | TaskStatus::Running) {
        theme.background
    } else {
        theme.success
    }
}

/// Maps to: CC `components/tasks/taskStatusUtils.tsx:79-91`
/// `describeTeammateActivity` — the summary comes from `summarizeRecentActivities`
/// (`utils/collapseReadSearch.ts`), imported at `:11`.
pub fn describe_teammate_activity(
    task: &crate::tasks::in_process_teammate_task::InProcessTeammateTaskState,
) -> String {
    if task.shutdown_requested {
        return "stopping".to_string();
    }
    if task.awaiting_plan_approval {
        return "awaiting approval".to_string();
    }
    if task.is_idle {
        return "idle".to_string();
    }
    let progress = task.progress.as_ref();
    progress
        .and_then(|progress| {
            crate::utils::collapse_read_search::summarize_recent_activities(
                &progress.recent_activities,
            )
        })
        .or_else(|| {
            progress
                .and_then(|progress| progress.last_activity.as_ref())
                .and_then(|activity| activity.activity_description.clone())
        })
        .unwrap_or_else(|| "working".to_string())
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FooterTaskProjection {
    pub is_background: bool,
    pub is_panel_agent: bool,
    pub is_in_process_teammate: bool,
}

/// A task as `shouldHideTasksFooter` reads it. Panel agents count only in
/// ant builds, where CC's `"external" === 'ant'` gate holds.
pub fn footer_task_projection(task: &crate::tasks::types::TaskState) -> FooterTaskProjection {
    FooterTaskProjection {
        is_background: crate::tasks::types::is_background_task(task),
        is_panel_agent: crate::utils::build_profile::build_audience().is_internal()
            && crate::tasks::local_agent_task::is_panel_agent_task(task),
        is_in_process_teammate:
            crate::tasks::in_process_teammate_task::is_in_process_teammate_task(task).is_some(),
    }
}

pub fn should_hide_tasks_footer(tasks: &[FooterTaskProjection], show_spinner_tree: bool) -> bool {
    if !show_spinner_tree {
        return false;
    }
    let visible = tasks
        .iter()
        .filter(|task| task.is_background && !task.is_panel_agent)
        .collect::<Vec<_>>();
    !visible.is_empty() && visible.iter().all(|task| task.is_in_process_teammate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_icon_and_color_precedence_match_official() {
        let theme = *crate::utils::theme::current();
        assert!(is_terminal_status(TaskStatus::Killed));
        assert!(!is_terminal_status(TaskStatus::Pending));
        assert_eq!(
            get_task_status_icon(
                TaskStatus::Running,
                TaskStatusOptions {
                    awaiting_approval: true,
                    ..Default::default()
                }
            ),
            crate::constants::figures::get().question_mark_prefix
        );
        assert_eq!(
            get_task_status_color(&theme, TaskStatus::Completed, TaskStatusOptions::default()),
            theme.success
        );
        assert_eq!(
            get_task_status_color(
                &theme,
                TaskStatus::Completed,
                TaskStatusOptions {
                    has_error: true,
                    ..Default::default()
                }
            ),
            theme.error
        );
    }

    #[test]
    fn teammate_activity_fallback_order_matches_official() {
        use crate::tasks::local_agent_task::{AgentProgress, ToolActivity};
        let base = crate::tasks::in_process_teammate_task::in_process_teammate_task_state_for_test(
            "t1", "alpha", "team",
        );
        let with = |edit: &dyn Fn(
            &mut crate::tasks::in_process_teammate_task::InProcessTeammateTaskState,
        )| {
            let mut task = base.clone();
            edit(&mut task);
            describe_teammate_activity(&task)
        };
        let activity = |description: &str, is_read: bool| ToolActivity {
            tool_name: "Read".to_string(),
            input: serde_json::json!({}),
            activity_description: Some(description.to_string()),
            is_search: false,
            is_read,
        };
        // CC `:82-84`: shutdown, then plan approval, then idle win in turn.
        assert_eq!(
            with(&|task| {
                task.shutdown_requested = true;
                task.awaiting_plan_approval = true;
                task.is_idle = true;
            }),
            "stopping"
        );
        assert_eq!(
            with(&|task| {
                task.awaiting_plan_approval = true;
                task.is_idle = true;
            }),
            "awaiting approval"
        );
        assert_eq!(with(&|task| task.is_idle = true), "idle");
        // CC `:85-90`: the recent-activity summary, then the last activity's
        // description, then 'working'.
        assert_eq!(with(&|_| {}), "working");
        assert_eq!(
            with(&|task| {
                task.progress = Some(AgentProgress {
                    last_activity: Some(activity("Editing a.rs", false)),
                    ..Default::default()
                })
            }),
            "Editing a.rs"
        );
        let recent = vec![
            activity("Reading a.rs", true),
            activity("Reading b.rs", true),
        ];
        let summarized = with(&|task| {
            task.progress = Some(AgentProgress {
                last_activity: Some(activity("Editing a.rs", false)),
                recent_activities: recent.clone(),
                ..Default::default()
            })
        });
        assert_eq!(
            Some(summarized),
            crate::utils::collapse_read_search::summarize_recent_activities(&recent)
        );
    }

    #[test]
    fn footer_hides_only_non_empty_all_teammate_set_in_spinner_mode() {
        let teammate = FooterTaskProjection {
            is_background: true,
            is_in_process_teammate: true,
            ..Default::default()
        };
        assert!(should_hide_tasks_footer(&[teammate.clone()], true));
        assert!(!should_hide_tasks_footer(&[teammate], false));
        assert!(!should_hide_tasks_footer(&[], true));
        assert!(!should_hide_tasks_footer(
            &[FooterTaskProjection {
                is_background: true,
                ..Default::default()
            }],
            true
        ));
    }
}
