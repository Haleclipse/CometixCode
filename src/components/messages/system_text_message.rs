//! Maps to: CC `components/messages/SystemTextMessage.tsx`.
//! This is currently the plain text subset. It renders through
//! `MessageResponse`, matching CC's shared `⎿` response chrome for auxiliary
//! transcript output.

use crate::components::ctrl_o_to_expand::CtrlOToExpand;
use crate::components::markdown::Markdown;
use crate::constants::figures::BLACK_CIRCLE;
use crate::types::message::{StopHookInfo, SystemMessageLevel};
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct SystemTextMessageProps {
    pub content: String,
    pub add_margin: bool,
    pub level: Option<SystemMessageLevel>,
}

#[component]
pub fn SystemTextMessage(
    props: &SystemTextMessageProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    if props.content.trim().is_empty() {
        return element! { View }.into_any();
    }
    let color = match props.level.unwrap_or(SystemMessageLevel::Info) {
        SystemMessageLevel::Info => theme.inactive,
        SystemMessageLevel::Warning => theme.warning,
        SystemMessageLevel::Error => theme.error,
        // CC `color={level === 'warning' ? 'warning' : undefined}`, not dim.
        SystemMessageLevel::Suggestion => theme.text,
    };

    element! {
        View(
            flex_direction: FlexDirection::Row,
            margin_top: if props.add_margin { 1u32 } else { 0u32 },
        ) {
            Text(content: "  ⎿ ".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap)
            Markdown(content: props.content.clone(), color: Some(color), dim_color: false)
        }
    }
    .into_any()
}

#[derive(Default, Props)]
pub struct StopHookSummaryMessageProps {
    pub add_margin: bool,
    pub verbose: bool,
    pub is_transcript_mode: bool,
    pub hook_label: Option<String>,
    pub hook_count: usize,
    pub hook_infos: Vec<StopHookInfo>,
    pub hook_errors: Vec<String>,
    pub prevented_continuation: bool,
    pub stop_reason: Option<String>,
    pub has_output: bool,
    pub total_duration_ms: Option<u64>,
}

/// Maps to: CC `SystemTextMessage.tsx:177-292` `StopHookSummaryMessage`.
///
/// `dimColor` is `theme.inactive`, as for every `ThemedText` here. Seam: the
/// unlabeled row's `backgroundColor={useSelectedMessageBg()}` (message-actions
/// selection) is not ported.
#[component]
pub fn StopHookSummaryMessage(
    props: &StopHookSummaryMessageProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let (columns, _) = hooks.use_terminal_size();
    // Ink sizes its root from `stdout.columns || 80` (`ink/ink.tsx:257`).
    let columns = if columns == 0 { 80 } else { columns };

    // Prefer wall-clock time when available (hooks run in parallel).
    let total_duration_ms = props.total_duration_ms.unwrap_or_else(|| {
        props
            .hook_infos
            .iter()
            .map(|info| info.duration_ms.unwrap_or(0))
            .sum()
    });
    let is_ant = crate::utils::build_profile::has_internal_capability(
        crate::utils::build_profile::InternalCapability::Ui,
    );

    // Only show summary if there are errors or continuation was prevented.
    // For ants: also show when hooks took > 500ms.
    if props.hook_errors.is_empty()
        && !props.prevented_continuation
        && props.hook_label.is_none()
        && (!is_ant
            || total_duration_ms
                < crate::services::tools::tool_execution::HOOK_TIMING_DISPLAY_THRESHOLD_MS)
    {
        return element! { View }.into_any();
    }

    let total_str = if is_ant && total_duration_ms > 0 {
        format!(
            " ({})",
            crate::utils::format::format_seconds_short(total_duration_ms)
        )
    } else {
        String::new()
    };
    let noun = if props.hook_count == 1 {
        "hook"
    } else {
        "hooks"
    };
    let info_lines = props
        .hook_infos
        .iter()
        .map(|info| stop_hook_info_line(info, is_ant))
        .collect::<Vec<_>>();

    // Non-stop hooks (e.g. PreToolUse) render as a child line without bullet.
    if let Some(hook_label) = props.hook_label.as_deref() {
        return element! {
            View(flex_direction: FlexDirection::Column) {
                Text(
                    content: format!("  ⎿  Ran {} {hook_label} {noun}{total_str}", props.hook_count),
                    color: theme.inactive,
                    wrap: TextWrap::NoWrap,
                )
                #(if props.is_transcript_mode && !info_lines.is_empty() {
                    Some(element! {
                        View(flex_direction: FlexDirection::Column) {
                            #(info_lines.iter().map(|line| element! {
                                Text(content: format!("     ⎿ {}", line), color: theme.inactive, wrap: TextWrap::NoWrap)
                            }))
                        }
                    })
                } else {
                    None
                })
            }
        }
        .into_any();
    }

    // `⎿ &nbsp;` in a dim `<Text>`.
    let gutter = || MixedTextContent::new("⎿ \u{a0}").color(theme.inactive);
    let stop_reason = props
        .stop_reason
        .clone()
        .filter(|stop_reason| props.prevented_continuation && !stop_reason.is_empty());
    element! {
        View(
            flex_direction: FlexDirection::Row,
            margin_top: if props.add_margin { 1u32 } else { 0u32 },
            width: 100pct,
        ) {
            View(min_width: 2u32, flex_shrink: 0.0f32) {
                Text(content: BLACK_CIRCLE.to_string(), color: theme.text, wrap: TextWrap::NoWrap)
            }
            View(flex_direction: FlexDirection::Column, width: u32::from(columns.saturating_sub(10))) {
                View(flex_direction: FlexDirection::Row) {
                    MixedText(contents: vec![
                        MixedTextContent::new("Ran ").color(theme.text),
                        MixedTextContent::new(props.hook_count.to_string())
                            .color(theme.text)
                            .weight(Weight::Bold),
                        MixedTextContent::new(format!(" stop {noun}{total_str}")).color(theme.text),
                    ])
                    #(if !props.verbose && !info_lines.is_empty() {
                        Some(element! {
                            View(flex_direction: FlexDirection::Row) {
                                Text(content: " ".to_string(), wrap: TextWrap::NoWrap)
                                CtrlOToExpand
                            }
                        })
                    } else {
                        None
                    })
                }
                #(if props.verbose {
                    info_lines.iter().map(|line| element! {
                        Text(content: format!("⎿ \u{a0}{line}"), color: theme.inactive)
                    }).collect::<Vec<_>>()
                } else {
                    Vec::new()
                })
                #(stop_reason.map(|stop_reason| element! {
                    MixedText(contents: vec![
                        gutter(),
                        MixedTextContent::new(stop_reason).color(theme.text),
                    ])
                }))
                #(props.hook_errors.iter().map(|error| element! {
                    MixedText(contents: vec![
                        gutter(),
                        MixedTextContent::new(format!("Stop hook error: {error}")).color(theme.text),
                    ])
                }))
            }
        }
    }
    .into_any()
}

/// One `hookInfos` line: `info.command === 'prompt' ? `prompt: ${info.promptText
/// || ''}` : info.command`, then the ant-only per-hook duration.
fn stop_hook_info_line(info: &StopHookInfo, is_ant: bool) -> String {
    let text = match info.command.as_deref() {
        Some("prompt") => format!("prompt: {}", info.prompt_text.as_deref().unwrap_or("")),
        command => command.unwrap_or("").to_string(),
    };
    match info.duration_ms.filter(|_| is_ant) {
        Some(duration_ms) => format!(
            "{text} ({})",
            crate::utils::format::format_seconds_short(duration_ms)
        ),
        None => text,
    }
}
