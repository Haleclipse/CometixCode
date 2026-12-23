//! Maps to: CC `components/Message.tsx`.
//! Dispatches typed transcript messages to the concrete renderers under
//! `components/messages/`.

use super::compact_summary::{
    CompactSummary, CompactSummaryDirection, CompactSummaryMetadata, CompactSummaryScreen,
};
use super::messages::*;
use super::messages_list::MessageLookups;
use crate::components::shell::ExpandShellOutputProvider;
use crate::types::message::{RenderableMessage, RenderableMessageKind, SystemMessage};
use iocraft::prelude::*;
use std::collections::HashSet;
use std::sync::Arc;

#[derive(Default, Props)]
pub struct MessageProps {
    pub message: RenderableMessage,
    pub add_margin: bool,
    pub can_animate: bool,
    pub verbose: bool,
    pub is_transcript_mode: bool,
    /// @cometix offset: no CC counterpart. Carriers for the two display
    /// preferences (expand thinking, expand read/search groups), threaded the
    /// way CC threads `verbose`.
    pub expand_thinking: bool,
    pub expand_collapsed_read_search: bool,
    /// Maps to: CC `Message.tsx` `inProgressToolUseIDs` / `lookups` props, the
    /// two inputs `AssistantToolUseMessage.tsx:120-121` derives a tool use's
    /// queued/running/resolved state from.
    pub in_progress_tool_use_ids: Arc<HashSet<String>>,
    pub lookups: Option<Arc<MessageLookups>>,
    /// Maps to: CC `Message.tsx:62` `tools: Tools` (destructured at `:87`) —
    /// the live main-loop pool arriving from `MessageRow.tsx:201`. Forwarded on
    /// to `GroupedToolUseContent` (`:250`) and `CollapsedReadSearchContent`
    /// (`:275`); CC also hands it to `UserMessage` (`:121`) and
    /// `AssistantMessage` (`:175`), which this port's counterparts do not
    /// consume yet.
    pub tools: Arc<Vec<crate::types::tools::Tool>>,
    /// Maps to: CC `Message.tsx:74` `isActiveCollapsedGroup`, computed by
    /// `MessageRow.tsx:142-147` and handed to `CollapsedReadSearchContent` as
    /// `isActiveGroup` (`:277`).
    pub is_active_collapsed_group: bool,
    /// Maps to: CC `Message.tsx:75` `isUserContinuation`: the row above is
    /// also a user message.
    pub is_user_continuation: bool,
    /// Maps to: CC `Message.tsx:77` `lastThinkingBlockId` — on the transcript
    /// screen, the one thinking block left visible (`Messages.tsx:455-481`);
    /// `None` hides none.
    pub last_thinking_block_id: Option<String>,
    /// Maps to: CC `Message.tsx:79` `latestBashOutputUUID` — the latest `!`
    /// command output (`Messages.tsx:483-506`).
    pub latest_bash_output_uuid: Option<String>,
}

#[component]
pub fn Message(props: &MessageProps) -> impl Into<AnyElement<'static>> {
    match &props.message.kind {
        RenderableMessageKind::User { message } => {
            let content = render_user(
                message,
                props.add_margin,
                props.verbose,
                props.is_transcript_mode,
                props.is_user_continuation,
                props.lookups.as_ref(),
            );
            // Check if this message is the latest bash output - if so, wrap content
            // with provider so OutputLine can show full output via context
            // (CC `Message.tsx:165-188`).
            if props.latest_bash_output_uuid.as_deref() == Some(props.message.uuid.as_str()) {
                element! {
                    ExpandShellOutputProvider {
                        #(Some(content))
                    }
                }
                .into_any()
            } else {
                content
            }
        }
        RenderableMessageKind::Assistant { message } => render_assistant(
            &props.message.uuid,
            message,
            props.add_margin,
            props.can_animate,
            props.verbose,
            props.is_transcript_mode,
            props.expand_thinking,
            &props.in_progress_tool_use_ids,
            props.lookups.as_ref(),
            props.last_thinking_block_id.as_deref(),
        ),
        // System and attachment rows get the box CC's stand in.
        // `MessageRow.tsx:224` wraps a row in OffscreenFreeze's `<Box>` alone,
        // whose default direction is `row`, so each is only as wide as its
        // content: a dismissed command's echo and a prompt queued mid-turn
        // paint their background to one cell past the text. User and assistant
        // rows have `Message.tsx:115` / `:169`'s full-width column in between.
        // `message_row.rs` stretches every row in a column. Grouped and
        // collapsed rows stay in it: they paint nothing the width shows, and
        // taffy's automatic minimum width, which Yoga lacks, would let one
        // unwrapped line widen the lines that wrap beside it.
        RenderableMessageKind::System(message) => element! {
            View(flex_direction: FlexDirection::Row) {
                #(Some(render_system(
                    message,
                    props.add_margin,
                    props.verbose,
                    props.is_transcript_mode,
                )))
            }
        }
        .into_any(),
        RenderableMessageKind::Attachment(attachment) => element! {
            View(flex_direction: FlexDirection::Row) {
                AttachmentMessage(
                    attachment: Some(attachment.clone()),
                    add_margin: props.add_margin,
                    verbose: props.verbose,
                    is_transcript_mode: props.is_transcript_mode,
                )
            }
        }
        .into_any(),
        // Maps to: CC `Messages.tsx:590` — progress messages are filtered out
        // before the render list, so `Message.tsx` has no 'progress' branch at
        // all. This arm exists because Rust's match must be total; a progress
        // message that reaches a direct `Message` mount renders nothing.
        RenderableMessageKind::Progress { .. } => element! { View(height: 0u32) {} }.into_any(),
        RenderableMessageKind::GroupedToolUse(message) => element! {
            GroupedToolUseContent(
                message: Some(message.clone()),
                add_margin: props.add_margin,
                in_progress_tool_use_ids: Arc::clone(&props.in_progress_tool_use_ids),
                lookups: props.lookups.clone(),
                // CC `Message.tsx:253` forwards `MessageRow`'s `shouldAnimate`;
                // `can_animate` IS that value here (`message_row.rs:118-119`).
                should_animate: props.can_animate,
                // CC `Message.tsx:250` `tools={tools}`.
                tools: Arc::clone(&props.tools),
            )
        }
        .into_any(),
        // CC `Message.tsx:263-279`.
        RenderableMessageKind::CollapsedReadSearch(message) => element! {
            CollapsedReadSearchContent(
                message: Some(message.clone()),
                add_margin: props.add_margin,
                in_progress_tool_use_ids: Arc::clone(&props.in_progress_tool_use_ids),
                should_animate: props.can_animate,
                verbose: props.verbose,
                is_transcript_mode: props.is_transcript_mode,
                expand_by_default: props.expand_collapsed_read_search,
                tools: Arc::clone(&props.tools),
                lookups: props.lookups.clone(),
                is_active_group: props.is_active_collapsed_group,
            )
        }
        .into_any(),
    }
}

/// Maps to: CC `Message.tsx:140-193` (`case 'user'`) + the `UserMessage`
/// per-block switch (`Message.tsx:284-352`).
///
/// The row carries the real `UserMessage`; discrimination happens HERE, per
/// content block, exactly where CC performs it: `Message.tsx:170` maps
/// `message.message.content` and this maps `content.iter()`
/// (`normalize_messages` guarantees one block per row, so the map renders the
/// same output as the retired `block_index` single-block path). The
/// content-pattern layer (xml-tag if-chain) lives in `UserTextMessage`
/// (CC `UserTextMessage.tsx:48-189`); the tool-result dispatch
/// (lookups + content-prefix) lives in `UserToolResultMessage`
/// (CC `UserToolResultMessage.tsx:43-90`).
fn render_user(
    message: &crate::types::message::UserMessage,
    add_margin: bool,
    verbose: bool,
    is_transcript_mode: bool,
    is_user_continuation: bool,
    lookups: Option<&Arc<MessageLookups>>,
) -> AnyElement<'static> {
    use crate::types::message::UserContent;
    // CC Message.tsx:141-148: isCompactSummary renders the CompactSummary
    // screen before any block dispatch.
    if message.is_compact_summary {
        let content = crate::utils::messages::get_user_message_text(message).unwrap_or_default();
        return element! {
            CompactSummary(
                text_content: content,
                screen: if is_transcript_mode {
                    CompactSummaryScreen::Transcript
                } else {
                    CompactSummaryScreen::Main
                },
                // L1: project the existing render props from the original message,
                // as CC Message.tsx:143-147 forwards the complete message envelope.
                metadata: message.summarize_metadata.as_ref().map(|metadata| CompactSummaryMetadata {
                    messages_summarized: metadata.messages_summarized.unwrap_or_default(),
                    direction: if metadata.direction.as_deref() == Some("up_to") {
                        CompactSummaryDirection::UpTo
                    } else {
                        CompactSummaryDirection::From
                    },
                    user_context: metadata.user_context.clone().filter(|context| !context.is_empty()),
                }),
            )
        }
        .into_any();
    }
    // CC Message.tsx:149-164 precomputes imageIndices from imagePasteIds by
    // image position (`id ?? imagePosition`, where the fallback is the
    // 1-based position after increment).
    let mut image_indices: Vec<u32> = Vec::with_capacity(message.content.len());
    let mut image_position: u32 = 0;
    for param in &message.content {
        if matches!(
            param,
            UserContent::Image { .. }
                | UserContent::MetaImage { .. }
                | UserContent::RawImage { .. }
        ) {
            let id = message
                .image_paste_ids
                .as_ref()
                .and_then(|ids| ids.get(image_position as usize))
                .copied();
            image_position += 1;
            image_indices.push(id.unwrap_or(image_position));
        } else {
            image_indices.push(image_position);
        }
    }
    // CC Message.tsx:168-187: the per-block map inside a full-width column.
    let blocks: Vec<AnyElement<'static>> = message
        .content
        .iter()
        .enumerate()
        .map(|(index, block)| match block {
            UserContent::Text(text) => element! {
                // CC Message.tsx:321 hands message.planContent to
                // UserTextMessage, which renders it before any tag dispatch
                // (UserTextMessage.tsx:53).
                UserTextMessage(
                    content: text.clone(),
                    plan_content: message.plan_content.clone(),
                    add_margin: add_margin,
                    verbose: verbose,
                    is_transcript_mode: is_transcript_mode,
                    // CC `Message.tsx:323` `timestamp={message.timestamp}`,
                    // the envelope's ISO string.
                    timestamp: Some(
                        message
                            .timestamp
                            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                    ),
                )
            }
            .into_any(),
            UserContent::MetaText(_)
            | UserContent::MetaImage { .. }
            | UserContent::RawImage { is_meta: true, .. }
            | UserContent::MetaDocument { .. }
            | UserContent::RawBlock { is_meta: true, .. } => {
                // CC hides isMeta user messages in the render-list filter
                // (Messages.tsx:597 shouldShowUserMessage,
                // utils/messages.ts:4663); rows that still reach the renderer
                // render nothing.
                element! { View(height: 0u32) {} }.into_any()
            }
            UserContent::Image { .. } | UserContent::RawImage { is_meta: false, .. } => {
                // If previous message is user (text or image), this is a
                // continuation - use connector. Otherwise this image starts a
                // new user turn - use margin (CC `Message.tsx:326-334`).
                element! {
                    UserImageMessage(
                        image_id: Some(image_indices[index]),
                        add_margin: add_margin && !is_user_continuation,
                    )
                }
                .into_any()
            }
            UserContent::Document { .. } | UserContent::RawBlock { is_meta: false, .. } => {
                // CC `UserMessage`'s switch has only `text`, `image` and
                // `tool_result` arms — any other block's default returns
                // undefined (Message.tsx:349-351).
                element! { View(height: 0u32) {} }.into_any()
            }
            UserContent::ToolResult(tool_result) => {
                // CC UserToolResultMessage.tsx:43 resolves the tool via
                // lookups (useGetToolFromMessages) — the row does not store
                // the tool name.
                let tool_use_row = lookups.and_then(|l| {
                    l.tool_use_by_tool_use_id
                        .get(tool_result.tool_use_id.0.as_str())
                });
                let tool_name = tool_use_row
                    .and_then(|row| crate::components::message_row::assistant_tool_use_name(row))
                    .unwrap_or_default();
                let tool_input = tool_use_row
                    .and_then(|row| crate::components::message_row::assistant_tool_use_input(row));
                // Maps to: CC `progressMessagesForMessage` resolved from the
                // lookups for the paired tool_use.
                let progress_messages = lookups
                    .and_then(|l| {
                        l.progress_messages_by_tool_use_id
                            .get(tool_result.tool_use_id.0.as_str())
                    })
                    .cloned()
                    .unwrap_or_default();
                element! {
                    UserToolResultMessage(
                        tool_name: tool_name,
                        content: tool_result.content.clone(),
                        tool_use_id: tool_result.tool_use_id.0.clone(),
                        is_error: tool_result.is_error,
                        tool_use_result: tool_result.tool_use_result.clone(),
                        tool_input: tool_input,
                        progress_messages: progress_messages,
                        lookups: lookups.cloned(),
                        verbose: verbose,
                        is_transcript_mode: is_transcript_mode,
                    )
                }
                .into_any()
            }
        })
        .collect();
    element! {
        View(flex_direction: FlexDirection::Column, width: 100pct) {
            #(blocks)
        }
    }
    .into_any()
}

/// Maps to: CC `Message.tsx:113-139` (`case 'assistant'`) +
/// `AssistantMessageBlock`'s per-block switch (`:415-489`).
///
/// The row carries the real `AssistantMessage`; discrimination happens HERE,
/// per content block, exactly where CC performs it: `Message.tsx:116` maps
/// `message.message.content` and this maps `content.iter()`
/// (`normalize_messages` guarantees one real block per row, so the map renders
/// the same output as the retired `block_index` single-block path). The
/// `MessageIdentity` sibling is Rust's out-of-band carrier for CC's envelope
/// fields — not a CC content block — and is skipped, exactly as the old
/// single-block path skipped it implicitly.
fn render_assistant(
    row_uuid: &str,
    message: &crate::types::message::AssistantMessage,
    add_margin: bool,
    can_animate: bool,
    verbose: bool,
    is_transcript_mode: bool,
    expand_thinking: bool,
    in_progress_tool_use_ids: &HashSet<String>,
    lookups: Option<&Arc<MessageLookups>>,
    last_thinking_block_id: Option<&str>,
) -> AnyElement<'static> {
    // CC Message.tsx:115-138: the per-block map inside a full-width column.
    let blocks: Vec<AnyElement<'static>> = assistant_content_blocks(message)
        .enumerate()
        .map(|(index, block)| {
            render_assistant_block(
                block,
                row_uuid,
                index,
                add_margin,
                can_animate,
                verbose,
                is_transcript_mode,
                expand_thinking,
                in_progress_tool_use_ids,
                lookups,
                last_thinking_block_id,
            )
        })
        .collect();
    element! {
        View(flex_direction: FlexDirection::Column, width: 100pct) {
            #(blocks)
        }
    }
    .into_any()
}

/// The blocks of CC's `message.message.content`: the `MessageIdentity` sibling
/// is Rust's carrier for CC's envelope fields, not a content block.
pub(crate) fn assistant_content_blocks(
    message: &crate::types::message::AssistantMessage,
) -> impl Iterator<Item = &crate::types::message::AssistantContent> {
    message.content.iter().filter(|block| {
        !matches!(
            block,
            crate::types::message::AssistantContent::MessageIdentity(_)
        )
    })
}

/// Maps to: CC `Message.tsx:133` `thinkingBlockId={`${message.uuid}:${index}`}`.
pub(crate) fn thinking_block_id(row_uuid: &str, index: usize) -> String {
    format!("{row_uuid}:{index}")
}

/// Maps to: CC `Message.tsx:489-497` `hasThinkingContent` — the rows whose
/// memo compares `lastThinkingBlockId` (`MessageRow.tsx:333-341`).
pub(crate) fn has_thinking_content(message: &RenderableMessage) -> bool {
    let RenderableMessageKind::Assistant { message } = &message.kind else {
        return false;
    };
    message.content.iter().any(|block| {
        matches!(
            block,
            crate::types::message::AssistantContent::Thinking { .. }
                | crate::types::message::AssistantContent::RedactedThinking { .. }
        )
    })
}

/// Maps to: CC `AssistantMessageBlock` (`Message.tsx:415-489`) — the switch
/// on `param.type`.
#[allow(clippy::too_many_arguments)]
fn render_assistant_block(
    block: &crate::types::message::AssistantContent,
    row_uuid: &str,
    block_index: usize,
    add_margin: bool,
    can_animate: bool,
    verbose: bool,
    is_transcript_mode: bool,
    expand_thinking: bool,
    in_progress_tool_use_ids: &HashSet<String>,
    lookups: Option<&Arc<MessageLookups>>,
    last_thinking_block_id: Option<&str>,
) -> AnyElement<'static> {
    use crate::types::message::AssistantContent;

    match block {
        AssistantContent::Text(text) => element! {
            AssistantTextMessage(
                content: text.clone(),
                add_margin: add_margin,
                should_show_dot: true,
                verbose: verbose,
            )
        }
        .into_any(),
        AssistantContent::Thinking(crate::types::message::ThinkingBlockParam {
            thinking: text,
            ..
        }) => {
            // CC `:453-462`: on the transcript screen only the last thinking
            // block shows.
            let is_last_thinking = last_thinking_block_id
                .is_none_or(|last| last == thinking_block_id(row_uuid, block_index));
            element! {
                AssistantThinkingMessage(
                    content: text.clone(),
                    // The per-row `expanded` seam died with `AssistantMessageKind`
                    // — every constructor wrote false. CC drives expansion from
                    // verbose/transcript mode.
                    expanded: false,
                    add_margin: add_margin,
                    verbose: verbose,
                    is_transcript_mode: is_transcript_mode,
                    expand_by_default: expand_thinking,
                    hide_in_transcript: is_transcript_mode && !is_last_thinking,
                )
            }
            .into_any()
        }
        // CC `Message.tsx:444-447`: the placeholder shows only in transcript
        // mode or verbose. The authorized deviation that shows thinking on the
        // main screen (expanded by default, a collapsed hint when turned off)
        // is about thinking text, which this block has none of.
        AssistantContent::RedactedThinking { .. } if !is_transcript_mode && !verbose => {
            element! { View }.into_any()
        }
        AssistantContent::RedactedThinking { .. } => element! {
            AssistantRedactedThinkingMessage(add_margin: add_margin)
        }
        .into_any(),
        AssistantContent::ToolUse(tool_use) => {
            let tool_use_id = if tool_use.id.0.is_empty() {
                row_uuid.to_string()
            } else {
                tool_use.id.0.clone()
            };
            // CC's AssistantToolUseMessage receives the raw ToolUseBlockParam
            // and derives everything else; the summary is render-time work.
            let description =
                crate::components::messages::assistant_tool_use_message::render_tool_use_message(
                    tool_use.name.as_str(),
                    &tool_use.input,
                    crate::components::messages::user_tool_result_message::utils::ToolRenderOptions::default(),
                )
                .unwrap_or_default();
            // Maps to: CC `AssistantToolUseMessage.tsx:96`
            // `isTransparentWrapper: tool.isTransparentWrapper?.() ?? false` —
            // a render-time tool lookup, not a message type. The lookup happens
            // here rather than in the component because the component receives
            // the display name, not `param.name`.
            let is_transparent_wrapper =
                crate::services::tools::tool_execution::find_tool_call(tool_use.name.as_str())
                    .is_some_and(crate::tool::ToolCall::is_transparent_wrapper);
            // CC's AssistantToolUseMessage receives the raw `param.name` and
            // projects the user-facing name itself
            // (`AssistantToolUseMessage.tsx` `tool.userFacingName(...)`); the
            // component's by-tool-name dispatches (path links, per-tool
            // summaries, nonvisual checks) all match the canonical name, so
            // pre-projecting here made every non-Read file tool miss them and
            // fall back to generic rendering.
            element! {
                AssistantToolUseMessage(
                    tool_use_id: Some(tool_use_id.clone()),
                    tool_name: tool_use.name.clone(),
                    input: Some(tool_use.input.clone()),
                    description: description,
                    // CC `AssistantToolUseMessage.tsx:120-121` — derived from
                    // the live set plus lookups, never read off the row.
                    status: Some(derive_tool_use_status(
                        Some(tool_use_id.as_str()),
                        in_progress_tool_use_ids,
                        lookups.map(Arc::as_ref),
                    )),
                    add_margin: add_margin,
                    can_animate: can_animate,
                    // Maps to: CC `MessageRow.tsx:154-155`
                    // `getProgressMessagesFromLookup(msg, lookups)`.
                    progress_messages: lookups
                        .and_then(|lookups| {
                            lookups.progress_messages_by_tool_use_id.get(tool_use_id.as_str())
                        })
                        .cloned()
                        .unwrap_or_default(),
                    // CC `Message.tsx:429` `lookups={lookups}`.
                    lookups: lookups.cloned(),
                    is_transparent_wrapper: is_transparent_wrapper,
                    verbose: verbose,
                    is_transcript_mode: is_transcript_mode,
                    // Maps to: CC `Message.tsx:129`
                    // `inProgressToolCallCount={inProgressToolUseIDs.size}`.
                    in_progress_tool_call_count: Some(in_progress_tool_use_ids.len()),
                )
            }
            .into_any()
        }
        // CC `Message.tsx:467` dispatches on the content union; only the plain
        // result has text to show, and redacted/error render nothing here.
        AssistantContent::Advisor { content, .. } => match content.text() {
            Some(text) => element! {
                AdvisorMessage(content: text.to_string(), add_margin: add_margin)
            }
            .into_any(),
            None => element! { Fragment }.into_any(),
        },
        // Maps to: CC `AssistantMessageBlock`'s default arm — server tool
        // blocks without an advisor projection render nothing (`Message.tsx:
        // 481-489` logs and returns null). The identity arm is totality only:
        // `render_assistant` filters the out-of-band block before the map.
        AssistantContent::ServerToolUse(_)
        | AssistantContent::WebSearchToolResult { .. }
        | AssistantContent::Raw(_)
        | AssistantContent::MessageIdentity(_) => element! { View(height: 0u32) {} }.into_any(),
    }
}

/// Maps to: CC `Message.tsx:194-245` `case 'system'` (compact/microcompact/
/// local_command special cases) composed with `SystemTextMessage.tsx`'s
/// subtype ladder — the renderer discriminates on the model union directly
/// (batch D1).
fn render_system(
    message: &SystemMessage,
    add_margin: bool,
    verbose: bool,
    is_transcript_mode: bool,
) -> AnyElement<'static> {
    match message {
        // CC `Message.tsx:195-202`.
        SystemMessage::CompactBoundary { .. } => element! { CompactBoundaryMessage }.into_any(),
        // CC `Message.tsx:204-207`: renders null.
        SystemMessage::MicrocompactBoundary { .. } => element! {
            View(height: 0u32) {}
        }
        .into_any(),
        // CC Message.tsx:228-237: local_command system rows render through
        // UserTextMessage (same tag dispatch as user text). They are history
        // entries; normalizeMessagesForAPI sends them to the model as user
        // text (`messages.ts:2059-2093`).
        SystemMessage::LocalCommand { content, .. } => element! {
            UserTextMessage(
                content: content.clone(),
                add_margin: add_margin,
                verbose: verbose,
                is_transcript_mode: is_transcript_mode,
            )
        }
        .into_any(),
        // CC `Message.tsx:238-245`: every other subtype goes to
        // `SystemTextMessage`, whose subtype ladder (`SystemTextMessage.tsx:
        // 54-172`) lives with it.
        _ => element! {
            SystemTextMessage(
                message: Some(message.clone()),
                add_margin: add_margin,
                verbose: verbose,
                is_transcript_mode: is_transcript_mode,
            )
        }
        .into_any(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CC `Message.tsx:444-447`: a `redacted_thinking` block renders its
    /// `✻ Thinking…` placeholder only in transcript mode or verbose; on the
    /// main screen it renders nothing, not even its margin (CC puts margins on
    /// children so a null row leaves no blank line, `MessageRow.tsx:226-229`).
    /// Every row in the list renders with `add_margin`, as here.
    #[test]
    fn redacted_thinking_shows_only_in_transcript_or_verbose_like_official() {
        let row = RenderableMessage::assistant_block(
            "redacted",
            crate::types::message::AssistantContent::RedactedThinking {
                data: "opaque".to_string(),
            },
        );
        let render = |verbose: bool, is_transcript_mode: bool| {
            element! {
                ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                    Message(
                        message: row.clone(),
                        add_margin: true,
                        verbose: verbose,
                        is_transcript_mode: is_transcript_mode,
                    )
                }
            }
            .render(Some(80))
        };

        assert_eq!(render(false, false).height(), 0);
        for (verbose, is_transcript_mode) in [(true, false), (false, true)] {
            let canvas = render(verbose, is_transcript_mode);
            assert_eq!(canvas.height(), 2, "the margin line and the placeholder");
            assert!(canvas.to_string().contains("✻ Thinking…"));
        }
    }

    /// CC `MessageRow.tsx:224` leaves a row in OffscreenFreeze's row `<Box>`,
    /// so a system or attachment row is as wide as its content and paints its
    /// background to one cell past the text; a user row has
    /// `Message.tsx:169`'s full-width column in between.
    #[test]
    fn only_user_rows_paint_their_background_across_the_line_like_official() {
        let painted = |row: RenderableMessage| {
            let canvas = element! {
                ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                    crate::state::app_state::AppStateProvider(
                        children: crate::state::app_state::ProviderChildren::new(move || element! {
                            View(width: 40u32, flex_direction: FlexDirection::Column) {
                                Message(message: row.clone())
                            }
                        }.into_any()),
                    )
                }
            }
            .render(Some(40));
            (0..40)
                .filter(|column| {
                    canvas
                        .cell(*column, 0)
                        .is_some_and(|cell| cell.background_color.is_some())
                })
                .count()
        };
        let echo = crate::utils::messages::format_command_input_tags("theme", "");
        assert_eq!(
            painted(RenderableMessage {
                uuid: "echo".to_string(),
                kind: RenderableMessageKind::System(SystemMessage::local_command(echo.clone())),
            }),
            "❯ /theme".chars().count() + 1
        );
        assert_eq!(painted(RenderableMessage::user("typed", echo)), 40);
        let queued = serde_json::from_value::<crate::types::message::Attachment>(
            serde_json::json!({ "type": "queued_command", "prompt": "hello there" }),
        )
        .expect("a queued command attachment");
        assert_eq!(
            painted(RenderableMessage {
                uuid: "queued".to_string(),
                kind: RenderableMessageKind::Attachment(queued),
            }),
            "❯ hello there".chars().count() + 1
        );
    }
}
