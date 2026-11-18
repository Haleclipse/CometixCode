//! Maps to: CC `components/messages/PlanApprovalMessage.tsx`.

use crate::components::markdown::Markdown;
use crate::utils::theme::Theme;
use crate::utils::teammate_mailbox::{
    is_idle_notification, is_plan_approval_request, is_plan_approval_response,
};
use iocraft::prelude::*;
use serde_json::Value;

/// A string field of a parsed mailbox message, or empty.
fn field<'a>(message: &'a Value, name: &str) -> &'a str {
    message
        .get(name)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

#[derive(Default, Props)]
pub struct PlanApprovalRequestDisplayProps {
    /// A message `is_plan_approval_request` accepted.
    pub request: Value,
}

/// Maps to: CC `PlanApprovalMessage.tsx:24-55` `PlanApprovalRequestDisplay` —
/// the plan in a planMode-colored box with the file it is in.
#[component]
pub fn PlanApprovalRequestDisplay(
    props: &PlanApprovalRequestDisplayProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let request = &props.request;
    element! {
        View(flex_direction: FlexDirection::Column, margin_top: 1u32, margin_bottom: 1u32) {
            View(
                border_style: BorderStyle::Round,
                border_color: theme.plan_mode,
                flex_direction: FlexDirection::Column,
                padding_left: 1u32,
                padding_right: 1u32,
            ) {
                View(margin_bottom: 1u32) {
                    Text(
                        content: format!("Plan Approval Request from {}", field(request, "from")),
                        color: theme.plan_mode,
                        weight: Weight::Bold,
                    )
                }
                View(
                    border_style: BorderStyle::Dashed,
                    border_color: theme.subtle,
                    border_left: false,
                    border_right: false,
                    flex_direction: FlexDirection::Column,
                    padding_left: 1u32,
                    padding_right: 1u32,
                    margin_bottom: 1u32,
                ) {
                    Markdown(content: field(request, "planContent").to_string())
                }
                Text(
                    content: format!("Plan file: {}", field(request, "planFilePath")),
                    color: theme.inactive,
                )
            }
        }
    }
}

#[derive(Default, Props)]
pub struct PlanApprovalResponseDisplayProps {
    /// A message `is_plan_approval_response` accepted.
    pub response: Value,
    pub sender_name: String,
}

/// Maps to: CC `PlanApprovalMessage.tsx:65-130` `PlanApprovalResponseDisplay`
/// — a success box for an approval, an error box with the feedback for a
/// rejection.
#[component]
pub fn PlanApprovalResponseDisplay(
    props: &PlanApprovalResponseDisplayProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let approved = props
        .response
        .get("approved")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if approved {
        return element! {
            View(flex_direction: FlexDirection::Column, margin_top: 1u32, margin_bottom: 1u32) {
                View(
                    border_style: BorderStyle::Round,
                    border_color: theme.success,
                    flex_direction: FlexDirection::Column,
                    padding: 1u32,
                ) {
                    View {
                        Text(
                            content: format!("✓ Plan Approved by {}", props.sender_name),
                            color: theme.success,
                            weight: Weight::Bold,
                        )
                    }
                    View(margin_top: 1u32) {
                        Text(content: "You can now proceed with implementation. Your plan mode restrictions have been lifted.".to_string())
                    }
                }
            }
        }
        .into_any();
    }
    // `response.feedback &&`: an empty feedback shows no box.
    let feedback = field(&props.response, "feedback").to_string();
    element! {
        View(flex_direction: FlexDirection::Column, margin_top: 1u32, margin_bottom: 1u32) {
            View(
                border_style: BorderStyle::Round,
                border_color: theme.error,
                flex_direction: FlexDirection::Column,
                padding: 1u32,
            ) {
                View {
                    Text(
                        content: format!("✗ Plan Rejected by {}", props.sender_name),
                        color: theme.error,
                        weight: Weight::Bold,
                    )
                }
                #((!feedback.is_empty()).then(|| element! {
                    View(
                        margin_top: 1u32,
                        border_style: BorderStyle::Dashed,
                        border_color: theme.subtle,
                        border_left: false,
                        border_right: false,
                        padding_left: 1u32,
                        padding_right: 1u32,
                    ) {
                        Text(content: format!("Feedback: {feedback}"))
                    }
                }))
                View(margin_top: 1u32) {
                    Text(
                        content: "Please revise your plan based on the feedback and call ExitPlanMode again.".to_string(),
                        color: theme.inactive,
                    )
                }
            }
        }
    }
    .into_any()
}

/// Maps to: CC `PlanApprovalMessage.tsx:136-155` `tryRenderPlanApprovalMessage`.
pub fn try_render_plan_approval_message(
    content: &str,
    sender_name: &str,
) -> Option<AnyElement<'static>> {
    if let Some(request) = is_plan_approval_request(content) {
        return Some(element! { PlanApprovalRequestDisplay(request: request) }.into_any());
    }
    if let Some(response) = is_plan_approval_response(content) {
        return Some(
            element! {
                PlanApprovalResponseDisplay(response: response, sender_name: sender_name.to_string())
            }
            .into_any(),
        );
    }
    None
}

/// Maps to: CC `PlanApprovalMessage.tsx:163-179` `getPlanApprovalSummary`.
fn get_plan_approval_summary(content: &str) -> Option<String> {
    if let Some(request) = is_plan_approval_request(content) {
        return Some(format!(
            "[Plan Approval Request from {}]",
            field(&request, "from")
        ));
    }
    let response = is_plan_approval_response(content)?;
    if response.get("approved").and_then(Value::as_bool) == Some(true) {
        return Some("[Plan Approved] You can now proceed with implementation".to_string());
    }
    // `response.feedback || 'Please revise your plan'`.
    let feedback = field(&response, "feedback");
    Some(format!(
        "[Plan Rejected] {}",
        if feedback.is_empty() {
            "Please revise your plan"
        } else {
            feedback
        }
    ))
}

/// Maps to: CC `PlanApprovalMessage.tsx:184-194` `getIdleNotificationSummary`.
fn get_idle_notification_summary(message: &Value) -> String {
    // `isIdleNotification` checks only `type`: JS truthiness and template
    // interpolation of whatever the fields hold.
    let mut parts = vec!["Agent idle".to_string()];
    if super::is_truthy(message.get("completedTaskId")) {
        // `msg.completedStatus || 'completed'`.
        let status = if super::is_truthy(message.get("completedStatus")) {
            super::template_text(message.get("completedStatus"))
        } else {
            "completed".to_string()
        };
        parts.push(format!(
            "Task {} {status}",
            super::template_text(message.get("completedTaskId"))
        ));
    }
    if super::is_truthy(message.get("summary")) {
        parts.push(format!(
            "Last DM: {}",
            super::template_text(message.get("summary"))
        ));
    }
    parts.join(" · ")
}

/// Maps to: CC `PlanApprovalMessage.tsx:201-233` `formatTeammateMessageContent`
/// — a structured message's summary line, else the content itself.
pub fn format_teammate_message_content(content: &str) -> String {
    if let Some(summary) = get_plan_approval_summary(content) {
        return summary;
    }
    if let Some(summary) =
        crate::components::messages::shutdown_message::get_shutdown_message_summary(content)
    {
        return summary;
    }
    if let Some(idle) = is_idle_notification(content) {
        return get_idle_notification_summary(&idle);
    }
    if let Some(summary) =
        crate::components::messages::task_assignment_message::get_task_assignment_summary(content)
    {
        return summary;
    }
    // `parsed?.type === 'teammate_terminated' && parsed.message`.
    if let Ok(parsed) = crate::utils::json::parse_json_value(content) {
        if parsed.get("type").and_then(Value::as_str) == Some("teammate_terminated")
            && super::is_truthy(parsed.get("message"))
        {
            return super::template_text(parsed.get("message"));
        }
    }
    content.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_teammate_message_content_summarizes_structured_messages_like_official() {
        // CC PlanApprovalMessage.tsx:162-233 with ShutdownMessage.tsx:118-135
        // and TaskAssignmentMessage.tsx:59-65.
        let format = |value: Value| format_teammate_message_content(&value.to_string());
        assert_eq!(
            format(serde_json::json!({
                "type": "plan_approval_request", "from": "worker", "timestamp": "t",
                "planFilePath": "/p", "planContent": "c", "requestId": "r",
            })),
            "[Plan Approval Request from worker]"
        );
        assert_eq!(
            format(serde_json::json!({
                "type": "plan_approval_response", "requestId": "r", "approved": false,
                "feedback": "", "timestamp": "t",
            })),
            "[Plan Rejected] Please revise your plan"
        );
        assert_eq!(
            format(serde_json::json!({
                "type": "shutdown_approved", "requestId": "r", "from": "worker", "timestamp": "t",
            })),
            "[Shutdown Approved] worker is now exiting"
        );
        assert_eq!(
            format(serde_json::json!({
                "type": "idle_notification", "from": "worker", "completedTaskId": "3",
                "summary": "sent notes",
            })),
            "Agent idle · Task 3 completed · Last DM: sent notes"
        );
        assert_eq!(
            format(
                serde_json::json!({"type": "task_assignment", "taskId": "7", "subject": "Review"})
            ),
            "[Task Assigned] #7 - Review"
        );
        assert_eq!(
            format(serde_json::json!({"type": "teammate_terminated", "message": "worker left"})),
            "worker left"
        );
        assert_eq!(format_teammate_message_content("plain"), "plain");
    }
}
