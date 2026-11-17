//! Maps to: CC `components/tasks/ShellProgress.tsx:1-58`.

use super::task_status_utils::TaskStatus;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct TaskStatusTextProps {
    pub status: TaskStatus,
    pub label: Option<String>,
    pub suffix: Option<String>,
}

/// Internal representation adapter for the `Explicit structured Ink text-flow
/// carrier` L1 mapping of CC `ShellProgress.tsx#TaskStatusText:14-32`, for a
/// caller that nests it in its own text (`BackgroundTask.tsx`).
///
/// CC renders `<Text color={color} dimColor>` with a success/error/warning
/// color for terminal statuses, but its `Text` is `ThemedText`, which resolves
/// `dimColor` to the `inactive` foreground before `color`
/// (`design-system/ThemedText.tsx:108-113`): the label is always `inactive`,
/// and so never takes a selected row's color either.
pub(crate) fn task_status_text_segment(
    theme: &Theme,
    status: TaskStatus,
    label: Option<String>,
    suffix: Option<String>,
) -> StyledSegment {
    let label = label.unwrap_or_else(|| {
        match status {
            TaskStatus::Pending => "pending",
            TaskStatus::Running => "running",
            TaskStatus::Completed => "completed",
            TaskStatus::Failed => "failed",
            TaskStatus::Killed => "killed",
        }
        .to_string()
    });
    let mut segment = StyledSegment::new(format!("({label}{})", suffix.unwrap_or_default()));
    segment.styles.color = Some(theme.inactive);
    segment
}

#[component]
pub fn TaskStatusText(props: &TaskStatusTextProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    element! {
        Text(
            segments: Some(vec![task_status_text_segment(
                &theme,
                props.status,
                props.label.clone(),
                props.suffix.clone(),
            )]),
            wrap: TextWrap::NoWrap,
        )
    }
}

#[derive(Default, Props)]
pub struct ShellProgressProps {
    pub status: TaskStatus,
}

/// Maps to: CC `ShellProgress.tsx#ShellProgress:34-52` — the status label it
/// hands `TaskStatusText`, as a segment for a caller's text flow.
pub(crate) fn shell_progress_segment(theme: &Theme, status: TaskStatus) -> StyledSegment {
    let (status, label) = match status {
        TaskStatus::Completed => (TaskStatus::Completed, Some("done".to_string())),
        TaskStatus::Failed => (TaskStatus::Failed, Some("error".to_string())),
        TaskStatus::Killed => (TaskStatus::Killed, Some("stopped".to_string())),
        TaskStatus::Running | TaskStatus::Pending => (TaskStatus::Running, None),
    };
    task_status_text_segment(theme, status, label, None)
}

#[component]
pub fn ShellProgress(props: &ShellProgressProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    element! {
        Text(
            segments: Some(vec![shell_progress_segment(&theme, props.status)]),
            wrap: TextWrap::NoWrap,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CC `ShellProgress.tsx:34-52` labels; `ThemedText`'s `dimColor` wins
    /// over the status color, so every label is `inactive` and not SGR dim.
    #[test]
    fn shell_status_labels_colors_and_suffixes_match_official() {
        let theme = *crate::utils::theme::current();
        for (status, expected) in [
            (TaskStatus::Completed, "(done)"),
            (TaskStatus::Failed, "(error)"),
            (TaskStatus::Killed, "(stopped)"),
            (TaskStatus::Pending, "(running)"),
        ] {
            let canvas = element! {
                ContextProvider(value: Context::owned(theme)) {
                    ShellProgress(status: status)
                }
            }
            .render(Some(30));
            assert_eq!(canvas.to_string().trim_end(), expected);
            let style = canvas.resolved_text_style(0, 0).unwrap();
            assert_eq!(style.color, Some(theme.inactive));
            assert!(!style.dim);
        }

        let suffix = element! {
            ContextProvider(value: Context::owned(theme)) {
                TaskStatusText(
                    status: TaskStatus::Completed,
                    label: Some("done".to_string()),
                    suffix: Some(", unread".to_string()),
                )
            }
        }
        .render(Some(30))
        .to_string();
        assert_eq!(suffix.trim_end(), "(done, unread)");
    }
}
