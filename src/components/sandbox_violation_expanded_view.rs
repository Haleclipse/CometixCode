//! Maps to: CC `components/SandboxViolationExpandedView.tsx`.
//!
//! The official component subscribes to `SandboxManager.getSandboxViolationStore()`
//! (via `utils/sandbox/sandbox-adapter.ts`). Cometix keeps the runtime store on
//! [`crate::utils::sandbox::sandbox_adapter::get_sandbox_violation_store`]; this
//! view currently receives the already-known last-violations snapshot plus total
//! count as props.

use chrono::{DateTime, Datelike, Local, Timelike};
use iocraft::prelude::*;
use std::time::SystemTime;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SandboxViolationEventView {
    pub timestamp: SystemTime,
    pub command: Option<String>,
    pub line: String,
}

#[derive(Default, Props)]
pub struct SandboxViolationExpandedViewProps {
    pub sandboxing_enabled: bool,
    pub platform_is_linux: bool,
    pub violations: Vec<SandboxViolationEventView>,
    pub total_count: usize,
}

/// Maps to: CC `components/SandboxViolationExpandedView.tsx#formatTime`.
pub fn sandbox_violation_format_time_parts(hour_24: u32, minute: u32, second: u32) -> String {
    let h = hour_24 % 12;
    let h = if h == 0 { 12 } else { h };
    let ampm = if hour_24 < 12 { "am" } else { "pm" };
    format!("{h}:{minute:02}:{second:02}{ampm}")
}

pub fn sandbox_violation_format_time(timestamp: SystemTime) -> String {
    let date: DateTime<Local> = timestamp.into();
    let _ = date.year(); // keeps chrono Datelike import explicit for parity docs/tools.
    sandbox_violation_format_time_parts(date.hour(), date.minute(), date.second())
}

/// Maps to: CC `SandboxViolationExpandedView.tsx` visibility guards.
pub fn sandbox_violation_expanded_view_should_render(
    sandboxing_enabled: bool,
    platform_is_linux: bool,
    total_count: usize,
) -> bool {
    sandboxing_enabled && !platform_is_linux && total_count > 0
}

/// Maps to: CC `components/SandboxViolationExpandedView.tsx#SandboxViolationExpandedView`.
#[component]
pub fn SandboxViolationExpandedView(
    props: &SandboxViolationExpandedViewProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    if !sandbox_violation_expanded_view_should_render(
        props.sandboxing_enabled,
        props.platform_is_linux,
        props.total_count,
    ) {
        return element! { View(width: 0u32, height: 0u32) }.into_any();
    }

    let violations = props
        .violations
        .iter()
        .rev()
        .take(10)
        .cloned()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>();
    let total_count = props.total_count;
    let shown_count = violations.len().min(10);

    element! {
        View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
            View(margin_left: 0u32) {
                Text(
                    content: format!(
                        "⧈ Sandbox blocked {total_count} total {}",
                        if total_count == 1 { "operation" } else { "operations" }
                    ),
                    color: theme.permission,
                    wrap: TextWrap::NoWrap,
                )
            }
            #(violations.into_iter().map(|violation| {
                let command = violation.command.as_deref().map(|command| format!(" {command}:")).unwrap_or_default();
                element! {
                    View(padding_left: 2u32) {
                        Text(
                            content: format!("{}{command} {}", sandbox_violation_format_time(violation.timestamp), violation.line),
                            color: theme.inactive,
                            wrap: TextWrap::Wrap,
                        )
                    }
                }
            }).collect::<Vec<_>>())
            View(padding_left: 2u32) {
                Text(content: format!("… showing last {shown_count} of {total_count}"), color: theme.inactive, wrap: TextWrap::NoWrap)
            }
        }
    }
    .into_any()
}
