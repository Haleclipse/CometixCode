//! Maps to: CC `components/tasks/BackgroundTask.tsx:1-146`.

use super::remote_session_progress::{RemoteSessionProgress, RemoteSessionProgressData};
use super::shell_progress::{shell_progress_segment, task_status_text_segment};
use super::task_status_utils::TaskStatus;
use crate::utils::theme::Theme;
use crate::utils::truncate::truncate;
use iocraft::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackgroundTaskData {
    LocalBash {
        command: String,
        monitor_description: Option<String>,
        status: TaskStatus,
    },
    RemoteAgent {
        title: String,
        progress: RemoteSessionProgressData,
    },
    LocalAgent {
        description: String,
        status: TaskStatus,
        notified: bool,
    },
    InProcessTeammate {
        agent_name: String,
        /// CC `task.identity.color`, resolved by `toInkColor` at render.
        color: Option<String>,
        /// CC `describeTeammateActivity(task)`.
        activity: String,
    },
    LocalWorkflow {
        name: String,
        agent_count: usize,
        status: TaskStatus,
        notified: bool,
    },
    MonitorMcp {
        description: String,
        status: TaskStatus,
        notified: bool,
    },
    Dream {
        description: String,
        phase: String,
        files_touched: usize,
        sessions_reviewing: usize,
        status: TaskStatus,
        notified: bool,
    },
}

/// CC `plural(n, word)` for the nouns this row uses.
fn plural(count: usize, word: &str) -> String {
    if count == 1 {
        word.to_string()
    } else {
        format!("{word}s")
    }
}

/// CC `label={task.status === 'completed' ? 'done' : undefined}` with
/// `suffix={task.status === 'completed' && !task.notified ? ', unread' : undefined}`.
fn done_unread_status(theme: &Theme, status: TaskStatus, notified: bool) -> StyledSegment {
    let completed = status == TaskStatus::Completed;
    task_status_text_segment(
        theme,
        status,
        completed.then(|| "done".to_string()),
        (completed && !notified).then(|| ", unread".to_string()),
    )
}

/// Internal representation adapter for the `Explicit structured Ink text-flow
/// carrier` L1 mapping of CC `BackgroundTask.tsx:23-144`: each case renders one
/// `<Text>` whose nested `<Text>`s inherit any color the caller's own `<Text>`
/// gives them (`BackgroundTasksDialog.tsx:946`) — except those with a color of
/// their own, which includes every `dimColor` one: `ThemedText` resolves it to
/// the `inactive` foreground (`design-system/ThemedText.tsx:108-113`). `None`
/// for a remote agent, whose `RemoteSessionProgress` animates and so stays a
/// component.
pub(crate) fn background_task_segments(
    task: &BackgroundTaskData,
    max_activity_width: Option<usize>,
    theme: &Theme,
) -> Option<Vec<StyledSegment>> {
    let activity_limit = max_activity_width.unwrap_or(40);
    let segments = match task {
        BackgroundTaskData::LocalBash {
            command,
            monitor_description,
            status,
        } => vec![
            StyledSegment::new(format!(
                "{} ",
                truncate(
                    monitor_description.as_deref().unwrap_or(command),
                    activity_limit,
                    true
                )
            )),
            shell_progress_segment(theme, *status),
        ],
        BackgroundTaskData::RemoteAgent { .. } => return None,
        BackgroundTaskData::LocalAgent {
            description,
            status,
            notified,
        } => vec![
            StyledSegment::new(format!("{} ", truncate(description, activity_limit, true))),
            done_unread_status(theme, *status, *notified),
        ],
        BackgroundTaskData::InProcessTeammate {
            agent_name,
            color,
            activity,
        } => {
            let mut name = StyledSegment::new(format!("@{agent_name}"));
            name.styles.color = Some(crate::utils::iocraft_color::to_iocraft_color(
                color.as_deref(),
                *theme,
            ));
            let mut activity =
                StyledSegment::new(format!(": {}", truncate(activity, activity_limit, true)));
            activity.styles.color = Some(theme.inactive);
            vec![name, activity]
        }
        BackgroundTaskData::LocalWorkflow {
            name,
            agent_count,
            status,
            notified,
        } => {
            let label = match status {
                TaskStatus::Running => {
                    Some(format!("{agent_count} {}", plural(*agent_count, "agent")))
                }
                TaskStatus::Completed => Some("done".to_string()),
                _ => None,
            };
            vec![
                StyledSegment::new(format!("{} ", truncate(name, activity_limit, true))),
                task_status_text_segment(
                    theme,
                    *status,
                    label,
                    (*status == TaskStatus::Completed && !*notified)
                        .then(|| ", unread".to_string()),
                ),
            ]
        }
        BackgroundTaskData::MonitorMcp {
            description,
            status,
            notified,
        } => vec![
            StyledSegment::new(format!("{} ", truncate(description, activity_limit, true))),
            done_unread_status(theme, *status, *notified),
        ],
        BackgroundTaskData::Dream {
            description,
            phase,
            files_touched,
            sessions_reviewing,
            status,
            notified,
        } => {
            let detail = if phase == "updating" && *files_touched > 0 {
                format!("{files_touched} {}", plural(*files_touched, "file"))
            } else {
                format!(
                    "{sessions_reviewing} {}",
                    plural(*sessions_reviewing, "session")
                )
            };
            let mut phase_detail = StyledSegment::new(format!("· {phase} · {detail}"));
            phase_detail.styles.color = Some(theme.inactive);
            vec![
                StyledSegment::new(format!("{description} ")),
                phase_detail,
                StyledSegment::new(" "),
                done_unread_status(theme, *status, *notified),
            ]
        }
    };
    Some(segments)
}

#[derive(Default, Props)]
pub struct BackgroundTaskProps {
    pub task: Option<BackgroundTaskData>,
    pub max_activity_width: Option<usize>,
}

#[component]
pub fn BackgroundTask(props: &BackgroundTaskProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let Some(task) = props.task.as_ref() else {
        return element! { Fragment }.into_any();
    };
    let theme = hooks.use_context::<Theme>();
    if let Some(segments) = background_task_segments(task, props.max_activity_width, &theme) {
        return element! { Text(segments: Some(segments)) }.into_any();
    }
    let limit = props.max_activity_width.unwrap_or(40);
    match task {
        BackgroundTaskData::RemoteAgent { progress, .. } if progress.is_remote_review => {
            element! { RemoteSessionProgress(session: Some(progress.clone())) }.into_any()
        }
        BackgroundTaskData::RemoteAgent { title, progress } => {
            let running = matches!(progress.status, TaskStatus::Running | TaskStatus::Pending);
            element! { View(flex_direction: FlexDirection::Row) {
                Text(content: format!("{} ", if running { crate::constants::figures::DIAMOND_OPEN } else { crate::constants::figures::DIAMOND_FILLED }), color: theme.inactive)
                Text(content: truncate(title, limit, true))
                Text(content: " · ".to_string(), color: theme.inactive)
                RemoteSessionProgress(session: Some(progress.clone()))
            }}.into_any()
        }
        _ => element! { Fragment }.into_any(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_agent_and_dream_rows_preserve_done_unread_and_plural_details() {
        let theme = *crate::utils::theme::current();
        let local = element! { ContextProvider(value: Context::owned(theme)) { BackgroundTask(task: Some(BackgroundTaskData::LocalAgent { description: "review code".to_string(), status: TaskStatus::Completed, notified: false })) } }.render(Some(80)).to_string();
        assert!(local.contains("review code (done, unread)"));
        let dream = element! { ContextProvider(value: Context::owned(theme)) { BackgroundTask(task: Some(BackgroundTaskData::Dream { description: "Dream".to_string(), phase: "updating".to_string(), files_touched: 2, sessions_reviewing: 5, status: TaskStatus::Running, notified: true })) } }.render(Some(80)).to_string();
        assert!(dream.contains("Dream · updating · 2 files (running)"));
    }

    /// CC `BackgroundTask.tsx:70-79`: the name in the teammate's color, the
    /// activity after it in `dimColor`, which `ThemedText` makes `inactive`.
    #[test]
    fn teammate_row_colors_the_name_and_dims_the_activity_like_official() {
        let theme = *crate::utils::theme::current();
        let canvas = element! { ContextProvider(value: Context::owned(theme)) { BackgroundTask(
            task: Some(BackgroundTaskData::InProcessTeammate {
                agent_name: "alpha".to_string(),
                color: Some("blue".to_string()),
                activity: "Reading a.rs".to_string(),
            }),
        ) } }
        .render(Some(80));
        assert_eq!(canvas.to_string().trim_end(), "@alpha: Reading a.rs");
        assert_eq!(
            canvas.resolved_text_style(0, 0).unwrap().color,
            Some(theme.agent_blue)
        );
        let activity = canvas.resolved_text_style(8, 0).unwrap();
        assert_eq!(activity.color, Some(theme.inactive));
        assert!(!activity.dim);
    }
}
