//! Maps to: CC `components/messages/AttachmentMessage.tsx`.
//!
//! Since batch D2 the component receives the typed model [`Attachment`] union
//! directly (CC's prop is `attachment: Attachment`) and derives every display
//! string at render time, like CC's switch (`AttachmentMessage.tsx:162`).
//! Read summaries derive their counts from the FileReadToolOutput payload
//! (`:169-194`) and hook attachments render per-hook-type lines with CC's
//! colors and Stop-hook null gates (`:350-434`) — the pre-D2 simplified copy
//! for both was aligned on 2026-08-07 (it was legacy shorthand, never a
//! user-ruled deviation).

use crate::components::ctrl_o_to_expand::use_ctrl_o_to_expand;
use crate::components::diagnostics_display::DiagnosticsDisplay;
use crate::components::message_response::MessageResponse;
use crate::components::messages::null_rendering_attachments::is_null_rendering_attachment_type;
use crate::types::message::Attachment;
use crate::utils::feature_flags::{FeatureFlag, feature_enabled};
use crate::utils::process_env::JsTruthy;
use crate::utils::string_utils::{JsTrim, plural};
use crate::utils::theme::Theme;
use iocraft::prelude::*;

/// CC `AttachmentMessage.tsx:56-69`: a mailbox message is hidden when it is
/// a shutdown approval, an idle notification or a termination notice; text
/// that is not JSON is visible.
fn is_visible_mailbox_message(text: &str) -> bool {
    if crate::utils::teammate_mailbox::is_shutdown_approved(text).is_some() {
        return false;
    }
    match crate::utils::json::parse_json_value(text) {
        Ok(parsed) => !matches!(
            parsed.get("type").and_then(serde_json::Value::as_str),
            Some("idle_notification" | "teammate_terminated")
        ),
        Err(_) => true,
    }
}

/// One visible message of a mailbox attachment (CC `AttachmentMessage.tsx:76-127`).
fn mailbox_message_row(
    message: &crate::utils::attachments::TeammateMailboxMessage,
    is_transcript_mode: bool,
    theme: &Theme,
) -> AnyElement<'static> {
    let parsed = crate::utils::json::parse_json_value(&message.text).ok();
    // `:90-101`: a task assignment as one row.
    if let Some(parsed) = parsed.as_ref().filter(|parsed| {
        parsed.get("type").and_then(serde_json::Value::as_str) == Some("task_assignment")
    }) {
        // The fields are JSX children; `parsedMsg.assignedBy || msg.from`.
        let assigned_by = if super::is_truthy(parsed.get("assignedBy")) {
            super::jsx_text(parsed.get("assignedBy"))
        } else {
            message.from.clone()
        };
        // CC's five Texts all shrink in Yoga; iocraft rounds shrinking text
        // widths apart (UI-047), so only the subject shrinks and the rest
        // keep their width (PORTING `Ink row box holding wrapping text`,
        // UI-058).
        return element! {
            View(padding_left: 2u32) {
                View(flex_shrink: 0.0f32) {
                    Text(content: format!("{} ", crate::constants::figures::BLACK_CIRCLE))
                }
                View(flex_shrink: 0.0f32) {
                    Text(content: "Task assigned: ".to_string())
                }
                View(flex_shrink: 0.0f32) {
                    Text(
                        content: format!("#{}", super::jsx_text(parsed.get("taskId"))),
                        weight: Weight::Bold,
                    )
                }
                Text(content: format!(" - {}", super::jsx_text(parsed.get("subject"))))
                View(flex_shrink: 0.0f32) {
                    Text(content: format!(" (from {assigned_by})"), color: theme.inactive)
                }
            }
        }
        .into_any();
    }
    // `:105-114`.
    if let Some(element) =
        super::plan_approval_message::try_render_plan_approval_message(&message.text, &message.from)
    {
        return element;
    }
    // `:117-127`: the sender, with the content formatted.
    element! {
        super::user_teammate_message::TeammateMessageContent(
            display_name: message.from.clone(),
            color: Some(crate::utils::iocraft_color::to_iocraft_color(message.color.as_deref(), *theme)),
            content: super::plan_approval_message::format_teammate_message_content(&message.text),
            summary: message.summary.clone(),
            is_transcript_mode: is_transcript_mode,
        )
    }
    .into_any()
}

fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Maps to: CC `AttachmentMessage.tsx:169-194` — the parenthesized read
/// summary derived from the typed `FileReadToolOutput` payload
/// (`content.file.cells.length` cells / `unchanged` / `numLines` with the
/// truncation `+` / `formatFileSize(originalSize)`).
fn read_content_summary(
    content: &crate::tools::file_read_tool::Output,
    truncated: Option<bool>,
) -> String {
    use crate::tools::file_read_tool::Output as FileReadToolOutput;
    match content {
        FileReadToolOutput::Notebook { cells, .. } => format!("{} cells", cells.len()),
        FileReadToolOutput::FileUnchanged { .. } => "unchanged".to_string(),
        FileReadToolOutput::Text { num_lines, .. } => {
            let plus = if truncated == Some(true) { "+" } else { "" };
            format!("{num_lines}{plus} lines")
        }
        FileReadToolOutput::Image { original_size, .. }
        | FileReadToolOutput::Pdf { original_size, .. }
        | FileReadToolOutput::Parts { original_size, .. } => {
            crate::utils::format::format_file_size(original_size.as_u64().unwrap_or(0))
        }
    }
}

/// Maps to: CC `AttachmentMessage.tsx:549-568` `Line` at its defaults:
/// `MessageResponse` around one wrapping `<Text dimColor>`. The nested
/// `<Text bold>` spans are runs of the same text, so the row wraps as one.
fn line(contents: Vec<MixedTextContent>) -> AnyElement<'static> {
    element! {
        MessageResponse {
            MixedText(wrap: TextWrap::Wrap, contents: contents)
        }
    }
    .into_any()
}

/// CC's `<Box flexDirection="row" width="100%" marginTop={1}>` rows (`:439`,
/// `:508`, `:535`): the circle, then one dim text beside it. The margin does
/// not follow `addMargin`. The circle keeps its width where CC's two texts
/// shrink together (PORTING `Ink row box holding wrapping text`).
fn circle_row(theme: &Theme, contents: Vec<MixedTextContent>) -> AnyElement<'static> {
    element! {
        View(flex_direction: FlexDirection::Row, width: 100pct, margin_top: 1u32) {
            View(flex_shrink: 0.0f32) {
                Text(
                    content: format!("{} ", crate::constants::figures::BLACK_CIRCLE),
                    color: theme.inactive,
                )
            }
            MixedText(wrap: TextWrap::Wrap, contents: contents)
        }
    }
    .into_any()
}

/// A run of a row's `<Text dimColor>`.
fn dim(theme: &Theme, text: impl ToString) -> MixedTextContent {
    MixedTextContent::new(text).color(theme.inactive)
}

/// A `<Text bold>` nested in a row's `<Text dimColor>`, whose colour it
/// inherits.
fn bold(theme: &Theme, text: impl ToString) -> MixedTextContent {
    dim(theme, text).weight(Weight::Bold)
}

/// CC `queued_command` render (`AttachmentMessage.tsx:303-306`): a string
/// prompt as it is, else `getContentText(prompt) || ''` — the `text` blocks
/// joined by newlines and trimmed (`utils/messages.ts:2893-2913`); the wire
/// value is kept as JSON here (`Attachment::QueuedCommand.prompt`).
fn prompt_text(prompt: &serde_json::Value) -> String {
    match prompt {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Array(blocks) => blocks
            .iter()
            .filter(|block| block.get("type").and_then(serde_json::Value::as_str) == Some("text"))
            .filter_map(|block| block.get("text").and_then(serde_json::Value::as_str))
            .collect::<Vec<_>>()
            .join("\n")
            .js_trim()
            .to_string(),
        _ => String::new(),
    }
}

#[derive(Default, Props)]
pub struct AttachmentMessageProps {
    pub attachment: Option<Attachment>,
    pub add_margin: bool,
    pub verbose: bool,
    pub is_transcript_mode: bool,
}

#[component]
pub fn AttachmentMessage(
    props: &AttachmentMessageProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    // What the relevant-memories row's `<CtrlOToExpand />` renders (CC
    // `:239-244`), read before any return to keep the hook order fixed; the
    // hint joins the row's one `<Text>` so it wraps with it.
    let ctrl_o_to_expand = use_ctrl_o_to_expand(&mut hooks);

    if props
        .attachment
        .as_ref()
        .is_some_and(is_null_rendering_attachment_type)
    {
        // Maps to CC `components/messages/nullRenderingAttachments.ts` + the
        // switch `default: return null` branch.
        return element! { Fragment }.into_any();
    }

    // CC `AttachmentMessage.tsx:52-73`: a mailbox attachment shows only with
    // agent swarms on (otherwise the switch's `default` renders null), and
    // only its visible messages — shutdown approvals, idle notifications and
    // termination notices are hidden, and with none left it renders null.
    if let Some(Attachment::TeammateMailbox { messages }) = props.attachment.as_ref() {
        let visible_messages = messages
            .iter()
            .filter(|message| is_visible_mailbox_message(&message.text))
            .collect::<Vec<_>>();
        if !crate::utils::agent_swarms_enabled::is_agent_swarms_enabled()
            || visible_messages.is_empty()
        {
            return element! { Fragment }.into_any();
        }
        let theme = *theme;
        let is_transcript_mode = props.is_transcript_mode;
        // `:74-131`: each visible message as a task assignment row, a plan
        // approval, or the sender with the formatted content.
        let rows = visible_messages
            .into_iter()
            .map(|message| mailbox_message_row(message, is_transcript_mode, &theme))
            .collect::<Vec<_>>();
        return element! {
            View(flex_direction: FlexDirection::Column) {
                #(rows)
            }
        }
        .into_any();
    }

    if let Some(Attachment::SkillListing {
        skill_count,
        is_initial,
        ..
    }) = props.attachment.clone()
    {
        // CC `AttachmentMessage.tsx:281-283`: the initial listing renders null.
        if is_initial {
            return element! { Fragment }.into_any();
        }
        let noun = if skill_count == 1 { "skill" } else { "skills" };
        // CC `:284-289`.
        return line(vec![
            bold(&theme, skill_count),
            dim(&theme, format!(" {noun} available")),
        ]);
    }

    if let Some(Attachment::AgentListingDelta {
        added_types,
        is_initial,
        ..
    }) = props.attachment.clone()
    {
        // CC `AttachmentMessage.tsx:291-300`: the initial listing and deltas
        // that added nothing render null; otherwise the added count shows.
        if is_initial || added_types.is_empty() {
            return element! { Fragment }.into_any();
        }
        let count = added_types.len();
        let noun = if count == 1 { "type" } else { "types" };
        // CC `:296-300`.
        return line(vec![
            bold(&theme, count),
            dim(&theme, format!(" agent {noun} available")),
        ]);
    }

    // CC `:437-451`.
    if let Some(Attachment::TeammateShutdownBatch { count }) = props.attachment.clone() {
        return circle_row(
            &theme,
            vec![dim(
                &theme,
                format!(
                    "{count} {} shut down gracefully",
                    plural(count, "teammate", None)
                ),
            )],
        );
    }

    // CC `AttachmentMessage.tsx:302-322`: a queued command lands as the
    // user's own prompt — `UserTextMessage` over the prompt's text, then its
    // pasted images.
    if let Some(Attachment::QueuedCommand {
        prompt,
        image_paste_ids,
        ..
    }) = props.attachment.clone()
    {
        let image_ids = image_paste_ids.unwrap_or_default();
        return element! {
            View(flex_direction: FlexDirection::Column) {
                crate::components::messages::user_text_message::UserTextMessage(
                    content: prompt_text(&prompt),
                    add_margin: props.add_margin,
                    verbose: props.verbose,
                    is_transcript_mode: props.is_transcript_mode,
                )
                #(image_ids.into_iter().map(|id| element! {
                    crate::components::messages::user_image_message::UserImageMessage(
                        image_id: u32::try_from(id).ok(),
                    )
                }))
            }
        }
        .into_any();
    }

    if let Some(Attachment::RelevantMemories { memories }) = props.attachment.clone() {
        let count = memories.len();
        let noun = if count == 1 { "memory" } else { "memories" };
        let expand_hint = if props.is_transcript_mode {
            String::new()
        } else {
            format!(" {}", ctrl_o_to_expand.unwrap_or_default())
        };
        return element! {
            View(
                flex_direction: FlexDirection::Column,
                margin_top: if props.add_margin { 1u32 } else { 0u32 },
            ) {
                View(flex_direction: FlexDirection::Row) {
                    View(min_width: 2u32, flex_shrink: 0.0f32) {}
                    // CC `:236-244`: one dim `<Text>` with the count bold.
                    MixedText(
                        wrap: TextWrap::Wrap,
                        contents: vec![
                            MixedTextContent::new("Recalled ").color(theme.inactive),
                            MixedTextContent::new(count.to_string())
                                .color(theme.inactive)
                                .weight(Weight::Bold),
                            MixedTextContent::new(format!(" {noun}{expand_hint}")).color(theme.inactive),
                        ],
                    )
                }
                #(if props.verbose || props.is_transcript_mode {
                    Some(element! {
                        View(flex_direction: FlexDirection::Column) {
                            #(memories.iter().map(|memory| {
                                // CC `:250-255`: the basename as a dim
                                // `FilePathLink` to the memory file.
                                let mut link = crate::components::file_path_link::file_path_link_segment(
                                    &memory.path,
                                    Some(basename(&memory.path).to_string()),
                                    None,
                                );
                                link.styles.color = Some(theme.inactive);
                                element! {
                                    View(flex_direction: FlexDirection::Column) {
                                        MessageResponse {
                                            Text(segments: Some(vec![link]))
                                        }
                                        // CC `:257-263`: the content through
                                        // `<Ansi>`, keeping its styling.
                                        #(if props.is_transcript_mode && !memory.content.is_empty() {
                                            Some(element! {
                                                View(padding_left: 5u32) {
                                                    Ansi(content: memory.content.clone())
                                                }
                                            })
                                        } else {
                                            None
                                        })
                                    }
                                }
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

    if let Some(Attachment::Diagnostics { files, .. }) = props.attachment.clone() {
        if props.is_transcript_mode && !files.is_empty() {
            return element! {
                DiagnosticsDisplay(files: files, verbose: true)
            }
            .into_any();
        }
        return element! {
            DiagnosticsDisplay(files: files, verbose: props.verbose)
        }
        .into_any();
    }

    // Maps to: CC `AttachmentMessage.tsx:365-434` — per-hook-type lines.
    // Stop/SubagentStop members render null here because their summary comes
    // from SystemStopHookSummaryMessage instead.
    if let Some(attachment) = props.attachment.clone() {
        let stop_hook = matches!(
            &attachment,
            Attachment::HookBlockingError { hook_event, .. }
            | Attachment::HookNonBlockingError { hook_event, .. }
            | Attachment::HookErrorDuringExecution { hook_event, .. }
            | Attachment::HookStoppedContinuation { hook_event, .. }
                if hook_event == "Stop" || hook_event == "SubagentStop"
        );
        if stop_hook {
            return element! { Fragment }.into_any();
        }
        match attachment {
            Attachment::HookBlockingError {
                hook_name,
                blocking_error,
                ..
            } => {
                // CC :374-382: show stderr so the user can see why the hook
                // blocked (`attachment.blockingError.blockingError.trim()`).
                // `<Line color="error">`: `Line` defaults `dimColor` to true
                // (`:549-562`) and no caller passes false, and ThemedText's
                // `dimColor` beats `color` — the row is `inactive`, not red.
                let stderr = blocking_error.blocking_error.js_trim().to_string();
                return element! {
                    View(flex_direction: FlexDirection::Column) {
                        MessageResponse(
                            content: format!("{hook_name} hook returned blocking error"),
                            color: Some(theme.inactive),
                        )
                        #((!stderr.is_empty()).then(|| element! {
                            MessageResponse(content: stderr.clone(), color: Some(theme.inactive))
                        }))
                    }
                }
                .into_any();
            }
            Attachment::HookNonBlockingError { hook_name, .. } => {
                // CC `:393` `<Line color="error">`: `inactive`, as above.
                return element! {
                    MessageResponse(
                        content: format!("{hook_name} hook error"),
                        color: Some(theme.inactive),
                    )
                }
                .into_any();
            }
            Attachment::HookErrorDuringExecution { hook_name, .. } => {
                return element! {
                    MessageResponse(
                        content: format!("{hook_name} hook warning"),
                        color: Some(theme.inactive),
                    )
                }
                .into_any();
            }
            Attachment::HookStoppedContinuation {
                hook_name, message, ..
            } => {
                // CC `:417` `<Line color="warning">`: `Line`'s default
                // `dimColor` makes it `inactive`, as for the error rows.
                return element! {
                    MessageResponse(
                        content: format!("{hook_name} hook stopped continuation: {message}"),
                        color: Some(theme.inactive),
                    )
                }
                .into_any();
            }
            Attachment::HookSystemMessage {
                hook_name, content, ..
            } => {
                return element! {
                    MessageResponse(
                        content: format!("{hook_name} says: {content}"),
                        color: Some(theme.inactive),
                    )
                }
                .into_any();
            }
            Attachment::HookPermissionDecision {
                decision,
                hook_event,
                ..
            } => {
                // Maps to: CC `AttachmentMessage.tsx:427-434` —
                //   `{action} by <Text bold>{attachment.hookEvent}</Text> hook`
                let action = if decision == "allow" {
                    "Allowed"
                } else {
                    "Denied"
                };
                return line(vec![
                    dim(&theme, format!("{action} by ")),
                    bold(&theme, hook_event),
                    dim(&theme, " hook"),
                ]);
            }
            Attachment::AsyncHookResponse { hook_event, .. } => {
                // CC :350-363: SessionStart completions only in verbose; all
                // async completions hidden outside verbose/transcript.
                if (hook_event == "SessionStart" && !props.verbose)
                    || (!props.verbose && !props.is_transcript_mode)
                {
                    return element! { Fragment }.into_any();
                }
                // Maps to: CC `AttachmentMessage.tsx:359-363` —
                //   `Async hook <Text bold>{attachment.hookEvent}</Text> completed`
                return line(vec![
                    dim(&theme, "Async hook "),
                    bold(&theme, hook_event),
                    dim(&theme, " completed"),
                ]);
            }
            _ => {}
        }
    }

    match props.attachment.clone() {
        // CC `:163-168`.
        Some(Attachment::Directory { display_path, .. }) => line(vec![
            dim(&theme, "Listed directory "),
            bold(
                &theme,
                format!("{display_path}{}", std::path::MAIN_SEPARATOR),
            ),
        ]),
        // CC `:169-194`: `file` and `already_read_file` share one render
        // deriving the count from the FileReadToolOutput payload (notebook
        // cells / unchanged / line count with truncation `+` / formatted
        // byte size).
        Some(
            Attachment::File {
                content,
                truncated,
                display_path,
                ..
            }
            | Attachment::AlreadyReadFile {
                content,
                truncated,
                display_path,
                ..
            },
        ) => line(vec![
            dim(&theme, "Read "),
            bold(&theme, display_path),
            dim(
                &theme,
                format!(" ({})", read_content_summary(&content, truncated)),
            ),
        ]),
        // CC `:201-207`.
        Some(Attachment::PdfReference {
            page_count,
            display_path,
            ..
        }) => line(vec![
            dim(&theme, "Referenced PDF "),
            bold(&theme, display_path),
            dim(&theme, format!(" ({page_count} pages)")),
        ]),
        // CC `:195-200`.
        Some(Attachment::CompactFileReference { display_path, .. }) => line(vec![
            dim(&theme, "Referenced file "),
            bold(&theme, display_path),
        ]),
        // CC `:137-159`: with the feature off, as in the official build, the
        // switch's `default` renders it null.
        Some(Attachment::SkillDiscovery { skills, .. }) => {
            if !feature_enabled(FeatureFlag::ExperimentalSkillSearch) || skills.is_empty() {
                return element! { Fragment }.into_any();
            }
            // Ant users get shortIds inline so they can /skill-feedback while
            // the turn is still fresh.
            let names = skills
                .iter()
                .map(|skill| match skill.short_id.as_deref().truthy() {
                    Some(short_id) => format!("{} [{short_id}]", skill.name),
                    None => skill.name.clone(),
                })
                .collect::<Vec<_>>()
                .join(", ");
            let hint = skills[0]
                .short_id
                .as_deref()
                .truthy()
                .filter(|_| {
                    crate::utils::build_profile::build_audience().is_internal()
                        && !crate::utils::env_utils::is_env_truthy(
                            crate::utils::process_env::var("IS_DEMO").as_deref(),
                        )
                })
                .map(|first_id| {
                    format!(" · /skill-feedback {first_id} 1=wrong 2=noisy 3=good [comment]")
                })
                .unwrap_or_default();
            line(vec![
                bold(&theme, skills.len()),
                dim(
                    &theme,
                    format!(
                        " relevant {}: {names}{hint}",
                        plural(skills.len(), "skill", None)
                    ),
                ),
            ])
        }
        // CC `:268-279`.
        Some(Attachment::DynamicSkill {
            skill_names,
            display_path,
            ..
        }) => {
            let count = skill_names.len();
            line(vec![
                dim(&theme, "Loaded "),
                bold(&theme, format!("{count} {}", plural(count, "skill", None))),
                dim(&theme, " from "),
                bold(&theme, display_path),
            ])
        }
        // CC `:217-222`.
        Some(Attachment::NestedMemory { display_path, .. }) => {
            line(vec![dim(&theme, "Loaded "), bold(&theme, display_path)])
        }
        Some(
            Attachment::HookBlockingError { .. }
            | Attachment::HookNonBlockingError { .. }
            | Attachment::HookErrorDuringExecution { .. }
            | Attachment::HookStoppedContinuation { .. }
            | Attachment::HookSystemMessage { .. }
            | Attachment::AsyncHookResponse { .. }
            | Attachment::HookPermissionDecision { .. },
        ) => {
            unreachable!("hook attachments render in the typed branch above")
        }
        Some(Attachment::QueuedCommand { .. }) => {
            unreachable!("queued commands render in the typed branch above")
        }
        Some(Attachment::TeammateMailbox { .. }) => {
            unreachable!("mailbox attachments render in the typed branch above")
        }
        // CC `:339-345`.
        Some(Attachment::McpResource { name, server, .. }) => line(vec![
            dim(&theme, "Read MCP resource "),
            bold(&theme, name),
            dim(&theme, format!(" from {server}")),
        ]),
        // Maps to: CC `:472-491` `TaskStatusMessage`.
        Some(Attachment::TaskStatus {
            task_id,
            task_type,
            status,
            description,
            ..
        }) => {
            // On ant builds a killed task's status is shown in the
            // CoordinatorTaskPanel, so the chat renders it null.
            if crate::utils::build_profile::build_audience().is_internal() && status == "killed" {
                return element! { Fragment }.into_any();
            }
            // Only a teammate's row reads AppState.
            if crate::utils::agent_swarms_enabled::is_agent_swarms_enabled()
                && task_type == "in_process_teammate"
            {
                return element! {
                    TeammateTaskStatus(task_id: task_id, status: status, description: description)
                }
                .into_any();
            }
            element! {
                GenericTaskStatus(status: status, description: description)
            }
            .into_any()
        }
        // CC `:208-216`.
        Some(Attachment::SelectedLinesInIde {
            ide_name,
            line_start,
            line_end,
            display_path,
            ..
        }) => line(vec![
            dim(&theme, "⧉ Selected "),
            bold(
                &theme,
                line_end.saturating_sub(line_start).saturating_add(1),
            ),
            dim(&theme, " lines from "),
            bold(&theme, display_path),
            dim(&theme, format!(" in {ide_name}")),
        ]),
        // CC `:324-329`.
        Some(Attachment::PlanFileReference { plan_file_path, .. }) => line(vec![dim(
            &theme,
            format!(
                "Plan file referenced ({})",
                crate::utils::file::get_display_path(&plan_file_path)
            ),
        )]),
        // CC `:330-336`.
        Some(Attachment::InvokedSkills { skills }) => {
            if skills.is_empty() {
                return element! { Fragment }.into_any();
            }
            let names = skills
                .iter()
                .map(|skill| skill.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            line(vec![dim(&theme, format!("Skills restored ({names})"))])
        }
        // CC's switch has no case for these; `default:` returns null
        // (AttachmentMessage.tsx:452-467).
        Some(
            Attachment::EditedTextFile { .. }
            | Attachment::EditedImageFile { .. }
            | Attachment::OpenedFileInIde { .. }
            | Attachment::TodoReminder { .. }
            | Attachment::TaskReminder { .. }
            | Attachment::OutputStyle { .. }
            | Attachment::PlanMode { .. }
            | Attachment::PlanModeReentry { .. }
            | Attachment::PlanModeExit { .. }
            | Attachment::AutoMode { .. }
            | Attachment::AutoModeExit
            | Attachment::CriticalSystemReminder { .. }
            | Attachment::CommandPermissions { .. }
            | Attachment::AgentMention { .. }
            | Attachment::TokenUsage { .. }
            | Attachment::BudgetUsd { .. }
            | Attachment::OutputTokenUsage { .. }
            | Attachment::StructuredOutput { .. }
            | Attachment::TeamContext { .. }
            | Attachment::HookCancelled { .. }
            | Attachment::HookSuccess { .. }
            | Attachment::HookAdditionalContext { .. }
            | Attachment::VerifyPlanReminder
            | Attachment::MaxTurnsReached { .. }
            | Attachment::CurrentSessionMemory { .. }
            | Attachment::CompactionReminder
            | Attachment::ContextEfficiency
            | Attachment::DateChange { .. }
            | Attachment::UltrathinkEffort { .. }
            | Attachment::DeferredToolsDelta { .. }
            | Attachment::McpInstructionsDelta { .. }
            | Attachment::CompanionIntro { .. }
            | Attachment::BagelConsole { .. }
            // Both arms of `agent_listing_delta` returned above; this keeps
            // the match exhaustive without reintroducing it as null-rendering.
            | Attachment::AgentListingDelta { .. }
            | Attachment::Unknown(_),
        ) => element! { Fragment }.into_any(),
        Some(
            Attachment::SkillListing { .. }
            | Attachment::TeammateShutdownBatch { .. }
            | Attachment::RelevantMemories { .. }
            | Attachment::Diagnostics { .. },
        ) => {
            unreachable!("handled above")
        }
        None => element! { Fragment }.into_any(),
    }
}

#[derive(Default, Props)]
struct TaskStatusProps {
    task_id: String,
    status: String,
    description: String,
}

/// Maps to: CC `AttachmentMessage.tsx:493-515` `GenericTaskStatus`.
#[component]
fn GenericTaskStatus(props: &TaskStatusProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let status_text = match props.status.as_str() {
        "completed" => "completed in background",
        "killed" => "stopped",
        "running" => "still running in background",
        other => other,
    };
    circle_row(
        &theme,
        vec![
            dim(&theme, "Task \""),
            bold(&theme, &props.description),
            dim(&theme, format!("\" {status_text}")),
        ],
    )
}

/// Maps to: CC `AttachmentMessage.tsx:517-546` `TeammateTaskStatus`.
#[component]
fn TeammateTaskStatus(props: &TaskStatusProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let task_id = props.task_id.clone();
    let identity = crate::state::app_state::use_app_state(&mut hooks, move |state| {
        state
            .tasks
            .get(&task_id)
            .and_then(|task| {
                crate::tasks::in_process_teammate_task::is_in_process_teammate_task(task)
            })
            .map(|task| {
                (
                    task.identity.agent_name.clone(),
                    task.identity.color.clone(),
                )
            })
    });
    // CC `:525-528`: not in the store yet, or another type of task.
    let Some((agent_name, color)) = identity else {
        return element! {
            GenericTaskStatus(status: props.status.clone(), description: props.description.clone())
        }
        .into_any();
    };
    let theme = hooks.use_context::<Theme>();
    let agent_color = crate::utils::iocraft_color::to_iocraft_color(color.as_deref(), *theme);
    let status_text = match props.status.as_str() {
        "completed" => "shut down gracefully",
        other => other,
    };
    circle_row(
        &theme,
        vec![
            dim(&theme, "Teammate "),
            MixedTextContent::new(format!("@{agent_name}"))
                .color(agent_color)
                .weight(Weight::Bold),
            dim(&theme, format!(" {status_text}")),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::EnvVarGuard;

    #[test]
    fn teammate_mailbox_renders_each_visible_message_like_official() {
        // CC AttachmentMessage.tsx:74-131: a task assignment row.
        let _guard = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        let _teams = EnvVarGuard::set("CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS", "1");
        let messages = vec![crate::utils::attachments::TeammateMailboxMessage {
            from: "lead".to_string(),
            text: serde_json::json!({"type": "task_assignment", "taskId": "7", "subject": "Review", "assignedBy": ""})
                .to_string(),
            timestamp: "t".to_string(),
            color: Some("green".to_string()),
            summary: None,
        }];
        let compact = element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                View(width: 80u32) {
                    AttachmentMessage(
                        attachment: Some(Attachment::TeammateMailbox { messages }),
                        add_margin: false,
                        verbose: false,
                        is_transcript_mode: false,
                    )
                }
            }
        }
        .render(Some(80))
        .to_string();
        // `parsedMsg.assignedBy || msg.from`: the empty string falls back.
        assert!(
            compact.contains(&format!(
                "  {} Task assigned: #7 - Review (from lead)",
                crate::constants::figures::BLACK_CIRCLE
            )),
            "{compact}"
        );
    }
}
