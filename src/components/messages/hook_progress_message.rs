//! Maps to: CC `components/messages/HookProgressMessage.tsx`.
//!
//! The counts come from the lookups (`utils/messages.ts:1204-1233`,
//! `:1296-1304`): `hook_progress` messages per tool use and event, against the
//! unique hook names of that event's hook attachments. PreToolUse/PostToolUse
//! progress is hidden in live rows and summarized only in transcript mode;
//! other unresolved events show a `Running … hook…` response row. The text
//! nodes ending in a space are `NoWrap`, as everywhere in the port: a wrapping
//! node's min-content drops a trailing space once the row shrinks.

use std::collections::HashMap;
use std::sync::Arc;

use crate::components::message_response::MessageResponse;
use crate::components::messages_list::MessageLookups;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct HookProgressMessageProps {
    pub hook_event: String,
    pub lookups: Option<Arc<MessageLookups>>,
    pub tool_use_id: String,
    /// CC `verbose`: in the props, never read (`HookProgressMessage.tsx:15-20`).
    pub verbose: bool,
    pub is_transcript_mode: bool,
}

/// Maps to: CC `HookProgressMessage.tsx:15-65`.
#[component]
pub fn HookProgressMessage(
    props: &HookProgressMessageProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let (in_progress_hook_count, resolved_hook_count) =
        props.lookups.as_deref().map_or((0, 0), |lookups| {
            (
                hook_count(
                    &lookups.in_progress_hook_counts,
                    &props.tool_use_id,
                    &props.hook_event,
                ),
                hook_count(
                    &lookups.resolved_hook_counts,
                    &props.tool_use_id,
                    &props.hook_event,
                ),
            )
        });
    if in_progress_hook_count == 0 {
        return element! { Fragment }.into_any();
    }

    if props.hook_event == "PreToolUse" || props.hook_event == "PostToolUse" {
        // In transcript mode, show a static summary since messages never re-render
        // (so a transient "Running..." would get stuck).
        if props.is_transcript_mode {
            let noun = if in_progress_hook_count == 1 {
                " hook"
            } else {
                " hooks"
            };
            return element! {
                MessageResponse {
                    View(flex_direction: FlexDirection::Row) {
                        Text(
                            content: format!("{in_progress_hook_count} "),
                            color: theme.inactive,
                            wrap: TextWrap::NoWrap,
                        )
                        Text(content: props.hook_event.clone(), color: theme.inactive, weight: Weight::Bold)
                        Text(content: format!("{noun} ran"), color: theme.inactive)
                    }
                }
            }
            .into_any();
        }
        // Outside transcript mode, hide — completion info is shown via
        // async_hook_response attachments instead.
        return element! { Fragment }.into_any();
    }

    if resolved_hook_count == in_progress_hook_count {
        return element! { Fragment }.into_any();
    }

    let noun = if in_progress_hook_count == 1 {
        " hook…"
    } else {
        " hooks…"
    };
    element! {
        MessageResponse {
            View(flex_direction: FlexDirection::Row) {
                Text(content: "Running ", color: theme.inactive, wrap: TextWrap::NoWrap)
                Text(content: props.hook_event.clone(), color: theme.inactive, weight: Weight::Bold)
                Text(content: noun, color: theme.inactive)
            }
        }
    }
    .into_any()
}

/// CC `lookups.<counts>.get(toolUseID)?.get(hookEvent) ?? 0`
/// (`HookProgressMessage.tsx:21-24`).
fn hook_count(
    counts: &HashMap<String, HashMap<String, usize>>,
    tool_use_id: &str,
    hook_event: &str,
) -> usize {
    counts
        .get(tool_use_id)
        .and_then(|by_hook_event| by_hook_event.get(hook_event))
        .copied()
        .unwrap_or(0)
}
