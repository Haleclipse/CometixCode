//! Maps to: CC `components/messages/ShutdownMessage.tsx`.

use crate::utils::teammate_mailbox::{
    is_shutdown_approved, is_shutdown_rejected, is_shutdown_request,
};
use crate::utils::theme::Theme;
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
pub struct ShutdownRequestDisplayProps {
    /// A message `is_shutdown_request` accepted.
    pub request: Value,
}

/// Maps to: CC `ShutdownMessage.tsx:18-43` `ShutdownRequestDisplay`.
#[component]
pub fn ShutdownRequestDisplay(
    props: &ShutdownRequestDisplayProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    // `request.reason &&`.
    let reason = field(&props.request, "reason").to_string();
    element! {
        View(flex_direction: FlexDirection::Column, margin_top: 1u32, margin_bottom: 1u32) {
            View(
                border_style: BorderStyle::Round,
                border_color: theme.warning,
                flex_direction: FlexDirection::Column,
                padding: 1u32,
            ) {
                View(margin_bottom: 1u32) {
                    Text(
                        content: format!("Shutdown request from {}", field(&props.request, "from")),
                        color: theme.warning,
                        weight: Weight::Bold,
                    )
                }
                #((!reason.is_empty()).then(|| element! {
                    View {
                        Text(content: format!("Reason: {reason}"))
                    }
                }))
            }
        }
    }
}

#[derive(Default, Props)]
pub struct ShutdownRejectedDisplayProps {
    /// A message `is_shutdown_rejected` accepted.
    pub response: Value,
}

/// Maps to: CC `ShutdownMessage.tsx:52-86` `ShutdownRejectedDisplay`.
#[component]
pub fn ShutdownRejectedDisplay(
    props: &ShutdownRejectedDisplayProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    element! {
        View(flex_direction: FlexDirection::Column, margin_top: 1u32, margin_bottom: 1u32) {
            View(
                border_style: BorderStyle::Round,
                border_color: theme.subtle,
                flex_direction: FlexDirection::Column,
                padding: 1u32,
            ) {
                Text(
                    content: format!("Shutdown rejected by {}", field(&props.response, "from")),
                    color: theme.subtle,
                    weight: Weight::Bold,
                )
                View(
                    margin_top: 1u32,
                    border_style: BorderStyle::Dashed,
                    border_color: theme.subtle,
                    border_left: false,
                    border_right: false,
                    padding_left: 1u32,
                    padding_right: 1u32,
                ) {
                    Text(content: format!("Reason: {}", field(&props.response, "reason")))
                }
                View(margin_top: 1u32) {
                    Text(
                        content: "Teammate is continuing to work. You may request shutdown again later.".to_string(),
                        color: theme.inactive,
                    )
                }
            }
        }
    }
}

/// Maps to: CC `ShutdownMessage.tsx:92-111` `tryRenderShutdownMessage` — an
/// approval is the caller's to handle, so it renders nothing here.
pub fn try_render_shutdown_message(content: &str) -> Option<AnyElement<'static>> {
    if let Some(request) = is_shutdown_request(content) {
        return Some(element! { ShutdownRequestDisplay(request: request) }.into_any());
    }
    if is_shutdown_approved(content).is_some() {
        return None;
    }
    let rejected = is_shutdown_rejected(content)?;
    Some(element! { ShutdownRejectedDisplay(response: rejected) }.into_any())
}

/// Maps to: CC `ShutdownMessage.tsx:118-135` `getShutdownMessageSummary`.
pub fn get_shutdown_message_summary(content: &str) -> Option<String> {
    if let Some(request) = is_shutdown_request(content) {
        // `${request.reason ? ` ${request.reason}` : ''}`.
        let reason = match field(&request, "reason") {
            "" => String::new(),
            reason => format!(" {reason}"),
        };
        return Some(format!(
            "[Shutdown Request from {}]{reason}",
            field(&request, "from")
        ));
    }
    if let Some(approved) = is_shutdown_approved(content) {
        return Some(format!(
            "[Shutdown Approved] {} is now exiting",
            field(&approved, "from")
        ));
    }
    let rejected = is_shutdown_rejected(content)?;
    Some(format!(
        "[Shutdown Rejected] {}: {}",
        field(&rejected, "from"),
        field(&rejected, "reason")
    ))
}
