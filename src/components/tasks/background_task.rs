//! Maps to: CC `components/tasks/BackgroundTask.tsx:1-146`.

use super::remote_session_progress::{
    RemoteSessionProgress, RemoteSessionProgressData, remote_session_progress_segments,
};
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
/// for a remote review, whose `RemoteSessionProgress` animates and so stays a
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
        // CC `:38-43`: the review line animates, so it stays a component.
        BackgroundTaskData::RemoteAgent { progress, .. } if progress.is_remote_review => {
            return None;
        }
        // CC `:45-53`; a non-review `RemoteSessionProgress` does not animate.
        BackgroundTaskData::RemoteAgent { title, progress } => {
            let running = matches!(progress.status, TaskStatus::Running | TaskStatus::Pending);
            let mut diamond = StyledSegment::new(format!(
                "{} ",
                if running {
                    crate::constants::figures::DIAMOND_OPEN
                } else {
                    crate::constants::figures::DIAMOND_FILLED
                }
            ));
            diamond.styles.color = Some(theme.inactive);
            let mut separator = StyledSegment::new(" · ");
            separator.styles.color = Some(theme.inactive);
            let mut segments = vec![
                diamond,
                StyledSegment::new(truncate(title, activity_limit, true)),
                separator,
            ];
            segments.extend(remote_session_progress_segments(progress, theme, 0));
            segments
        }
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
    match task {
        // CC `:38-43` `<Text><RemoteSessionProgress session={task} /></Text>`:
        // the component draws that one `<Text>` itself.
        BackgroundTaskData::RemoteAgent { progress, .. } => {
            element! { RemoteSessionProgress(session: Some(progress.clone())) }.into_any()
        }
        _ => element! { Fragment }.into_any(),
    }
}
