//! Maps to: CC `components/messages/TaskAssignmentMessage.tsx`.

use super::{is_truthy, jsx_text, template_text};
use crate::utils::teammate_mailbox::is_task_assignment;
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use serde_json::Value;

#[derive(Default, Props)]
pub struct TaskAssignmentDisplayProps {
    /// A message `is_task_assignment` accepted.
    pub assignment: Value,
}

/// Maps to: CC `TaskAssignmentMessage.tsx:15-41` `TaskAssignmentDisplay` —
/// the task in a box of the team color.
#[component]
pub fn TaskAssignmentDisplay(
    props: &TaskAssignmentDisplayProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let assignment = &props.assignment;
    // `isTaskAssignment` checks only `type`, so the fields are JSX children
    // of any shape; `assignment.description &&` is JS truthiness.
    let description =
        is_truthy(assignment.get("description")).then(|| jsx_text(assignment.get("description")));
    element! {
        View(flex_direction: FlexDirection::Column, margin_top: 1u32, margin_bottom: 1u32) {
            View(
                border_style: BorderStyle::Round,
                border_color: theme.agent_cyan,
                flex_direction: FlexDirection::Column,
                padding: 1u32,
            ) {
                View(margin_bottom: 1u32) {
                    Text(
                        content: format!(
                            "Task #{} assigned by {}",
                            jsx_text(assignment.get("taskId")),
                            jsx_text(assignment.get("assignedBy"))
                        ),
                        color: theme.agent_cyan,
                        weight: Weight::Bold,
                    )
                }
                View {
                    Text(content: jsx_text(assignment.get("subject")), weight: Weight::Bold)
                }
                #(description.map(|description| element! {
                    View(margin_top: 1u32) {
                        Text(content: description, color: theme.inactive)
                    }
                }))
            }
        }
    }
}

/// Maps to: CC `TaskAssignmentMessage.tsx:46-54` `tryRenderTaskAssignmentMessage`.
pub fn try_render_task_assignment_message(content: &str) -> Option<AnyElement<'static>> {
    let assignment = is_task_assignment(content)?;
    Some(element! { TaskAssignmentDisplay(assignment: assignment) }.into_any())
}

/// Maps to: CC `TaskAssignmentMessage.tsx:59-65` `getTaskAssignmentSummary`.
pub fn get_task_assignment_summary(content: &str) -> Option<String> {
    let assignment = is_task_assignment(content)?;
    Some(format!(
        "[Task Assigned] #{} - {}",
        template_text(assignment.get("taskId")),
        template_text(assignment.get("subject"))
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(content: &str) -> Vec<String> {
        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                View(width: 60u32) {
                    #(try_render_task_assignment_message(content))
                }
            }
        }
        .render(Some(60))
        .to_string()
        .lines()
        .map(|line| line.trim_end().to_string())
        .collect()
    }

    #[test]
    fn task_assignment_fields_render_as_jsx_children_and_summaries_as_templates() {
        // CC TaskAssignmentMessage.tsx:15-41: `{assignment.assignedBy}` with
        // no value draws nothing; `getTaskAssignmentSummary` (`:59-65`) is a
        // template literal, which reads `undefined`.
        let content = serde_json::json!({"type": "task_assignment", "taskId": 7}).to_string();
        let lines = render(&content);
        // `marginY={1}` around a box with `paddingY={1}`.
        assert_eq!(lines[0], "");
        assert!(lines[1].starts_with('╭'), "{lines:#?}");
        assert_eq!(lines[2].trim_matches(|c| c == '│' || c == ' '), "");
        assert!(lines[3].contains("Task #7 assigned by"), "{lines:#?}");
        assert!(
            !lines.iter().any(|line| line.contains("undefined")),
            "{lines:#?}"
        );
        assert_eq!(lines.last().map(String::as_str), Some(""));
        assert_eq!(
            get_task_assignment_summary(&content).as_deref(),
            Some("[Task Assigned] #7 - undefined")
        );
    }
}
