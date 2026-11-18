//! Maps to: CC `components/messages/UserTeammateMessage.tsx`.

use crate::components::message_response::MessageResponse;
use crate::components::messages::plan_approval_message::try_render_plan_approval_message;
use crate::components::messages::shutdown_message::try_render_shutdown_message;
use crate::components::messages::task_assignment_message::try_render_task_assignment_message;
use crate::constants::figures::figures;
use crate::constants::xml::TEAMMATE_MESSAGE_TAG;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedTeammateMessage {
    teammate_id: String,
    content: String,
    color: Option<String>,
    summary: Option<String>,
}

#[derive(Default, Props)]
pub struct UserTeammateMessageProps {
    /// Raw text block containing one or more `<teammate-message>` records, or a
    /// plain teammate message when rendered through the typed Rust enum.
    pub content: String,
    /// Fallback sender for typed Rust messages that are already split at the
    /// transcript boundary.
    pub sender: String,
    pub add_margin: bool,
    pub is_transcript_mode: bool,
}

/// Maps to: CC `UserTeammateMessage.tsx:66-167` `UserTeammateMessage` — each
/// message as the first renderer that takes it: plan approval, shutdown, task
/// assignment, a completed task, else the sender and summary.
#[component]
pub fn UserTeammateMessage(
    props: &UserTeammateMessageProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<Theme>();
    // `:71-84`: shutdown approvals and termination notices are dropped first,
    // so they leave no empty wrapper behind.
    let messages = parse_or_fallback_teammate_messages(&props.content, &props.sender)
        .into_iter()
        .filter(|message| {
            if crate::utils::teammate_mailbox::is_shutdown_approved(&message.content).is_some() {
                return false;
            }
            !matches!(
                parsed_type(&message.content).as_deref(),
                Some("teammate_terminated")
            )
        })
        .collect::<Vec<_>>();

    if messages.is_empty() {
        return element! { View }.into_any();
    }

    element! {
        View(
            flex_direction: FlexDirection::Column,
            margin_top: if props.add_margin { 1u32 } else { 0u32 },
            width: 100pct,
        ) {
            #(messages.into_iter().filter_map(|message| {
                let color = Some(crate::utils::iocraft_color::to_iocraft_color(
                    message.color.as_deref(),
                    theme,
                ));
                let display_name = display_name(&message.teammate_id);
                render_teammate_message(
                    display_name,
                    color,
                    message.content,
                    message.summary,
                    props.is_transcript_mode,
                    &theme,
                )
            }))
        }
    }
    .into_any()
}

/// One message of [`UserTeammateMessage`] (`:91-165`); `None` for an idle
/// notification, which renders nothing.
fn render_teammate_message(
    display_name: String,
    color: Option<Color>,
    content: String,
    summary: Option<String>,
    is_transcript_mode: bool,
    theme: &Theme,
) -> Option<AnyElement<'static>> {
    if let Some(element) = try_render_plan_approval_message(&content, &display_name) {
        return Some(element);
    }
    if let Some(element) = try_render_shutdown_message(&content) {
        return Some(element);
    }
    if let Some(element) = try_render_task_assignment_message(&content) {
        return Some(element);
    }
    let parsed = crate::utils::json::parse_json_value(&content).ok();
    match parsed
        .as_ref()
        .and_then(|value| value.get("type"))
        .and_then(serde_json::Value::as_str)
    {
        // `:124-127`: processed silently.
        Some("idle_notification") => None,
        // `:130-150`.
        Some("task_completed") => {
            let parsed = parsed.as_ref()?;
            // JSX children; `taskCompleted.taskSubject &&` is JS truthiness.
            let task_id = super::jsx_text(parsed.get("taskId"));
            let task_subject = super::is_truthy(parsed.get("taskSubject"))
                .then(|| super::jsx_text(parsed.get("taskSubject")));
            let mut segments = vec![StyledSegment::new(format!(" Completed task #{task_id}"))];
            if let Some(subject) = task_subject {
                let mut subject_segment = StyledSegment::new(format!(" ({subject})"));
                subject_segment.styles.color = Some(theme.inactive);
                segments.push(subject_segment);
            }
            // Only the text after the mark shrinks (PORTING `Ink row box
            // holding wrapping text`).
            Some(
                element! {
                    View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                        Text(content: format!("@{display_name}{}", figures().pointer), color: color)
                        MessageResponse {
                            View(flex_shrink: 0.0f32) {
                                Text(content: "✓".to_string(), color: theme.success)
                            }
                            Text(segments: segments)
                        }
                    }
                }
                .into_any(),
            )
        }
        _ => Some(
            element! {
                TeammateMessageContent(
                    display_name: display_name,
                    color: color,
                    content: content,
                    summary: summary,
                    is_transcript_mode: is_transcript_mode,
                )
            }
            .into_any(),
        ),
    }
}

#[derive(Default, Props)]
pub struct TeammateMessageContentProps {
    pub display_name: String,
    pub color: Option<Color>,
    pub content: String,
    pub summary: Option<String>,
    pub is_transcript_mode: bool,
}

/// Maps to: CC `UserTeammateMessage.tsx:181-203` `TeammateMessageContent` —
/// the sender and summary, with the content only in the transcript.
#[component]
pub fn TeammateMessageContent(
    props: &TeammateMessageContentProps,
) -> impl Into<AnyElement<'static>> {
    // `summary &&`: an empty summary shows nothing.
    let summary = props.summary.clone().filter(|summary| !summary.is_empty());
    element! {
        View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
            // The sender keeps its width and only the summary wraps
            // (PORTING `Ink row box holding wrapping text`).
            View {
                View(flex_shrink: 0.0f32) {
                    Text(content: format!("@{}{}", props.display_name, figures().pointer), color: props.color)
                }
                #(summary.map(|summary| element! {
                    Text(content: format!(" {summary}"))
                }))
            }
            #(props.is_transcript_mode.then(|| element! {
                View(padding_left: 2u32) {
                    Ansi(content: props.content.clone())
                }
            }))
        }
    }
}

/// The `type` of a JSON message (`jsonParse(...)?.type`).
fn parsed_type(content: &str) -> Option<String> {
    crate::utils::json::parse_json_value(content)
        .ok()?
        .get("type")?
        .as_str()
        .map(str::to_string)
}

fn parse_or_fallback_teammate_messages(
    text: &str,
    fallback_sender: &str,
) -> Vec<ParsedTeammateMessage> {
    let parsed = parse_teammate_messages(text);
    if !parsed.is_empty() || text.trim().is_empty() {
        return parsed;
    }

    vec![ParsedTeammateMessage {
        teammate_id: if fallback_sender.trim().is_empty() {
            "teammate".to_string()
        } else {
            fallback_sender.to_string()
        },
        content: text.trim().to_string(),
        color: None,
        summary: None,
    }]
}

fn parse_teammate_messages(text: &str) -> Vec<ParsedTeammateMessage> {
    let mut messages = Vec::new();
    let mut cursor = 0usize;
    let open_prefix = format!("<{TEAMMATE_MESSAGE_TAG}");
    let close_tag = format!("</{TEAMMATE_MESSAGE_TAG}>");

    while let Some(open_rel) = text[cursor..].find(&open_prefix) {
        let open_start = cursor + open_rel;
        let Some(open_end_rel) = text[open_start..].find('>') else {
            break;
        };
        let open_end = open_start + open_end_rel;
        let header = &text[open_start..=open_end];
        let content_start = open_end + 1;
        let Some(close_rel) = text[content_start..].find(&close_tag) else {
            break;
        };
        let content_end = content_start + close_rel;
        cursor = content_end + close_tag.len();

        let Some(teammate_id) = extract_attr(header, "teammate_id") else {
            continue;
        };
        let content = text[content_start..content_end].trim().to_string();
        if content.is_empty() {
            continue;
        }

        messages.push(ParsedTeammateMessage {
            teammate_id,
            color: extract_attr(header, "color"),
            summary: extract_attr(header, "summary"),
            content,
        });
    }

    messages
}

fn extract_attr(text: &str, attr: &str) -> Option<String> {
    let needle = format!("{attr}=\"");
    let start = text.find(&needle)? + needle.len();
    let end = text[start..].find('"')? + start;
    Some(text[start..end].to_string())
}

fn display_name(teammate_id: &str) -> String {
    if teammate_id == "leader" {
        "leader".to_string()
    } else {
        teammate_id.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render_message(content: String, is_transcript_mode: bool) -> String {
        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                UserTeammateMessage(
                    sender: "fallback".to_string(),
                    content: content,
                    is_transcript_mode: is_transcript_mode,
                )
            }
        }
        .render(None)
        .to_string()
    }

    #[test]
    fn parses_multiple_teammate_messages_with_attributes() {
        let messages = parse_teammate_messages(
            r#"<teammate-message teammate_id="alice" color="red" summary="Brief update">one</teammate-message>
<teammate-message teammate_id="leader">two</teammate-message>"#,
        );

        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].teammate_id, "alice");
        assert_eq!(messages[0].color.as_deref(), Some("red"));
        assert_eq!(messages[0].summary.as_deref(), Some("Brief update"));
        assert_eq!(messages[1].teammate_id, "leader");
        assert_eq!(messages[1].content, "two");
    }

    #[test]
    fn teammate_message_renders_multiple_headers_and_hides_content_until_transcript_mode() {
        let content = r#"<teammate-message teammate_id="alice" summary="Brief update">body one</teammate-message>
<teammate-message teammate_id="bob">body two</teammate-message>"#
            .to_string();

        let compact = render_message(content.clone(), false);
        assert!(compact.contains("@alice"));
        assert!(compact.contains("Brief update"));
        assert!(compact.contains("@bob"));
        assert!(!compact.contains("body one"));
        assert!(!compact.contains("body two"));

        let transcript = render_message(content, true);
        assert!(transcript.contains("body one"));
        assert!(transcript.contains("body two"));
    }

    #[test]
    fn teammate_message_filters_lifecycle_noise() {
        let content = r#"<teammate-message teammate_id="alice">{"type":"shutdown_approved","requestId":"r","from":"alice","timestamp":"now"}</teammate-message>
<teammate-message teammate_id="bob">{"type":"teammate_terminated","message":"done"}</teammate-message>
<teammate-message teammate_id="carol">{"type":"idle_notification"}</teammate-message>"#
            .to_string();

        let rendered = render_message(content, true);
        assert!(rendered.trim().is_empty());
    }

    #[test]
    fn teammate_message_renders_structured_task_completed() {
        let content = r#"<teammate-message teammate_id="worker">{"type":"task_completed","from":"worker","taskId":"42","taskSubject":"tests"}</teammate-message>"#
            .to_string();

        let rendered = render_message(content, false);
        assert!(rendered.contains("@worker"));
        assert!(
            rendered.contains("✓ Completed task #42 (tests)"),
            "{rendered}"
        );
    }

    #[test]
    fn teammate_message_renders_plan_shutdown_and_assignment_summaries() {
        let plan_request = render_message(
            r###"<teammate-message teammate_id="leader">{"type":"plan_approval_request","requestId":"r","from":"leader","planFilePath":"/tmp/plan.md","planContent":"## Implement\n\nDo it","timestamp":"now"}</teammate-message>"###.to_string(),
            false,
        );
        assert!(plan_request.contains("Plan Approval Request from leader"));
        assert!(plan_request.contains("Implement"));
        assert!(plan_request.contains("Plan file: /tmp/plan.md"));

        let plan = render_message(
            r#"<teammate-message teammate_id="leader">{"type":"plan_approval_response","requestId":"r","approved":false,"feedback":"revise","timestamp":"now"}</teammate-message>"#.to_string(),
            false,
        );
        assert!(plan.contains("Plan Rejected by leader"));
        assert!(plan.contains("Feedback: revise"));
        assert!(plan.contains("Please revise your plan"));

        let shutdown = render_message(
            r#"<teammate-message teammate_id="leader">{"type":"shutdown_request","requestId":"r","from":"leader","reason":"done","timestamp":"now"}</teammate-message>"#.to_string(),
            false,
        );
        assert!(shutdown.contains("Shutdown request from leader"));
        assert!(shutdown.contains("Reason: done"));

        let shutdown_rejected = render_message(
            r#"<teammate-message teammate_id="leader">{"type":"shutdown_rejected","requestId":"r","from":"leader","reason":"still busy","timestamp":"now"}</teammate-message>"#.to_string(),
            false,
        );
        assert!(shutdown_rejected.contains("Shutdown rejected by leader"));
        assert!(shutdown_rejected.contains("Teammate is continuing to work"));

        let task = render_message(
            r#"<teammate-message teammate_id="lead">{"type":"task_assignment","taskId":"7","subject":"Review","description":"Check diff","assignedBy":"lead","timestamp":"now"}</teammate-message>"#.to_string(),
            false,
        );
        assert!(task.contains("Task #7 assigned by lead"));
        assert!(task.contains("Review"));
        assert!(task.contains("Check diff"));
    }

    #[test]
    fn a_shutdown_request_missing_its_timestamp_is_plain_text() {
        // CC ShutdownRequestMessageSchema (teammateMailbox.ts:720-728): no
        // timestamp, no shutdown box — the message falls to
        // TeammateMessageContent.
        let rendered = render_message(
            r#"<teammate-message teammate_id="leader">{"type":"shutdown_request","requestId":"r","from":"leader"}</teammate-message>"#.to_string(),
            false,
        );
        assert!(!rendered.contains("Shutdown request from"), "{rendered}");
        assert!(rendered.contains("@leader"), "{rendered}");
    }
}
