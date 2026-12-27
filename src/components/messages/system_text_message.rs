//! Maps to: CC `components/messages/SystemTextMessage.tsx`: the system rows
//! `Message.tsx` hands over (everything but the compact boundaries and local
//! commands), dispatched by subtype as CC does.
//!
//! Seam: every row's `backgroundColor={useSelectedMessageBg()}` is not ported
//! — it is the message-actions selection, off in this build
//! (`MESSAGE_ACTIONS`).

use super::system_api_error_message::SystemApiErrorMessage;
use super::turn_duration_message::TurnDurationMessage;
use crate::components::ctrl_o_to_expand::CtrlOToExpand;
use crate::components::file_path_link::file_path_link_segment;
use crate::components::message_response::MessageResponse;
use crate::constants::figures::{BLACK_CIRCLE, REFERENCE_MARK, TEARDROP_ASTERISK};
use crate::types::message::{StopHookInfo, SystemMessage, SystemMessageLevel};
use crate::utils::string_utils::JsTrim;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct SystemTextMessageProps {
    pub message: Option<SystemMessage>,
    pub add_margin: bool,
    pub verbose: bool,
    pub is_transcript_mode: bool,
}

/// Maps to: CC `SystemTextMessage.tsx:54-172` `SystemTextMessage`.
#[component]
pub fn SystemTextMessage(
    props: &SystemTextMessageProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let nothing = || element! { View(width: 0u32, height: 0u32) }.into_any();
    let Some(message) = props.message.as_ref() else {
        return nothing();
    };
    let margin_top = if props.add_margin { 1u32 } else { 0u32 };
    match message {
        // CC `:60-63`.
        SystemMessage::TurnDuration {
            duration_ms,
            budget_tokens,
            budget_limit,
            budget_nudges,
            ..
        } => {
            return element! {
                TurnDurationMessage(
                    duration: crate::utils::format::format_duration(*duration_ms, None),
                    duration_ms: Some(*duration_ms),
                    budget_tokens: *budget_tokens,
                    budget_limit: *budget_limit,
                    budget_nudges: budget_nudges.unwrap_or(0),
                    add_margin: props.add_margin,
                )
            }
            .into_any();
        }
        // CC `:65-67`.
        SystemMessage::MemorySaved {
            written_paths,
            verb,
            ..
        } => {
            return element! {
                MemorySavedMessage(
                    written_paths: written_paths.clone(),
                    verb: verb.clone(),
                    add_margin: props.add_margin,
                )
            }
            .into_any();
        }
        // CC `:69-84`.
        SystemMessage::AwaySummary { content, .. } => {
            return element! {
                View(flex_direction: FlexDirection::Row, margin_top: margin_top, width: 100pct) {
                    View(min_width: 2u32) {
                        Text(content: REFERENCE_MARK, color: theme.inactive)
                    }
                    Text(content: content.clone(), color: theme.inactive)
                }
            }
            .into_any();
        }
        // CC `:86-101`.
        SystemMessage::AgentsKilled { .. } => {
            return element! {
                View(flex_direction: FlexDirection::Row, margin_top: margin_top, width: 100pct) {
                    View(min_width: 2u32) {
                        Text(content: BLACK_CIRCLE, color: theme.error)
                    }
                    Text(content: "All background agents stopped", color: theme.inactive)
                }
            }
            .into_any();
        }
        // CC `:103-109`: ant-only; external builds render null.
        SystemMessage::Thinking { content, .. } => {
            if !crate::utils::build_profile::has_internal_capability(
                crate::utils::build_profile::InternalCapability::Ui,
            ) {
                return nothing();
            }
            return element! {
                View(flex_direction: FlexDirection::Row, margin_top: margin_top, width: 100pct) {
                    View(min_width: 2u32) {
                        Text(content: TEARDROP_ASTERISK, color: theme.inactive)
                    }
                    Text(content: content.clone(), color: theme.inactive)
                }
            }
            .into_any();
        }
        // CC `:112-114`, `:483-509`.
        SystemMessage::BridgeStatus {
            url, upgrade_nudge, ..
        } => {
            return element! {
                BridgeStatusMessage(url: url.clone(), upgrade_nudge: upgrade_nudge.clone(), add_margin: props.add_margin)
            }
            .into_any();
        }
        // CC `:116-124`.
        SystemMessage::ScheduledTaskFire { content, .. } => {
            return element! {
                View(margin_top: margin_top, width: 100pct) {
                    Text(content: format!("{TEARDROP_ASTERISK} {content}"), color: theme.inactive)
                }
            }
            .into_any();
        }
        // CC `:126-134`.
        SystemMessage::PermissionRetry { commands, .. } => {
            return element! {
                View(margin_top: margin_top, width: 100pct) {
                    Text(content: format!("{TEARDROP_ASTERISK} "), color: theme.inactive)
                    Text(content: "Allowed ")
                    Text(content: commands.join(", "), weight: Weight::Bold)
                }
            }
            .into_any();
        }
        _ => {}
    }

    // CC `:136-140`: stop-hook summaries always show; any other info-level
    // row only when verbose.
    let level = match message {
        SystemMessage::Informational { level, .. }
        | SystemMessage::StopHookSummary { level, .. } => Some(*level),
        // `createSystemAPIErrorMessage` sets `level: 'error'`.
        SystemMessage::ApiError { .. } => Some(SystemMessageLevel::Error),
        // `utils/plans.ts:383-386` writes `level: 'info'`.
        SystemMessage::FileSnapshot { .. } => Some(SystemMessageLevel::Info),
        // `createApiMetricsMessage` sets no level, so it passes the gate and
        // ends at the content check below, as CC's does (`:158-163`).
        _ => None,
    };
    let is_stop_hook_summary = matches!(message, SystemMessage::StopHookSummary { .. });
    if !is_stop_hook_summary && !props.verbose && level == Some(SystemMessageLevel::Info) {
        return nothing();
    }

    match message {
        // CC `:142-144`.
        SystemMessage::ApiError {
            error,
            retry_in_ms,
            retry_attempt,
            max_retries,
            ..
        } => element! {
            SystemApiErrorMessage(
                error: error.clone(),
                retry_in_ms: *retry_in_ms,
                retry_attempt: *retry_attempt,
                max_retries: *max_retries,
                verbose: props.verbose,
            )
        }
        .into_any(),
        // CC `:146-155`.
        SystemMessage::StopHookSummary {
            hook_label,
            hook_count,
            hook_infos,
            hook_errors,
            prevented_continuation,
            stop_reason,
            has_output,
            total_duration_ms,
            ..
        } => element! {
            StopHookSummaryMessage(
                add_margin: props.add_margin,
                verbose: props.verbose,
                is_transcript_mode: props.is_transcript_mode,
                hook_label: hook_label.clone(),
                hook_count: *hook_count,
                hook_infos: hook_infos.clone(),
                hook_errors: hook_errors.clone(),
                prevented_continuation: *prevented_continuation,
                stop_reason: stop_reason.clone(),
                has_output: *has_output,
                total_duration_ms: *total_duration_ms,
            )
        }
        .into_any(),
        // CC `:157-172`.
        SystemMessage::Informational { content, level, .. } => element! {
            SystemTextMessageInner(content: content.clone(), add_margin: props.add_margin, level: Some(*level))
        }
        .into_any(),
        // CC `:158-163`: a subtype without string `content` renders null.
        _ => nothing(),
    }
}

#[derive(Default, Props)]
struct SystemTextMessageInnerProps {
    content: String,
    add_margin: bool,
    level: Option<SystemMessageLevel>,
}

/// Maps to: CC `SystemTextMessage.tsx:303-339` `SystemTextMessageInner`: a
/// `●` only off the info level, then the trimmed content as plain wrapping
/// text in a `columns - 10` column — `warning`-colored at that level,
/// `dimColor` (`inactive`) at info, the default foreground otherwise.
#[component]
fn SystemTextMessageInner(
    props: &SystemTextMessageInnerProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let (columns, _) = hooks.use_terminal_size();
    // Ink sizes its root from `stdout.columns || 80` (`ink/ink.tsx:257`).
    let columns = if columns == 0 { 80 } else { columns };
    let level = props.level.unwrap_or(SystemMessageLevel::Info);
    // CC `:168-171`: `dot={level !== 'info'}`, `color={level === 'warning' ?
    // 'warning' : undefined}`, `dimColor={level === 'info'}`.
    let dot = level != SystemMessageLevel::Info;
    let color = match level {
        SystemMessageLevel::Info => Some(theme.inactive),
        SystemMessageLevel::Warning => Some(theme.warning),
        SystemMessageLevel::Error | SystemMessageLevel::Suggestion => None,
    };
    element! {
        View(
            flex_direction: FlexDirection::Row,
            margin_top: if props.add_margin { 1u32 } else { 0u32 },
            width: 100pct,
        ) {
            #(dot.then(|| element! {
                View(min_width: 2u32) {
                    Text(content: BLACK_CIRCLE, color: color)
                }
            }))
            View(flex_direction: FlexDirection::Column, width: u32::from(columns.saturating_sub(10))) {
                Text(content: props.content.js_trim().to_string(), color: color)
            }
        }
    }
}

#[derive(Default, Props)]
struct MemorySavedMessageProps {
    written_paths: Vec<String>,
    verb: Option<String>,
    add_margin: bool,
}

/// Maps to: CC `SystemTextMessage.tsx:403-441` `MemorySavedMessage` and
/// `:443-458` `MemoryFileRow`: a `●` headline `{verb ?? 'Saved'} N
/// memories`, then each written path's basename as a link inside a
/// `MessageResponse`. Seam: the message does not carry TEAMMEM's
/// `teamCount` (`teamMemSaved.ts:10-19`), so the headline counts every path
/// as private; the row's hover underline is fullscreen-only.
#[component]
fn MemorySavedMessage(
    props: &MemorySavedMessageProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let count = props.written_paths.len();
    let parts = (count > 0)
        .then(|| format!("{count} {}", if count == 1 { "memory" } else { "memories" }))
        .into_iter()
        .collect::<Vec<_>>();
    let headline = format!(
        "{} {}",
        props.verb.as_deref().unwrap_or("Saved"),
        parts.join(" \u{b7} ")
    );
    let rows = props
        .written_paths
        .iter()
        .map(|path| {
            let basename = std::path::Path::new(path)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.clone());
            let mut link = file_path_link_segment(path, Some(basename), None);
            link.styles.color = Some(theme.inactive);
            element! {
                MessageResponse {
                    Text(segments: Some(vec![link]))
                }
            }
        })
        .collect::<Vec<_>>();
    element! {
        View(
            flex_direction: FlexDirection::Column,
            margin_top: if props.add_margin { 1u32 } else { 0u32 },
        ) {
            View(flex_direction: FlexDirection::Row) {
                View(min_width: 2u32) {
                    Text(content: BLACK_CIRCLE, color: theme.inactive)
                }
                Text(content: headline)
            }
            #(rows)
        }
    }
}

#[derive(Default, Props)]
struct BridgeStatusMessageProps {
    url: String,
    upgrade_nudge: Option<String>,
    add_margin: bool,
}

/// Maps to: CC `SystemTextMessage.tsx:483-509` `BridgeStatusMessage`: an
/// empty two-column lead, then `/remote-control is active. Code in CLI or
/// at` (the command in `suggestion`), the URL as a link, and a truthy upgrade
/// nudge as a dim `⎿ ` line, in a `width={999}` row.
#[component]
fn BridgeStatusMessage(
    props: &BridgeStatusMessageProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let mut command = StyledSegment::new("/remote-control");
    command.styles.color = Some(theme.suggestion);
    let nudge = props
        .upgrade_nudge
        .clone()
        .filter(|nudge| !nudge.is_empty());
    element! {
        View(
            flex_direction: FlexDirection::Row,
            margin_top: if props.add_margin { 1u32 } else { 0u32 },
            width: 999u32,
        ) {
            View(min_width: 2u32) {}
            View(flex_direction: FlexDirection::Column) {
                Text(segments: Some(vec![
                    command,
                    StyledSegment::new(" is active. Code in CLI or at"),
                ]))
                Text(segments: Some(vec![link_segment(props.url.clone(), None, None, None)]))
                #(nudge.map(|nudge| element! {
                    Text(content: format!("⎿ {nudge}"), color: theme.inactive)
                }))
            }
        }
    }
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
    // CC `SystemTextMessage.tsx:220-242`: a full-width column of
    // `<Text dimColor>` lines with Ink's default `wrap`.
    if let Some(hook_label) = props.hook_label.as_deref() {
        return element! {
            View(flex_direction: FlexDirection::Column, width: 100pct) {
                Text(
                    content: format!("  ⎿  Ran {} {hook_label} {noun}{total_str}", props.hook_count),
                    color: theme.inactive,
                    wrap: TextWrap::Wrap,
                )
                #(if props.is_transcript_mode && !info_lines.is_empty() {
                    Some(element! {
                        View(flex_direction: FlexDirection::Column) {
                            #(info_lines.iter().map(|line| element! {
                                Text(content: format!("     ⎿ {}", line), color: theme.inactive, wrap: TextWrap::Wrap)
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
