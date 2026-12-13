//! Maps to: CC `components/messages/HookProgressMessage.tsx`.
//!
//! Official hook-progress rows are intentionally narrow: PreToolUse/PostToolUse
//! progress is hidden in live rows and summarized only in transcript mode, while
//! other unresolved hook events show a `Running … hook…` response row. Cometix
//! keeps this as display-only chrome; no hooks are executed here.

use crate::components::message_response::MessageResponse;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct HookProgressMessageProps {
    pub hook: String,
    pub status: String,
    pub add_margin: bool,
    pub is_transcript_mode: bool,
}

#[component]
pub fn HookProgressMessage(
    props: &HookProgressMessageProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let Some(content) =
        hook_progress_message_text(&props.hook, &props.status, props.is_transcript_mode)
    else {
        return element! { View(width: 0u32, height: 0u32) }.into_any();
    };

    element! {
        View(margin_top: if props.add_margin { 1u32 } else { 0u32 }) {
            MessageResponse(content: content, color: Some(theme.inactive))
        }
    }
    .into_any()
}

fn hook_progress_message_text(
    hook_event: &str,
    status: &str,
    is_transcript_mode: bool,
) -> Option<String> {
    let in_progress_count = hook_progress_count(status);
    if in_progress_count == 0 {
        return None;
    }

    if matches!(hook_event, "PreToolUse" | "PostToolUse") {
        if !is_transcript_mode {
            return None;
        }
        let noun = if in_progress_count == 1 {
            "hook"
        } else {
            "hooks"
        };
        return Some(format!("{in_progress_count} {hook_event} {noun} ran"));
    }

    if hook_progress_status_is_resolved(status) {
        return None;
    }

    let noun = if in_progress_count == 1 {
        "hook…"
    } else {
        "hooks…"
    };
    Some(format!("Running {hook_event} {noun}"))
}

fn hook_progress_count(status: &str) -> usize {
    status
        .split_whitespace()
        .next()
        .and_then(|token| token.parse::<usize>().ok())
        .unwrap_or(1)
}

fn hook_progress_status_is_resolved(status: &str) -> bool {
    let status = status.to_ascii_lowercase();
    status.contains("resolved")
        || status.contains("complete")
        || status.contains("completed")
        || status.contains("ran")
}
