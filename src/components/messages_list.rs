//! Maps to: CC `components/Messages.tsx`.
//! `messages_list.rs` is the documented L1 filename required because Rust's
//! `components/messages/` module directory already occupies `messages`.
//! The exported component keeps the official `Messages` name and owns only the
//! renderable message list; concrete variants dispatch through `MessageRow` →
//! `Message` → `components/messages/*`.

use super::design_system::divider::Divider;
use super::logo_v2::logo_v2::Logo;
use super::message_row::{MessageRow, message_row_static_memo_key};
use super::messages::{AssistantThinkingMessage, StreamingAssistantTextMessage};
use super::status_notices::StatusNotices;
use crate::components::offscreen_freeze::OffscreenFreeze;
use crate::screens::repl::Screen;
use crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult;
use crate::utils::classifier_approvals::{ClassifierApprovalsState, ClassifierChecking};
use crate::utils::collapse_read_search::collapse_read_search_groups;
use crate::utils::debug::component_profile_enabled;
use crate::utils::theme::ThemeName;
use iocraft::prelude::*;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::types::message::{
    Attachment, GroupedToolUseMessage, RenderableMessage, RenderableMessageKind, SystemMessage,
    ToolUseProgressMessage,
};
#[cfg(test)]
use crate::types::message::{
    CollapsedReadSearchEntry, CollapsedReadSearchGroup, RelevantMemory, StopHookInfo,
};

/// Rust-side subset of official `buildMessageLookups(...)` output.
/// It precomputes the relationships already represented in `RenderableMessage`:
/// tool_use ⇄ tool_result, progress snapshots by tool-use id, resolved/errored
/// tool IDs, and resolved hook counts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MessageLookups {
    pub sibling_tool_use_ids: HashMap<String, BTreeSet<String>>,
    pub progress_messages_by_tool_use_id: HashMap<String, Vec<ToolUseProgressMessage>>,
    pub tool_use_by_tool_use_id: HashMap<String, RenderableMessage>,
    pub tool_result_by_tool_use_id: HashMap<String, RenderableMessage>,
    pub resolved_hook_counts: HashMap<String, HashMap<String, usize>>,
    pub normalized_message_count: usize,
    pub resolved_tool_use_ids: BTreeSet<String>,
    pub errored_tool_use_ids: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
/// Maps to: CC `Messages.tsx#SliceAnchor`.
pub(crate) struct SliceAnchor {
    uuid: String,
    idx: usize,
}

/// iocraft L1 memo payload for CC `MessagesImpl`'s expensive `useMemo` block.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MessagesPreparedPipeline {
    pub collapsed: Arc<Vec<RenderableMessage>>,
    pub lookups: Arc<MessageLookups>,
    pub has_truncated_messages: bool,
    pub hidden_message_count: usize,
}

/// Maps to: CC `Messages.tsx:460-480`, the backward search inside
/// `lastThinkingBlockId` over `normalizedMessages` (`:436-439`, empty
/// messages filtered out): the current turn's last thinking block as
/// `${uuid}:${index}`, `"no-thinking"` when a user message that holds no
/// tool_result — the previous turn — comes first, or `None` when there is
/// neither.
///
/// Seam: a tool's `newMessages` (a Skill's body, a Read's file metadata —
/// meta user messages without a tool_result) are in CC's array and end the
/// search there. This port puts them in the history as model-only entries
/// with no render row (`HistoryEntry::ModelOnly`), so they are not in these
/// rows and the search passes them; a resumed session has them as rows.
pub(crate) fn last_thinking_block_in_turn(normalized: &[RenderableMessage]) -> Option<String> {
    use crate::types::message::{AssistantContent, Message, UserContent};
    for row in normalized.iter().rev() {
        match &row.kind {
            RenderableMessageKind::Assistant { message } => {
                let blocks: Vec<_> =
                    crate::components::message::assistant_content_blocks(message).collect();
                if let Some(index) = blocks
                    .iter()
                    .rposition(|block| matches!(block, AssistantContent::Thinking { .. }))
                {
                    return Some(crate::components::message::thinking_block_id(
                        &row.uuid, index,
                    ));
                }
            }
            RenderableMessageKind::User { message } => {
                // A message holding a tool_result is never empty, so it is
                // passed over before the emptiness check needs a copy.
                if message
                    .content
                    .iter()
                    .any(|block| matches!(block, UserContent::ToolResult(_)))
                {
                    continue;
                }
                // CC's `normalizedMessages` drops what `isNotEmptyMessage`
                // rejects — the tool-use interrupt marker among them — so the
                // search passes over it (the rows here are not filtered).
                if !crate::utils::messages::is_not_empty_message(&Message::User(message.clone())) {
                    continue;
                }
                return Some("no-thinking".to_string());
            }
            _ => {}
        }
    }
    None
}

/// The memo-key stand-in for a `StreamingThinking`: CC compares the object by
/// reference, and every capture takes its own `streamingEndedAt`, so the end
/// time and the text length tell captures apart without copying the text.
pub(crate) fn streaming_thinking_memo_key(
    streaming_thinking: Option<&crate::utils::messages::StreamingThinking>,
) -> Option<(bool, Option<u64>, usize)> {
    streaming_thinking.map(|thinking| {
        (
            thinking.is_streaming,
            thinking.streaming_ended_at,
            thinking.thinking.len(),
        )
    })
}

/// Maps to: CC `Messages.tsx:441-449` `isStreamingThinkingVisible` — while
/// streaming, or for 30s after it ended.
pub(crate) fn is_streaming_thinking_visible(
    streaming_thinking: Option<&crate::utils::messages::StreamingThinking>,
    now_ms: u64,
) -> bool {
    let Some(streaming_thinking) = streaming_thinking else {
        return false;
    };
    if streaming_thinking.is_streaming {
        return true;
    }
    streaming_thinking
        .streaming_ended_at
        .is_some_and(|ended_at| now_ms.saturating_sub(ended_at) < STREAMING_THINKING_VISIBLE_MS)
}

/// Maps to: CC `Messages.tsx:446` / `REPL.tsx:1269` — how long a finished
/// streaming thinking block stays on the transcript screen.
pub(crate) const STREAMING_THINKING_VISIBLE_MS: u64 = 30_000;

/// Maps to: CC `Messages.tsx:455-481` `lastThinkingBlockId`.
pub(crate) fn last_thinking_block_id(
    hide_past_thinking: bool,
    is_streaming_thinking_visible: bool,
    normalized: &[RenderableMessage],
) -> Option<String> {
    if !hide_past_thinking {
        return None;
    }
    // CC `:457-458`: an id no completed block matches, hiding them all.
    if is_streaming_thinking_visible {
        return Some("streaming".to_string());
    }
    last_thinking_block_in_turn(normalized)
}

/// Borrow-preserving Rust view over CC `computeSliceStart(...)`'s suffix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MessagesRenderSlice {
    pub messages: Arc<Vec<RenderableMessage>>,
    pub start: usize,
    pub end: usize,
}

impl MessagesRenderSlice {
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.end.saturating_sub(self.start)
    }

    #[cfg(test)]
    pub fn iter(&self) -> impl Iterator<Item = &RenderableMessage> {
        self.messages[self.start..self.end].iter()
    }
}

/// Maps to: CC `Messages.tsx#MAX_MESSAGES_WITHOUT_VIRTUALIZATION`.
const MAX_MESSAGES_WITHOUT_VIRTUALIZATION: usize = 200;
/// Maps to: CC `MAX_MESSAGES_TO_SHOW_IN_TRANSCRIPT_MODE`.
const MAX_MESSAGES_TO_SHOW_IN_TRANSCRIPT_MODE: usize = 30;
const MESSAGE_CAP_STEP: usize = 50;

/// True for the `compact_boundary` system row CC slices history at.
use crate::utils::messages::is_compact_boundary_row;
// `is_meta`, CC's envelope `isMeta` on a user row.
use crate::utils::messages::UserMessageCarrier as _;

/// Maps to: CC `Messages.tsx:579-584`.
///
/// ```text
/// verbose || isFullscreenEnvEnabled()
///   ? normalizedMessages
///   : getMessagesAfterCompactBoundary(normalizedMessages, { includeSnipped: true })
/// ```
///
/// The history array keeps every pre-compact row — CC appends the post-compact
/// block rather than replacing the array — and hiding is a render-time slice.
/// Main-screen mode slices because those rows are still reachable in the
/// terminal's native scrollback; fullscreen has no native scrollback (the alt
/// buffer would simply lose them) and verbose is an explicit request to see
/// everything, so both skip the slice. `includeSnipped` is implicit here: the
/// snip projection is a no-op against CC 2.1.88's generated stub.
fn compact_aware_messages(
    normalized: Vec<RenderableMessage>,
    verbose: bool,
) -> Vec<RenderableMessage> {
    if verbose || crate::utils::fullscreen::is_fullscreen_env_enabled() {
        return normalized;
    }
    match normalized.iter().rposition(is_compact_boundary_row) {
        // The boundary itself is included, matching upstream.
        Some(index) => normalized[index..].to_vec(),
        None => normalized,
    }
}

/// Maps to: CC `Messages.tsx:437`
/// `normalizeMessages(messages).filter(isNotEmptyMessage)`. The rows are
/// already normalized at the query or session-loading mapper seam; this keeps
/// the ones `isNotEmptyMessage` keeps (`utils/messages.ts:689-720`) —
/// dropping, among others, the `[Request interrupted by user for tool use]`
/// marker a rejected permission leaves under its tool, which the tool's own
/// rejected row already reports. The groups are built later, so none is here.
pub(crate) fn normalize_messages(messages: &[RenderableMessage]) -> Vec<RenderableMessage> {
    use crate::types::message::Message;
    use crate::utils::messages::is_not_empty_message;
    // A user or assistant row holds the message `isNotEmptyMessage` reads:
    // it is moved into a `Message` for the check and back out, not copied.
    messages
        .iter()
        .cloned()
        .filter_map(|RenderableMessage { uuid, kind }| {
            let kind = match kind {
                RenderableMessageKind::User { message } => {
                    let message = Message::User(message);
                    if !is_not_empty_message(&message) {
                        return None;
                    }
                    let Message::User(message) = message else {
                        return None;
                    };
                    RenderableMessageKind::User { message }
                }
                RenderableMessageKind::Assistant { message } => {
                    let message = Message::Assistant(message);
                    if !is_not_empty_message(&message) {
                        return None;
                    }
                    let Message::Assistant(message) = message else {
                        return None;
                    };
                    RenderableMessageKind::Assistant { message }
                }
                // CC `:690-696`: progress, attachment and system messages
                // always count; the groups are built later.
                other => other,
            };
            Some(RenderableMessage { uuid, kind })
        })
        .collect()
}

/// Maps to the null-rendering/user-message filters in `Messages.tsx`.
/// Filtering happens before grouping and the 200-message cap so model-only
/// attachments never consume visible scrollback budget.
///
/// [`filter_messages_to_show`], then the port's own drop of the tool_use rows
/// that render null: the rows that reach the screen outside a brief view.
/// Messages runs the two steps with the brief tiers between them; tests that
/// check what renders use this.
#[cfg(test)]
pub(crate) fn filter_non_rendering_messages(
    messages: Vec<RenderableMessage>,
    is_transcript_mode: bool,
) -> Vec<RenderableMessage> {
    drop_nonvisual_tool_use_rows(filter_messages_to_show(messages, is_transcript_mode))
}

/// Streamed-assistant convergence: whole per-block envelopes enter history
/// with nonvisual tool_use blocks intact (CC appends every yielded assistant,
/// REPL.tsx:3496, and AssistantToolUseMessage returns null for tools with an
/// empty userFacingName). Dropping the rows keeps the row-count/index space
/// identical to the pre-convergence seam gate
/// (`assistant_content_to_source_event_kind` → None) and to the recovery
/// parser's parse-time filter.
fn drop_nonvisual_tool_use_rows(messages: Vec<RenderableMessage>) -> Vec<RenderableMessage> {
    messages
        .into_iter()
        .filter(|message| !assistant_row_is_nonvisual_tool_use(message))
        .collect()
}

/// Maps to: CC `Messages.tsx:586-597`, the filters that build
/// `messagesToShowNotTruncated` before `reorderMessagesInUI`. CC keeps the
/// null-rendering tool_use rows in that list — the brief filters need the
/// SendUserMessage call there (`:157-162`).
fn filter_messages_to_show(
    messages: Vec<RenderableMessage>,
    is_transcript_mode: bool,
) -> Vec<RenderableMessage> {
    // The emit-UI gate resolves the tool by name exactly as CC's render layer
    // does (`UserToolResultMessage.tsx:43` via the lookups); rows carry no
    // tool name, so pair tool_use ids here before filtering.
    let tool_names: std::collections::HashMap<String, String> = messages
        .iter()
        .filter_map(|message| match &message.kind {
            RenderableMessageKind::Assistant { message } => match message.first_content_block() {
                Some(crate::types::message::AssistantContent::ToolUse(tool_use))
                    if !tool_use.id.0.is_empty() =>
                {
                    Some((tool_use.id.0.clone(), tool_use.name.clone()))
                }
                _ => None,
            },
            _ => None,
        })
        .collect();
    messages
        .into_iter()
        .filter(|message| {
            // Maps to: CC `Messages.tsx:588-590` — progress messages feed the
            // lookups (built from `normalizedMessages`, before this filter)
            // but never render as rows themselves.
            !matches!(&message.kind, RenderableMessageKind::Progress { .. })
                && !crate::components::messages::null_rendering_attachments::is_null_rendering_attachment(
                    message,
                )
                // Maps to: CC `Messages.tsx:597`
                // `.filter(_ => shouldShowUserMessage(_, isTranscriptMode))`
                // (utils/messages.ts:4658-4677): the envelope-isMeta early-out
                // plus the isVisibleInTranscriptOnly transcript gate.
                && crate::utils::messages::should_show_user_message(message, is_transcript_mode)
                // The tool_result rows stay whole in history (CC appends
                // everything); a success row whose tool renders null (no
                // renderToolResultMessage, or a missing/schema-rejected raw)
                // is dropped from the render list here — CC's React-null
                // equivalent.
                && crate::components::messages::user_tool_result_message::transcript_tool_result_should_emit_ui(
                    message,
                    user_tool_result_id(message)
                        .and_then(|id| tool_names.get(id))
                        .map(String::as_str),
                )
        })
        .collect()
}

/// True for an assistant row whose block is a tool_use that CC's
/// `AssistantToolUseMessage` null-renders (empty `userFacingName` /
/// `renderToolUseMessage` returning null).
fn assistant_row_is_nonvisual_tool_use(message: &RenderableMessage) -> bool {
    assistant_tool_use_block(message).is_some_and(|tool_use| {
        // CC nulls the whole row when `findToolByName` misses on the WIRE
        // name (`AssistantToolUseMessage.tsx:84-110`) — a retired tool from
        // an old transcript renders nothing. The row's block carries the wire
        // name; the component prop downstream holds the display projection,
        // so this is the only layer that can ask the registry.
        !crate::components::messages::user_tool_result_message::tool_name_resolves(
            tool_use.name.as_str(),
        ) || crate::components::messages::assistant_tool_use_message::assistant_tool_use_is_nonvisual(
            tool_use.name.as_str(),
            Some(&tool_use.input),
        )
    })
}

/// Maps to: CC `getToolUseID(msg)` — the id comes off the `tool_use` content
/// block. The row's block is the first non-identity block.
fn assistant_tool_use_block(
    message: &RenderableMessage,
) -> Option<&crate::types::message::ToolUseBlock> {
    match &message.kind {
        RenderableMessageKind::Assistant { message } => match message.first_content_block() {
            Some(crate::types::message::AssistantContent::ToolUse(tool_use)) => Some(tool_use),
            _ => None,
        },
        _ => None,
    }
}

fn assistant_tool_use_id(message: &RenderableMessage) -> Option<&str> {
    assistant_tool_use_block(message)
        .map(|tool_use| tool_use.id.0.as_str())
        .filter(|id| !id.is_empty())
}

/// One block per row (normalize-guaranteed): the row's block is the first
/// content block.
fn user_tool_result_block(
    message: &RenderableMessage,
) -> Option<&crate::types::message::ToolResult> {
    match &message.kind {
        RenderableMessageKind::User { message } => match message.first_content_block() {
            Some(crate::types::message::UserContent::ToolResult(tool_result)) => Some(tool_result),
            _ => None,
        },
        _ => None,
    }
}

fn user_tool_result_id(message: &RenderableMessage) -> Option<&str> {
    user_tool_result_block(message)
        .map(|tool_result| tool_result.tool_use_id.0.as_str())
        .filter(|id| !id.is_empty())
}

/// Maps to: CC grouping by the owning API message id — same-message tool uses
/// group together. The id lives on the `MessageIdentity` envelope block; rows
/// without one (the live SDK seam today) never group, as before.
fn assistant_tool_use_group_info(message: &RenderableMessage) -> Option<(&str, &str, &str)> {
    let tool_use = assistant_tool_use_block(message)?;
    if tool_use.id.0.is_empty() {
        return None;
    }
    let RenderableMessageKind::Assistant { message: inner, .. } = &message.kind else {
        return None;
    };
    let message_id = inner.content.iter().find_map(|block| match block {
        crate::types::message::AssistantContent::MessageIdentity(identity) => {
            identity.api_message_id.as_deref()
        }
        _ => None,
    })?;
    Some((message_id, tool_use.id.0.as_str(), tool_use.name.as_str()))
}

// The old `user_tool_result_status` helper is gone with the stored status:
// CC marks erroredToolUseIDs from `content.is_error` alone
// (utils/messages.ts:1243-1245); rejected/canceled results are NOT errored.

fn hook_attachment_parts(message: &RenderableMessage) -> Option<(&str, &str, &str)> {
    // Batch D2: the flattened `Hook` row kind is gone; the typed CC hook
    // family carries `hookName`/`toolUseID`/`hookEvent` directly.
    // `async_hook_response` has no `toolUseID` in CC and stays excluded, as it
    // was under the old `tool_use_id: Some(..)` guard.
    let (name, tool_use_id, event) = match &message.kind {
        RenderableMessageKind::Attachment(
            Attachment::HookBlockingError {
                hook_name,
                tool_use_id,
                hook_event,
                ..
            }
            | Attachment::HookNonBlockingError {
                hook_name,
                tool_use_id,
                hook_event,
                ..
            }
            | Attachment::HookErrorDuringExecution {
                hook_name,
                tool_use_id,
                hook_event,
                ..
            }
            | Attachment::HookStoppedContinuation {
                hook_name,
                tool_use_id,
                hook_event,
                ..
            }
            | Attachment::HookSystemMessage {
                hook_name,
                tool_use_id,
                hook_event,
                ..
            },
        ) => (
            hook_name.as_str(),
            tool_use_id.as_str(),
            hook_event.as_str(),
        ),
        RenderableMessageKind::Attachment(Attachment::HookPermissionDecision {
            tool_use_id,
            hook_event,
            ..
        }) => ("Hook", tool_use_id.as_str(), hook_event.as_str()),
        _ => return None,
    };
    (!tool_use_id.is_empty() && !event.is_empty()).then_some((tool_use_id, event, name))
}

fn hook_attachment_group(message: &RenderableMessage) -> Option<(&str, HookGroup)> {
    let (tool_use_id, event, _) = hook_attachment_parts(message)?;
    match event {
        "PreToolUse" => Some((tool_use_id, HookGroup::Pre)),
        "PostToolUse" => Some((tool_use_id, HookGroup::Post)),
        _ => None,
    }
}

fn is_api_error_message(message: &RenderableMessage) -> bool {
    matches!(
        message.kind,
        RenderableMessageKind::System(SystemMessage::ApiError { .. })
    )
}

#[derive(Clone, Copy)]
enum HookGroup {
    Pre,
    Post,
}

/// Maps to official `reorderMessagesInUI(...)`.
/// Tool results can be recorded after several sibling tool_use blocks. Official
/// Claude Code groups by `tool_use_id` and renders related rows as
/// `tool_use → pre-hooks → tool_result → post-hooks`, then suppresses stale API
/// retry rows except for the tail API error.
/// Maps to: CC `components/Messages.tsx:209-247` `dropTextInBriefTurns` —
/// when a turn called SendUserMessage, the model's plain text is
/// working-notes duplicating the SendUserMessage content, so the turn's
/// assistant text rows drop; tool calls and their results stay visible.
/// Turns without a Brief call keep their text ("if the model forgets, text
/// still shows — otherwise the user would see nothing").
///
/// The caller passes the drop list, `[BRIEF_TOOL_NAME]` alone
/// (`Messages.tsx:607-612`): CC leaves `SEND_USER_FILE_TOOL_NAME` out since
/// a file-only turn has no replacement text. Name matching is exact — the
/// legacy `Brief` alias is not in CC's nameSet either.
pub(crate) fn drop_text_in_brief_turns(
    messages: Vec<RenderableMessage>,
    brief_tool_names: &[&str],
) -> Vec<RenderableMessage> {
    use crate::types::message::{AssistantContent, UserContent};
    // First pass: number turns at non-meta, non-tool_result user rows and tag
    // each assistant text row with its turn; record turns that called Brief.
    let mut turns_with_brief = std::collections::HashSet::new();
    let mut text_index_to_turn = vec![None::<usize>; messages.len()];
    let mut turn = 0usize;
    for (index, message) in messages.iter().enumerate() {
        match &message.kind {
            RenderableMessageKind::User { message } => {
                let block = message.first_content_block();
                let is_tool_result = matches!(block, Some(UserContent::ToolResult(_)));
                if !is_tool_result && !message.is_meta() {
                    turn += 1;
                }
            }
            RenderableMessageKind::Assistant { message } => match message.first_content_block() {
                Some(AssistantContent::Text(_)) => {
                    text_index_to_turn[index] = Some(turn);
                }
                Some(AssistantContent::ToolUse(tool_use))
                    if brief_tool_names.contains(&tool_use.name.as_str()) =>
                {
                    turns_with_brief.insert(turn);
                }
                _ => {}
            },
            _ => {}
        }
    }
    if turns_with_brief.is_empty() {
        return messages;
    }
    // Second pass: drop text rows whose turn called Brief.
    messages
        .into_iter()
        .enumerate()
        .filter(|(index, _)| match text_index_to_turn[*index] {
            Some(turn) => !turns_with_brief.contains(&turn),
            None => true,
        })
        .map(|(_, message)| message)
        .collect()
}

/// Maps to: CC `components/Messages.tsx:119-195` `filterForBriefTool` — the
/// brief-only view keeps the Brief tool_use rows, their tool_results, real
/// user input and the human-typed queued prompts; all assistant text drops.
/// System rows stay (they are the only feedback) except per-turn
/// `api_metrics`, and an API error still shows.
pub(crate) fn filter_for_brief_tool(
    messages: Vec<RenderableMessage>,
    brief_tool_names: &[&str],
) -> Vec<RenderableMessage> {
    use crate::types::message::{AssistantContent, UserContent};
    // tool_use always precedes its tool_result, so one pass collects the ids
    // and matches against them.
    let mut brief_tool_use_ids = std::collections::HashSet::new();
    messages
        .into_iter()
        .filter(|message| match &message.kind {
            RenderableMessageKind::System(system) => system.subtype() != "api_metrics",
            RenderableMessageKind::Assistant { message } => {
                if message
                    .identity()
                    .is_some_and(|identity| identity.is_api_error_message)
                {
                    return true;
                }
                match message.first_content_block() {
                    Some(AssistantContent::ToolUse(tool_use))
                        if brief_tool_names.contains(&tool_use.name.as_str()) =>
                    {
                        brief_tool_use_ids.insert(tool_use.id.0.clone());
                        true
                    }
                    _ => false,
                }
            }
            RenderableMessageKind::User { message } => match message.first_content_block() {
                Some(UserContent::ToolResult(result)) => {
                    brief_tool_use_ids.contains(&result.tool_use_id.0)
                }
                // Real user input only — meta/tick rows drop.
                _ => !message.is_meta(),
            },
            // Input drained mid-turn arrives as a queued_command attachment;
            // `commandMode === 'prompt'` with no meta flag and no origin is
            // what the user typed.
            RenderableMessageKind::Attachment(Attachment::QueuedCommand {
                command_mode,
                is_meta,
                origin,
                ..
            }) => {
                command_mode.as_deref() == Some("prompt")
                    && *is_meta != Some(true)
                    && origin.is_none()
            }
            _ => false,
        })
        .collect()
}

pub(crate) fn reorder_messages_for_ui(messages: Vec<RenderableMessage>) -> Vec<RenderableMessage> {
    use std::collections::HashSet;

    #[derive(Default)]
    struct ToolUseGroup {
        tool_use: Option<RenderableMessage>,
        pre_hooks: Vec<RenderableMessage>,
        tool_result: Option<RenderableMessage>,
        post_hooks: Vec<RenderableMessage>,
    }

    let mut groups: HashMap<String, ToolUseGroup> = HashMap::new();
    for message in &messages {
        if let Some(tool_use_id) = assistant_tool_use_id(message) {
            groups.entry(tool_use_id.to_string()).or_default().tool_use = Some(message.clone());
        } else if let Some((tool_use_id, group)) = hook_attachment_group(message) {
            let entry = groups.entry(tool_use_id.to_string()).or_default();
            match group {
                HookGroup::Pre => entry.pre_hooks.push(message.clone()),
                HookGroup::Post => entry.post_hooks.push(message.clone()),
            }
        } else if let Some(tool_use_id) = user_tool_result_id(message) {
            groups
                .entry(tool_use_id.to_string())
                .or_default()
                .tool_result = Some(message.clone());
        }
    }

    let mut result = Vec::with_capacity(messages.len());
    let mut processed_tool_uses = HashSet::new();
    for message in messages {
        if let Some(tool_use_id) = assistant_tool_use_id(&message).map(str::to_string) {
            if processed_tool_uses.insert(tool_use_id.clone()) {
                if let Some(group) = groups.get(&tool_use_id) {
                    if let Some(tool_use) = &group.tool_use {
                        result.push(tool_use.clone());
                    }
                    result.extend(group.pre_hooks.iter().cloned());
                    if let Some(tool_result) = &group.tool_result {
                        result.push(tool_result.clone());
                    }
                    result.extend(group.post_hooks.iter().cloned());
                }
            }
            continue;
        }

        if hook_attachment_group(&message).is_some() {
            continue;
        }

        if let Some(tool_use_id) = user_tool_result_id(&message) {
            // Only skip results that were actually moved after a visible tool
            // use. Some official-null tool uses are suppressed earlier in this
            // Rust mapper while their result remains user-facing.
            if groups
                .get(tool_use_id)
                .and_then(|group| group.tool_use.as_ref())
                .is_some()
            {
                continue;
            }
        }

        if is_api_error_message(&message) {
            if result.last().is_some_and(is_api_error_message) {
                *result.last_mut().expect("last checked above") = message;
            } else {
                result.push(message);
            }
            continue;
        }

        result.push(message);
    }

    let last_idx = result.len().checked_sub(1);
    result
        .into_iter()
        .enumerate()
        .filter_map(|(idx, message)| {
            (!is_api_error_message(&message) || Some(idx) == last_idx).then_some(message)
        })
        .collect()
}

/// Maps to official `applyGrouping(...)`.
/// Official grouping is opt-in per tool (`tool.renderGroupedToolUse`) and is
/// currently used by Agent/legacy Task tool calls. This main-screen subset
/// groups 2+ Agent/Task tool uses from the same assistant API message, then
/// suppresses their matching tool_result rows because the grouped row owns that
/// display, matching the official second pass.
pub(crate) fn apply_grouping(
    messages: Vec<RenderableMessage>,
    verbose: bool,
) -> Vec<RenderableMessage> {
    use std::collections::{HashMap, HashSet};

    // Maps to: CC `utils/groupToolUses.ts:59-64` — in verbose mode nothing
    // groups; every tool use/result renders at its original position
    // (`applyGrouping(messagesToShow, tools, verbose)`, Messages.tsx:633-637).
    if verbose {
        return messages;
    }

    fn supports_grouped_rendering(tool_name: &str) -> bool {
        matches!(tool_name.to_ascii_lowercase().as_str(), "agent" | "task")
    }

    fn group_key(message_id: &str, tool_name: &str) -> String {
        format!("{message_id}:{tool_name}")
    }

    let mut candidates: HashMap<String, Vec<RenderableMessage>> = HashMap::new();
    for message in &messages {
        let Some((message_id, _, tool_name)) = assistant_tool_use_group_info(message) else {
            continue;
        };
        if supports_grouped_rendering(tool_name) {
            candidates
                .entry(group_key(message_id, tool_name))
                .or_default()
                .push(message.clone());
        }
    }

    let valid_groups = candidates
        .into_iter()
        .filter(|(_, group)| group.len() >= 2)
        .collect::<HashMap<_, _>>();
    if valid_groups.is_empty() {
        return messages;
    }

    let mut grouped_tool_use_ids = HashSet::new();
    for group in valid_groups.values() {
        for message in group {
            if let Some(tool_use_id) = assistant_tool_use_id(message) {
                grouped_tool_use_ids.insert(tool_use_id.to_string());
            }
        }
    }

    // Maps to: CC `groupToolUses.ts:102-117` — collect the user rows carrying
    // results for grouped tool uses, keyed by tool_use_id. The row is kept
    // whole (CC keeps the `NormalizedUserMessage`); the status/content
    // derivations that used to be baked here moved to
    // `GroupedToolUseContent` render time (CC `GroupedToolUseContent.tsx:35-48`).
    let mut results_by_tool_use_id: HashMap<String, RenderableMessage> = HashMap::new();
    for message in &messages {
        if let Some(tool_use_id) = user_tool_result_id(message) {
            if grouped_tool_use_ids.contains(tool_use_id) {
                results_by_tool_use_id.insert(tool_use_id.to_string(), message.clone());
            }
        }
    }

    let mut result = Vec::with_capacity(messages.len());
    let mut emitted_groups = HashSet::new();
    for message in messages {
        if let Some((message_id, _, tool_name)) = assistant_tool_use_group_info(&message) {
            let key = group_key(message_id, tool_name);
            if let Some(group) = valid_groups.get(&key) {
                if emitted_groups.insert(key.clone()) {
                    // Maps to: CC `groupToolUses.ts:135-157` — per group
                    // member, in order, attach the matching result row when
                    // present. Summary/count/per-item state are render-time
                    // derivations now, not baked fields.
                    let results = group
                        .iter()
                        .filter_map(|member| {
                            let tool_use_id = assistant_tool_use_id(member)?;
                            results_by_tool_use_id.get(tool_use_id).cloned()
                        })
                        .collect::<Vec<_>>();
                    result.push(RenderableMessage {
                        uuid: format!("grouped-{}", group[0].uuid),
                        kind: RenderableMessageKind::GroupedToolUse(GroupedToolUseMessage {
                            tool_name: tool_name.to_string(),
                            messages: group.clone(),
                            results,
                        }),
                    });
                }
                continue;
            }
        }

        if user_tool_result_id(&message)
            .is_some_and(|tool_use_id| grouped_tool_use_ids.contains(tool_use_id))
        {
            continue;
        }

        result.push(message);
    }

    result
}

/// Maps to official `collapseHookSummaries(...)`.
/// Consecutive labeled hook summaries (for example several parallel
/// `PreToolUse` summaries) collapse into a single row with aggregated counts,
/// errors and continuation/output flags. Unlabeled stop summaries remain
/// standalone, matching the official guard on `hookLabel !== undefined`.
pub(crate) fn collapse_hook_summaries(messages: Vec<RenderableMessage>) -> Vec<RenderableMessage> {
    fn labeled_stop_hook_summary(message: &RenderableMessage) -> Option<&str> {
        match &message.kind {
            RenderableMessageKind::System(SystemMessage::StopHookSummary {
                hook_label: Some(label),
                ..
            }) => Some(label.as_str()),
            _ => None,
        }
    }

    fn merge_stop_hook_group(
        mut first: RenderableMessage,
        group: &[RenderableMessage],
    ) -> RenderableMessage {
        // The merged row carries only the CC fields; the "Ran N ... hooks"
        // copy derives at render (`SystemTextMessage.tsx:222,258`).
        let RenderableMessageKind::System(SystemMessage::StopHookSummary {
            hook_count,
            hook_infos,
            hook_errors,
            prevented_continuation,
            has_output,
            total_duration_ms,
            ..
        }) = &mut first.kind
        else {
            return first;
        };

        for message in group.iter().skip(1) {
            let RenderableMessageKind::System(SystemMessage::StopHookSummary {
                hook_count: next_count,
                hook_infos: next_infos,
                hook_errors: next_errors,
                prevented_continuation: next_prevented,
                has_output: next_has_output,
                total_duration_ms: next_duration,
                ..
            }) = &message.kind
            else {
                continue;
            };
            *hook_count += *next_count;
            hook_infos.extend(next_infos.iter().cloned());
            hook_errors.extend(next_errors.iter().cloned());
            *prevented_continuation |= *next_prevented;
            *has_output |= *next_has_output;
            *total_duration_ms = match (*total_duration_ms, *next_duration) {
                (Some(current), Some(next)) => Some(current.max(next)),
                (None, Some(next)) => Some(next),
                (current, None) => current,
            };
        }

        first
    }

    let mut result = Vec::with_capacity(messages.len());
    let mut i = 0;
    while i < messages.len() {
        let message = &messages[i];
        let Some(label) = labeled_stop_hook_summary(message).map(str::to_string) else {
            result.push(message.clone());
            i += 1;
            continue;
        };

        let start = i;
        while i < messages.len()
            && labeled_stop_hook_summary(&messages[i]).is_some_and(|next| next == label)
        {
            i += 1;
        }

        if i - start == 1 {
            result.push(messages[start].clone());
        } else {
            result.push(merge_stop_hook_group(
                messages[start].clone(),
                &messages[start..i],
            ));
        }
    }

    result
}

/// Maps to official `collapseTeammateShutdowns(...)`.
/// `collapseBackgroundBashNotifications(...)` is guarded out of the official
/// main-screen path, so task-notification user rows stay untouched. Consecutive
/// completed in-process teammate `task_status` attachments collapse here.
pub(crate) fn collapse_teammate_shutdowns(
    messages: Vec<RenderableMessage>,
) -> Vec<RenderableMessage> {
    fn is_teammate_shutdown(message: &RenderableMessage) -> bool {
        matches!(
            &message.kind,
            RenderableMessageKind::Attachment(Attachment::TaskStatus {
                task_type,
                status,
                ..
            }) if task_type == "in_process_teammate" && status == "completed"
        )
    }

    let mut result = Vec::with_capacity(messages.len());
    let mut i = 0;
    while i < messages.len() {
        let message = &messages[i];
        if is_teammate_shutdown(message) {
            let start = i;
            while i < messages.len() && is_teammate_shutdown(&messages[i]) {
                i += 1;
            }
            let count = i - start;
            if count == 1 {
                result.push(messages[start].clone());
            } else {
                result.push(RenderableMessage {
                    uuid: messages[start].uuid.clone(),
                    kind: RenderableMessageKind::Attachment(Attachment::TeammateShutdownBatch {
                        count,
                    }),
                });
            }
            continue;
        }

        result.push(message.clone());
        i += 1;
    }

    result
}

pub(crate) fn build_message_lookups(
    normalized_messages: &[RenderableMessage],
    messages_to_show: &[RenderableMessage],
) -> MessageLookups {
    let mut lookups = MessageLookups {
        normalized_message_count: normalized_messages.len(),
        ..MessageLookups::default()
    };

    let mut tool_use_ids_by_message_id: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut tool_use_id_to_message_id: HashMap<String, String> = HashMap::new();

    for message in messages_to_show {
        let Some((message_id, tool_use_id, _)) = assistant_tool_use_group_info(message)
            .map(|(m, t, n)| (Some(m.to_string()), t.to_string(), n))
            .or_else(|| assistant_tool_use_id(message).map(|t| (None, t.to_string(), "")))
        else {
            continue;
        };
        let message_id = &message_id;
        let tool_use_id = &tool_use_id;

        lookups
            .tool_use_by_tool_use_id
            .insert(tool_use_id.clone(), message.clone());

        if let Some(message_id) = message_id {
            tool_use_ids_by_message_id
                .entry(message_id.clone())
                .or_default()
                .insert(tool_use_id.clone());
            tool_use_id_to_message_id.insert(tool_use_id.clone(), message_id.clone());
        } else {
            lookups
                .sibling_tool_use_ids
                .entry(tool_use_id.clone())
                .or_default()
                .insert(tool_use_id.clone());
        }
    }

    for (tool_use_id, message_id) in tool_use_id_to_message_id {
        if let Some(siblings) = tool_use_ids_by_message_id.get(&message_id) {
            lookups
                .sibling_tool_use_ids
                .insert(tool_use_id, siblings.clone());
        }
    }

    // CC's `useGetToolFromMessages` pairs results against the FULL message
    // array — a tool_use row that AssistantToolUseMessage null-renders (e.g.
    // NotebookEdit without cell_type, UI.tsx:36) still resolves its result's
    // tool. The Rust pipeline physically drops nonvisual rows from
    // `messages_to_show`, so backfill the pairing map from the unfiltered
    // set; group/sibling structures stay show-scoped (those rows never
    // render).
    for message in normalized_messages {
        let Some(tool_use_id) = assistant_tool_use_id(message) else {
            continue;
        };
        if !lookups.tool_use_by_tool_use_id.contains_key(tool_use_id) {
            lookups
                .tool_use_by_tool_use_id
                .insert(tool_use_id.to_string(), message.clone());
        }
    }

    let mut resolved_hook_names: HashMap<String, HashMap<String, BTreeSet<String>>> =
        HashMap::new();

    for message in normalized_messages {
        // Maps to: CC `utils/messages.ts:1214-1223` — progress lookups are
        // built from independent progress MESSAGES, grouped by
        // `parentToolUseID`. This is the authoritative source.
        if let RenderableMessageKind::Progress {
            parent_tool_use_id,
            data,
            ..
        } = &message.kind
        {
            record_progress_messages(&mut lookups, parent_tool_use_id, std::slice::from_ref(data));
        }

        // Maps to: CC `utils/messages.ts:1250-1271` — server-side results live
        // INSIDE the assistant message, not in a following user turn, so they
        // have to be collected here too. Without this an advisor / web_search
        // result never marks its tool_use resolved and
        // `AssistantToolUseMessage` renders it as pending forever.
        if let RenderableMessageKind::Assistant { message } = &message.kind {
            for content in &message.content {
                // CC keys on the presence of `tool_use_id` (:1253-1261), the
                // same rule `ensure_tool_result_pairing` follows.
                if let Some(tool_use_id) = crate::utils::messages::server_tool_result_id(content) {
                    lookups
                        .resolved_tool_use_ids
                        .insert(tool_use_id.to_string());
                }
                // CC :1262-1270 — only the advisor error subtype marks errored;
                // a redacted result is a success that simply withholds text.
                if let crate::types::message::AssistantContent::Advisor {
                    tool_use_id,
                    content: crate::types::message::AdvisorResult::Error { .. },
                } = content
                {
                    lookups.errored_tool_use_ids.insert(tool_use_id.0.clone());
                }
            }
        }

        if let Some(tool_use_id) = user_tool_result_id(message).map(str::to_string) {
            lookups.resolved_tool_use_ids.insert(tool_use_id.clone());
            lookups
                .tool_result_by_tool_use_id
                .insert(tool_use_id.clone(), message.clone());
            // CC utils/messages.ts:1243-1245: errored ⇔ `content.is_error`.
            if user_tool_result_block(message).is_some_and(|tool_result| tool_result.is_error) {
                lookups.errored_tool_use_ids.insert(tool_use_id);
            }
        }

        if let Some((tool_use_id, event, hook_name)) = hook_attachment_parts(message) {
            resolved_hook_names
                .entry(tool_use_id.to_string())
                .or_default()
                .entry(event.to_string())
                .or_default()
                .insert(hook_name.to_string());
        }
    }

    for (tool_use_id, by_event) in resolved_hook_names {
        let counts = by_event
            .into_iter()
            .map(|(event, names)| (event, names.len()))
            .collect::<HashMap<_, _>>();
        lookups.resolved_hook_counts.insert(tool_use_id, counts);
    }

    lookups
}

fn record_progress_messages(
    lookups: &mut MessageLookups,
    tool_use_id: &str,
    progress_messages: &[ToolUseProgressMessage],
) {
    if progress_messages.is_empty() {
        return;
    }

    let entry = lookups
        .progress_messages_by_tool_use_id
        .entry(tool_use_id.to_string())
        .or_default();
    for progress in progress_messages {
        if !entry.contains(progress) {
            entry.push(progress.clone());
        }
    }
}

pub(crate) fn compute_render_slice(
    messages: &Arc<Vec<RenderableMessage>>,
    anchor: &mut Option<SliceAnchor>,
) -> MessagesRenderSlice {
    let start = compute_slice_start(messages.as_ref().as_slice(), anchor);
    MessagesRenderSlice {
        messages: Arc::clone(messages),
        start,
        end: messages.len(),
    }
}

/// Maps to: CC `Messages.tsx#computeSliceStart`.
fn compute_slice_start(messages: &[RenderableMessage], anchor: &mut Option<SliceAnchor>) -> usize {
    let anchor_idx = anchor.as_ref().and_then(|anchor| {
        messages
            .iter()
            .position(|message| message.uuid == anchor.uuid)
    });

    let mut start = anchor_idx
        .or_else(|| {
            anchor.as_ref().map(|anchor| {
                anchor.idx.min(
                    messages
                        .len()
                        .saturating_sub(MAX_MESSAGES_WITHOUT_VIRTUALIZATION),
                )
            })
        })
        .unwrap_or(0);

    if messages.len().saturating_sub(start) > MAX_MESSAGES_WITHOUT_VIRTUALIZATION + MESSAGE_CAP_STEP
    {
        start = messages
            .len()
            .saturating_sub(MAX_MESSAGES_WITHOUT_VIRTUALIZATION);
    }

    if let Some(message) = messages.get(start) {
        let next_anchor = SliceAnchor {
            uuid: message.uuid.clone(),
            idx: start,
        };
        if anchor.as_ref() != Some(&next_anchor) {
            *anchor = Some(next_anchor);
        }
    } else if anchor.is_some() {
        *anchor = None;
    }

    start
}

pub(crate) fn is_user_continuation(messages: &[RenderableMessage], index: usize) -> bool {
    matches!(
        messages.get(index).map(|message| &message.kind),
        Some(RenderableMessageKind::User { .. })
    ) && matches!(
        index
            .checked_sub(1)
            .and_then(|prev| messages.get(prev))
            .map(|message| &message.kind),
        Some(RenderableMessageKind::User { .. })
    )
}

pub(crate) fn has_content_after_index(messages: &[RenderableMessage], index: usize) -> bool {
    if !matches!(
        messages.get(index).map(|message| &message.kind),
        Some(RenderableMessageKind::CollapsedReadSearch(_))
    ) {
        return false;
    }

    messages
        .iter()
        .skip(index + 1)
        .any(is_non_skippable_after_collapsed_group)
}

fn is_non_skippable_after_collapsed_group(message: &RenderableMessage) -> bool {
    if let RenderableMessageKind::Assistant { message } = &message.kind {
        return !matches!(
            message.first_content_block(),
            Some(
                crate::types::message::AssistantContent::Thinking { .. }
                    | crate::types::message::AssistantContent::RedactedThinking { .. }
            )
        );
    }
    if user_tool_result_block(message).is_some() {
        return false;
    }
    !matches!(
        &message.kind,
        RenderableMessageKind::System(_)
            | RenderableMessageKind::Attachment(_)
            | RenderableMessageKind::GroupedToolUse(_)
    )
}

#[cfg(test)]
thread_local! {
    static LOGO_HEADER_RENDER_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_logo_header_render_count() {
    LOGO_HEADER_RENDER_COUNT.with(|count| count.set(0));
}

#[cfg(test)]
pub(crate) fn logo_header_render_count() -> usize {
    LOGO_HEADER_RENDER_COUNT.with(std::cell::Cell::get)
}

/// Maps to: CC `components/Messages.tsx` `LogoHeader`.
///
/// The parent wraps this component in iocraft `Memo`, the L1 equivalent of
/// `React.memo(LogoHeader)`. The outer OffscreenFreeze protects both LogoV2 and
/// StatusNotices after the header enters native scrollback; LogoV2 retains its
/// own inner freeze for AppState/terminal-size driven updates.
#[derive(Default, Props)]
struct LogoHeaderProps {
    agent_definitions: Option<Arc<AgentDefinitionsResult>>,
}

/// CC `<Box flexDirection="column" gap={1}><LogoV2 /><Suspense
/// fallback={null}><StatusNotices …/></Suspense></Box>` (`Messages.tsx:86-93`):
/// StatusNotices draws a transparent Fragment when it has nothing, which
/// takes no gap, as CC's `null` does.
///
/// React re-renders only the component whose state changed; iocraft re-runs
/// the path from the nearest Memo down to it, so this body runs again when
/// either child has an update of its own. A Memo around each child keeps
/// that from reaching the other: LogoV2's own updates (terminal size,
/// AppState) do not re-run StatusNotices and its auth reads, and the memory
/// files arriving in StatusNotices do not re-render LogoV2. Each re-renders
/// with this header otherwise, as in React — on a theme change (a context
/// iocraft does not push past a Memo) or new agent definitions.
#[component]
fn LogoHeader(props: &LogoHeaderProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    #[cfg(test)]
    LOGO_HEADER_RENDER_COUNT.with(|count| count.set(count.get() + 1));

    let (theme_name, _) = crate::components::design_system::theme_provider::use_theme(&hooks);
    let agent_definitions = props.agent_definitions.clone();
    let status_notices_memo_key = format!(
        "status-notices:{theme_name:?}:{:?}",
        agent_definitions.as_ref().map(Arc::as_ptr)
    );
    element! {
        OffscreenFreeze {
            View(flex_direction: FlexDirection::Column, gap: 1u32) {
                Memo(key: "logo".to_string(), memo_key: format!("logo:{theme_name:?}"), compare: memo_key_eq as MemoComparator) {
                    Logo
                }
                Memo(key: "status-notices".to_string(), memo_key: status_notices_memo_key, compare: memo_key_eq as MemoComparator) {
                    StatusNotices(agent_definitions: agent_definitions)
                }
            }
        }
    }
}

/// Maps to: CC `Messages.tsx:764-767` `canAnimate`. Its first term,
/// `!toolJSX || !!toolJSX.shouldContinueAnimation`, is the negation of
/// `local_command_ui_pauses_animation`.
fn can_animate(
    local_command_ui_pauses_animation: bool,
    tool_use_confirm_queue_len: usize,
    is_message_selector_visible: bool,
) -> bool {
    !local_command_ui_pauses_animation
        && tool_use_confirm_queue_len == 0
        && !is_message_selector_visible
}

#[derive(Default, Props)]
struct MessagesImplProps {
    /// Maps to: CC `Messages.tsx:314-320,677-684` post-collapse export slice.
    pub render_range: Option<(usize, usize)>,
    pub messages: Arc<Vec<RenderableMessage>>,
    /// Maps to: CC `Messages.tsx:262` `conversationId: string` — REPL-owned
    /// (`REPL.tsx:2017`), bumped on compact resets so `messageKey`
    /// (`Messages.tsx:792-795`, `${msg.uuid}-${conversationId}`) changes and
    /// stale memoized rows remount. Cometix carries it as a generation counter.
    pub conversation_id: u64,
    pub is_loading: bool,
    /// Mirrors official `verbose`; default main-screen messages are collapsed.
    pub verbose: bool,
    /// Mirrors official Ctrl+O transcript mode; expands tool/message details.
    pub is_transcript_mode: bool,
    /// Maps to: CC `showAllInTranscript` for the native-scrollback 30-row cap.
    pub show_all_in_transcript: bool,
    /// Mirrors official `Messages.tsx` LogoHeader ownership for non-empty
    /// main-screen transcripts. Empty-session Cometix still renders Logo in
    /// REPL because there is no empty Messages node yet.
    pub show_logo: bool,
    /// Maps to CC `Messages.tsx:266` `agentDefinitions?`, which LogoHeader
    /// hands StatusNotices (`:91`).
    pub agent_definitions: Option<Arc<AgentDefinitionsResult>>,
    /// Maps to: CC `Messages.tsx:254-258` `toolJSX`, of which Messages reads
    /// only `shouldContinueAnimation` (`:764-765`). This port's counterpart
    /// is an active local command UI (CC local-jsx, `CommandKind::LocalUi`)
    /// or the `!` shell row; true when one is up without letting animation
    /// continue.
    pub local_command_ui_pauses_animation: bool,
    /// Maps to: CC `Messages.tsx:259` `toolUseConfirmQueue` — Messages reads
    /// only its length (`:766`).
    pub tool_use_confirm_queue_len: usize,
    /// Maps to: CC `Messages.tsx:261` `isMessageSelectorVisible`.
    pub is_message_selector_visible: bool,
    /// Transient assistant text preview. Maps to CC `Messages.streamingText`:
    /// it is rendered after formal rows and never participates in message
    /// normalization/grouping/lookups.
    pub streaming_text: Option<String>,
    /// Tool-use id currently being classifier-checked, matching official
    /// `useIsClassifierChecking(param.id)` as a pure display seam.
    pub classifier_checking_tool_use_id: Option<String>,
    /// Whether the classifier row uses the auto-mode label.
    pub classifier_checking_is_auto: bool,
    /// Maps to: CC `Messages.tsx:260` `inProgressToolUseIDs: Set<string>`.
    pub in_progress_tool_use_ids: Arc<HashSet<String>>,
    /// Maps to: CC `Messages.tsx:690` `new Set(streamingToolUses.map(…))`.
    pub streaming_tool_use_ids: Arc<HashSet<String>>,
    /// Maps to: CC `Messages.tsx:251` `tools: Tools` (destructured at `:397`).
    /// Forwarded to every row at `:822`; CC additionally feeds it to
    /// `applyGrouping` (`:634`), `collapseReadSearchGroups` (`:642`) and
    /// `hasContentAfterIndex` (`:811`), whose port counterparts still classify
    /// by tool name.
    pub tools: Arc<Vec<crate::types::tools::Tool>>,
    /// Maps to: CC `Messages.tsx:272` `hidePastThinking` — the transcript
    /// screen shows only the current turn's last thinking block.
    pub hide_past_thinking: bool,
    /// Maps to: CC `Messages.tsx:274` `streamingThinking`, which only the
    /// transcript screen receives (`REPL.tsx:5836`).
    pub streaming_thinking: Option<Arc<crate::utils::messages::StreamingThinking>>,
    /// Maps to: CC `Messages.tsx:278` `isBriefOnly` (default `false`).
    pub is_brief_only: bool,
}

fn messages_memo_key(
    messages: &Arc<Vec<RenderableMessage>>,
) -> (usize, usize, Option<String>, Option<String>) {
    (
        Arc::as_ptr(messages) as usize,
        messages.len(),
        messages.first().map(|message| message.uuid.clone()),
        messages.last().map(|message| message.uuid.clone()),
    )
}

/// Memo payload for a tool-use id set: sorted, so equality is set equality
/// and the `Debug` text feeding the `message-rows` Memo is deterministic.
///
/// Maps to: CC `Messages.tsx:1030-1036` `setsEqual`, which the `Messages`
/// comparator applies to `inProgressToolUseIDs` (`:1064-1068`). CC compares
/// `streamingToolUses` per element by `contentBlock` (`:1054-1063`); the port's
/// prop is already reduced to the id set (`:690`), so the set is what can be
/// compared here.
fn tool_use_id_set_memo_key(ids: &HashSet<String>) -> Vec<String> {
    let mut ids: Vec<String> = ids.iter().cloned().collect();
    ids.sort_unstable();
    ids
}

/// iocraft L1 comparator payload for the extracted `MessageRows` subtree.
#[derive(Clone, Debug, PartialEq, Eq)]
struct MessageRowsMemoKey {
    /// Maps to: CC `Messages.tsx:314-320,677-684` post-collapse export slice.
    pub render_range: Option<(usize, usize)>,
    collapsed_ptr: usize,
    collapsed_len: usize,
    conversation_id: u64,
    first_uuid: Option<String>,
    last_uuid: Option<String>,
    lookups_ptr: usize,
    is_loading: bool,
    verbose: bool,
    is_transcript_mode: bool,
    expand_thinking: bool,
    expand_collapsed_read_search: bool,
    columns: u16,
    can_animate: bool,
    classifier_checking_tool_use_id: Option<String>,
    classifier_checking_is_auto: bool,
    /// Every row's `isQueued`/`isStreaming` reads these (CC `Messages.tsx:829`
    /// and the row's `streamingToolUseIDs`), so a set change alone must get
    /// past this boundary — see [`tool_use_id_set_memo_key`].
    in_progress_tool_use_ids: Vec<String>,
    streaming_tool_use_ids: Vec<String>,
    /// CC re-renders themed rows past `React.memo` when the ThemeProvider
    /// value changes; iocraft reads context only in an update, so the theme
    /// must get past this boundary itself.
    theme: ThemeName,
    /// CC has no `MessageRows` component — this memo boundary is a port L1
    /// extraction of `renderableMessages.flatMap(renderMessageRow)`, so it must
    /// carry every term CC's enclosing `Messages` comparator carries, `tools`
    /// (`Messages.tsx:1079-1087`) included. Individual rows still bail on their
    /// own static key, which is where CC's `areMessageRowPropsEqual` deliberately
    /// ignores the pool.
    tool_pool: String,
    /// CC `Messages.tsx:834` hands every row `lastThinkingBlockId`; the rows
    /// with thinking content re-render on its change (`MessageRow.tsx:333-341`).
    last_thinking_block_id: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn message_rows_memo_key(
    prepared: &MessagesPreparedPipeline,
    conversation_id: u64,
    is_loading: bool,
    verbose: bool,
    is_transcript_mode: bool,
    expand_thinking: bool,
    expand_collapsed_read_search: bool,
    columns: u16,
    classifier_checking_tool_use_id: Option<&str>,
    classifier_checking_is_auto: bool,
    in_progress_tool_use_ids: &HashSet<String>,
    streaming_tool_use_ids: &HashSet<String>,
    tools: &[crate::types::tools::Tool],
    last_thinking_block_id: Option<&str>,
    theme: ThemeName,
) -> MessageRowsMemoKey {
    MessageRowsMemoKey {
        render_range: None,
        tool_pool: tool_pool_memo_key(tools),
        last_thinking_block_id: last_thinking_block_id.map(str::to_string),
        collapsed_ptr: Arc::as_ptr(&prepared.collapsed) as usize,
        collapsed_len: prepared.collapsed.len(),
        conversation_id,
        first_uuid: prepared
            .collapsed
            .first()
            .map(|message| message.uuid.clone()),
        last_uuid: prepared
            .collapsed
            .last()
            .map(|message| message.uuid.clone()),
        lookups_ptr: Arc::as_ptr(&prepared.lookups) as usize,
        is_loading,
        verbose,
        is_transcript_mode,
        expand_thinking,
        expand_collapsed_read_search,
        columns,
        // Set by the caller, like `render_range`.
        can_animate: true,
        classifier_checking_tool_use_id: classifier_checking_tool_use_id.map(str::to_string),
        classifier_checking_is_auto,
        in_progress_tool_use_ids: tool_use_id_set_memo_key(in_progress_tool_use_ids),
        streaming_tool_use_ids: tool_use_id_set_memo_key(streaming_tool_use_ids),
        theme,
    }
}

#[derive(Default, Props)]
struct MessageRowsProps {
    /// Maps to: CC `Messages.tsx:314-320,677-684` post-collapse export slice.
    pub render_range: Option<(usize, usize)>,
    pub prepared: MessagesPreparedPipeline,
    /// Maps to: CC `Messages.tsx:262` `conversationId`, part of every row key
    /// (`Messages.tsx:792-795`).
    pub conversation_id: u64,
    pub is_loading: bool,
    pub verbose: bool,
    pub is_transcript_mode: bool,
    pub expand_thinking: bool,
    pub expand_collapsed_read_search: bool,
    pub columns: u16,
    /// Maps to: CC `Messages.tsx:832` `canAnimate={canAnimate}` on each row.
    pub can_animate: bool,
    pub classifier_checking_tool_use_id: Option<String>,
    pub classifier_checking_is_auto: bool,
    /// Maps to: CC `Messages.tsx:260` `inProgressToolUseIDs: Set<string>`.
    pub in_progress_tool_use_ids: Arc<HashSet<String>>,
    /// Maps to: CC `Messages.tsx:690` `new Set(streamingToolUses.map(…))`.
    pub streaming_tool_use_ids: Arc<HashSet<String>>,
    /// Maps to: CC `Messages.tsx:822` `tools={tools}` on each `MessageRow`.
    pub tools: Arc<Vec<crate::types::tools::Tool>>,
    /// Maps to: CC `Messages.tsx:834` `lastThinkingBlockId` on each row.
    pub last_thinking_block_id: Option<String>,
    /// The resolved theme MessagesImpl rendered under, for the memo keys.
    pub theme: ThemeName,
}

#[derive(Default)]
/// Maps to: CC `components/Messages.tsx#MessagesImpl:797-861,976`
/// `renderMessageRow` / `renderableMessages.flatMap(renderMessageRow)`.
/// iocraft L1 extraction of CC `MessagesImpl`'s
/// `renderableMessages.flatMap(renderMessageRow)` block. The component boundary
/// gives retained rows stable identity; the row data and names remain CC's.
struct MessageRows {
    slice_anchor: Option<SliceAnchor>,
    last_key: Option<MessageRowsMemoKey>,
}

impl Component for MessageRows {
    type Props<'a> = MessageRowsProps;

    fn new(_props: &Self::Props<'_>) -> Self {
        Self::default()
    }

    fn update(
        &mut self,
        props: &mut Self::Props<'_>,
        _hooks: Hooks,
        updater: &mut ComponentUpdater,
    ) {
        let profile_start = component_profile_enabled().then(Instant::now);
        let mut next_key = message_rows_memo_key(
            &props.prepared,
            props.conversation_id,
            props.is_loading,
            props.verbose,
            props.is_transcript_mode,
            props.expand_thinking,
            props.expand_collapsed_read_search,
            props.columns,
            props.classifier_checking_tool_use_id.as_deref(),
            props.classifier_checking_is_auto,
            &props.in_progress_tool_use_ids,
            &props.streaming_tool_use_ids,
            &props.tools,
            props.last_thinking_block_id.as_deref(),
            props.theme,
        );

        next_key.render_range = props.render_range;
        next_key.can_animate = props.can_animate;

        // Match CC's Messages-level memo boundary for the native scrollback
        // path: ordinary PromptInput state changes do not change transcript
        // props, so the retained row subtree is reused without rebuilding rows
        // or dirtying layout. While loading, keep entering rows so dynamic
        // in-progress rows can be gated individually by MessageRow/OffscreenFreeze.
        // A row's own AppState subscription still gets through (Contract D:
        // a manual bailout checks `children_have_pending_change`).
        if !props.is_loading
            && self.last_key.as_ref() == Some(&next_key)
            && !updater.children_have_pending_change()
        {
            if let Some(start) = profile_start {
                let elapsed = start.elapsed();
                if elapsed >= Duration::from_millis(5) {
                    eprintln!(
                        "cometix-component name=MessageRows action=retain elapsed={:?} collapsed_len={} is_loading={} columns={}",
                        elapsed,
                        props.prepared.collapsed.len(),
                        props.is_loading,
                        props.columns,
                    );
                }
            }
            return;
        }
        self.last_key = Some(next_key);

        let mut style = iocraft::taffy::style::Style::default();
        style.flex_direction = iocraft::taffy::style::FlexDirection::Column;
        style.size.width = iocraft::taffy::style::Dimension::percent(1.0);
        updater.set_layout_style_if_changed(style);

        // Maps to: CC `Messages.tsx:677-684`: slice AFTER grouping/collapse,
        // while retaining the lookups prepared from the complete normalized array.
        let messages = if let Some((start, end)) = props.render_range {
            let all = &props.prepared.collapsed;
            let start = start.min(all.len());
            let end = end.min(all.len()).max(start);
            Arc::new(all[start..end].to_vec())
        } else {
            Arc::clone(&props.prepared.collapsed)
        };
        let (start, end) = if props.render_range.is_some() || props.is_transcript_mode {
            // The legacy 30-message transcript cap was already applied by
            // MessagesImpl to the raw shown list before grouping/collapse.
            // MessageRows renders that complete projection.
            self.slice_anchor = None;
            (0, messages.len())
        } else {
            let render_slice = compute_render_slice(&messages, &mut self.slice_anchor);
            (render_slice.start, render_slice.end)
        };
        let lookups = Arc::clone(&props.prepared.lookups);
        let conversation_id = props.conversation_id;
        let columns = props.columns;
        let verbose = props.verbose;
        let is_transcript_mode = props.is_transcript_mode;
        let expand_thinking = props.expand_thinking;
        let expand_collapsed_read_search = props.expand_collapsed_read_search;
        let is_loading = props.is_loading;
        let can_animate = props.can_animate;
        let in_progress_tool_use_ids = Arc::clone(&props.in_progress_tool_use_ids);
        let streaming_tool_use_ids = Arc::clone(&props.streaming_tool_use_ids);
        let tools = Arc::clone(&props.tools);
        let last_thinking_block_id = props.last_thinking_block_id.clone();
        let theme = props.theme;
        let rendered_count = end.saturating_sub(start);

        updater.update_children(
            (start..end).map(move |idx| {
                let message = &messages[idx];
                let all_messages = messages.as_ref().as_slice();
                // Official MessageRow: `addMargin={!hasMetadata}`. Outside
                // transcript metadata chrome that is always true — including
                // the first row after LogoHeader — so the prompt/first turn
                // keeps a 1-row gap under the logo. Cometix has no metadata
                // chrome yet, so every row gets the margin (user-continuation
                // image edge cases still use `is_user_continuation` below).
                let add_margin = true;
                let is_user_continuation = idx > start && is_user_continuation(all_messages, idx);
                let has_content_after = has_content_after_index(all_messages, idx);
                // Mirror official `React.memo(MessageRow, areMessageRowPropsEqual)` at
                // the row boundary. Dynamic rows stay transparent; static rows skip
                // child updates before `MessageRow` is entered.
                let static_memo_key = message_row_static_memo_key(
                    message,
                    conversation_id,
                    add_margin,
                    is_user_continuation,
                    has_content_after,
                    Some(lookups.as_ref()),
                    verbose,
                    is_transcript_mode,
                    expand_thinking,
                    expand_collapsed_read_search,
                    columns,
                    &in_progress_tool_use_ids,
                    &streaming_tool_use_ids,
                    last_thinking_block_id.as_deref(),
                    theme,
                );
                let is_static = static_memo_key.is_some();
                let memo_key = static_memo_key
                    .unwrap_or_else(|| format!("dynamic-message-row-{}", message.uuid));
                let compare = is_static.then_some(memo_key_eq as MemoComparator);

                element! {
                    // Maps to: CC `Messages.tsx:792-795` `messageKey` —
                    // `${msg.uuid}-${conversationId}`. The generation term
                    // forces a remount (fresh child identity) after a compact
                    // reset (REPL.tsx:3461-3463), so a kept row whose uuid
                    // survives the reset cannot reuse a stale retained tree.
                    Memo(key: format!("{}-{}", message.uuid, conversation_id), memo_key: memo_key, compare: compare) {
                        MessageRow(
                            messages: Arc::clone(&messages),
                            index: idx,
                            conversation_id: conversation_id,
                            add_margin: add_margin,
                            is_user_continuation: is_user_continuation,
                            has_content_after: has_content_after,
                            can_animate: can_animate,
                            is_loading: is_loading,
                            lookups: Some(Arc::clone(&lookups)),
                            verbose: verbose,
                            is_transcript_mode: is_transcript_mode,
                            expand_thinking: expand_thinking,
                            expand_collapsed_read_search: expand_collapsed_read_search,
                            columns: columns,
                            in_progress_tool_use_ids: Arc::clone(&in_progress_tool_use_ids),
                            streaming_tool_use_ids: Arc::clone(&streaming_tool_use_ids),
                            // CC `Messages.tsx:822` `tools={tools}`.
                            tools: Arc::clone(&tools),
                            // CC `Messages.tsx:834`.
                            last_thinking_block_id: last_thinking_block_id.clone(),
                        )
                    }
                }
            }),
            None,
        );
        if let Some(start_time) = profile_start {
            let elapsed = start_time.elapsed();
            if elapsed >= Duration::from_millis(5) {
                eprintln!(
                    "cometix-component name=MessageRows action=update elapsed={:?} rendered_count={} collapsed_len={} slice_start={} slice_end={} is_loading={} columns={}",
                    elapsed,
                    rendered_count,
                    props.prepared.collapsed.len(),
                    start,
                    end,
                    props.is_loading,
                    props.columns,
                );
            }
        }
    }
}

/// Maps to: CC `Messages.tsx:1079-1087` — the ONE `tools` case in
/// `areMessagesPropsEqual`: a new pool array is treated as equal when
/// `p.length === n.length && p.every((tool, i) => tool.name === n[i]?.name)`.
/// So the memo term is the ORDERED name list, not the array identity; the
/// per-frame `Arc` this port threads would otherwise be compared by pointer and
/// bust every memo below it.
pub(crate) fn tool_pool_memo_key(tools: &[crate::types::tools::Tool]) -> String {
    let mut key = String::with_capacity(tools.len() * 12);
    for tool in tools {
        key.push_str(&tool.name);
        key.push('\u{1}');
    }
    key
}

/// iocraft L1 comparator payload for CC's `React.memo(MessagesImpl, ...)`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct MessagesMemoKey {
    /// Maps to: CC `Messages.tsx:314-320,677-684` post-collapse export slice.
    pub render_range: Option<(usize, usize)>,
    messages: (usize, usize, Option<String>, Option<String>),
    /// CC: `conversationId` is a `MessagesImpl` prop, so `React.memo`'s
    /// default comparison covers it.
    conversation_id: u64,
    is_loading: bool,
    verbose: bool,
    is_transcript_mode: bool,
    show_all_in_transcript: bool,
    toggle_show_all_shortcut: String,
    expand_thinking: bool,
    expand_collapsed_read_search: bool,
    show_logo: bool,
    /// The definitions' identity: CC compares `agentDefinitions` with `!==`
    /// (`Messages.tsx:1052`), where `Arc`'s `==` compares the values.
    agent_definitions: Option<usize>,
    columns: u16,
    local_command_ui_pauses_animation: bool,
    tool_use_confirm_queue_len: usize,
    is_message_selector_visible: bool,
    classifier_checking_tool_use_id: Option<String>,
    classifier_checking_is_auto: bool,
    streaming_text: Option<String>,
    /// CC `Messages.tsx:1054-1068` — see [`tool_use_id_set_memo_key`].
    in_progress_tool_use_ids: Vec<String>,
    streaming_tool_use_ids: Vec<String>,
    /// CC `Messages.tsx:1079-1087` — see [`tool_pool_memo_key`].
    tool_pool: String,
    /// CC props `hidePastThinking` / `streamingThinking`, which the default
    /// comparison covers — the latter through
    /// [`streaming_thinking_memo_key`].
    hide_past_thinking: bool,
    streaming_thinking: Option<(bool, Option<u64>, usize)>,
    /// CC prop `isBriefOnly`, which the default comparison covers.
    is_brief_only: bool,
    /// Not a CC comparator term: React re-renders a context consumer past
    /// `React.memo` (ThemeProvider.tsx:136), which iocraft does not.
    theme: ThemeName,
}

#[derive(Default)]
/// Maps to: CC `components/Messages.tsx#MessagesImpl` retained render body.
struct MessagesImpl {
    last_key: Option<MessagesMemoKey>,
}

impl Component for MessagesImpl {
    type Props<'a> = MessagesImplProps;

    fn new(_props: &Self::Props<'_>) -> Self {
        Self::default()
    }

    fn update(
        &mut self,
        props: &mut Self::Props<'_>,
        mut hooks: Hooks,
        updater: &mut ComponentUpdater,
    ) {
        // A hand-written `Component` must attach the context stack itself; the
        // `#[component]` macro does it for generated ones
        // (`iocraft-macros/src/lib.rs:540`). Without this every
        // `try_use_context` below silently returns `None`, which is exactly
        // what happened: `expand_thinking` and `expand_collapsed_read_search`
        // took their `.unwrap_or(true)` fallback on EVERY render, so the
        // `/config` previews for those two settings never reached this list.
        // The fallback matched the AppState default, which is why it was
        // invisible. Made visible by the P7 flip to the strict read.
        let mut hooks = hooks.with_context_stack(updater.component_context_stack());
        let profile_start = component_profile_enabled().then(Instant::now);
        let prepare_start = component_profile_enabled().then(Instant::now);
        let messages_key = messages_memo_key(&props.messages);
        // CC `Messages.tsx:430-434` `useShortcutDisplay('transcript:toggleShowAll',
        // 'Transcript', 'Ctrl+E')`: the resolved binding displays via
        // chordToString; the capitalized literal is only the no-context /
        // action-not-found fallback.
        let toggle_show_all_shortcut =
            crate::keybindings::use_shortcut_display::use_shortcut_display(
                &mut hooks,
                "transcript:toggleShowAll",
                crate::keybindings::types::ContextName::Transcript,
                "Ctrl+E",
            );
        // CC's expensive-transform useMemo lists `isTranscriptMode`,
        // `shouldTruncate`, and therefore `showAllInTranscript` in its deps
        // (`Messages.tsx:553-555,656-668`). The raw transcript cap lives in
        // this prepared pipeline, so Ctrl+E must rebuild it before grouping.
        let prepared = hooks.use_memo(
            || {
                let normalized = normalize_messages(&props.messages);
                let compact_aware = compact_aware_messages(normalized.clone(), props.verbose);
                // The null-rendering tool_use rows stay through the brief
                // dispatch, which reads the SendUserMessage call, and leave
                // right after it (`filter_non_rendering_messages`'s two steps).
                let filtered = filter_messages_to_show(compact_aware, props.is_transcript_mode);
                let messages_to_show_not_truncated = reorder_messages_for_ui(filtered);
                // CC reads `messagesToShowNotTruncated.length` after the brief
                // dispatch (`Messages.tsx:655-657`); only the length survives
                // here so the vector can move through that dispatch un-cloned.
                // It counts the rows that remain once the null-rendering
                // tool_use rows are gone, as before.
                let not_truncated_len = messages_to_show_not_truncated
                    .iter()
                    .filter(|message| !assistant_row_is_nonvisual_tool_use(message))
                    .count();
                // CC's three-tier brief dispatch (`Messages.tsx:600-623`):
                // transcript mode is unfiltered; brief-only keeps the
                // SendUserMessage turns and the user's input; otherwise the
                // text a SendUserMessage turn duplicates drops. The tool
                // names are the module constants of `:104-114`, null without
                // their build features.
                use crate::utils::feature_flags::{FeatureFlag, feature_enabled};
                let brief_tool_name = (feature_enabled(FeatureFlag::Kairos)
                    || feature_enabled(FeatureFlag::KairosBrief))
                .then_some(crate::tools::brief_tool::prompt::BRIEF_TOOL_NAME);
                // `SendUserFileTool/prompt.ts` is a generated stub in 2.1.88;
                // the spelling is the port's (as in `utils/conversation.rs`).
                let send_user_file_tool_name =
                    feature_enabled(FeatureFlag::Kairos).then_some("SendUserFile");
                let brief_tool_names = [brief_tool_name, send_user_file_tool_name]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>();
                let drop_text_tool_names =
                    [brief_tool_name].into_iter().flatten().collect::<Vec<_>>();
                let brief_filtered = if !brief_tool_names.is_empty() && !props.is_transcript_mode {
                    if props.is_brief_only {
                        filter_for_brief_tool(messages_to_show_not_truncated, &brief_tool_names)
                    } else if !drop_text_tool_names.is_empty() {
                        drop_text_in_brief_turns(
                            messages_to_show_not_truncated,
                            &drop_text_tool_names,
                        )
                    } else {
                        messages_to_show_not_truncated
                    }
                } else {
                    messages_to_show_not_truncated
                };
                let brief_filtered = drop_nonvisual_tool_use_rows(brief_filtered);
                // CC caps the filtered/reordered raw rows before grouping and
                // collapse. `virtualScrollRuntimeGate` requires a live
                // scrollRef; the fullscreen env flag alone is not equivalent,
                // and this Rust Messages path has no VirtualMessageList carrier.
                let should_truncate = props.is_transcript_mode && !props.show_all_in_transcript;
                let has_truncated_messages = should_truncate
                    && brief_filtered.len() > MAX_MESSAGES_TO_SHOW_IN_TRANSCRIPT_MODE;
                let hidden_message_count =
                    not_truncated_len.saturating_sub(MAX_MESSAGES_TO_SHOW_IN_TRANSCRIPT_MODE);
                let messages_to_show = if should_truncate {
                    brief_filtered[brief_filtered
                        .len()
                        .saturating_sub(MAX_MESSAGES_TO_SHOW_IN_TRANSCRIPT_MODE)..]
                        .to_vec()
                } else {
                    brief_filtered
                };
                let lookups = build_message_lookups(&normalized, &messages_to_show);
                let grouped = apply_grouping(messages_to_show, props.verbose);
                let collapsed_read_search_groups = collapse_read_search_groups(grouped);
                let collapsed_teammate_shutdowns =
                    collapse_teammate_shutdowns(collapsed_read_search_groups);
                let collapsed = collapse_hook_summaries(collapsed_teammate_shutdowns);

                MessagesPreparedPipeline {
                    collapsed: Arc::new(collapsed),
                    lookups: Arc::new(lookups),
                    has_truncated_messages,
                    hidden_message_count,
                }
            },
            // `verbose` joins the deps because the compact-boundary slice reads
            // it (CC `Messages.tsx:579-584`); `isBriefOnly` is CC's last dep
            // (`:667`).
            (
                messages_key.clone(),
                props.is_transcript_mode,
                props.show_all_in_transcript,
                props.verbose,
                props.is_brief_only,
            ),
        );
        let prepare_elapsed = prepare_start.map(|start| start.elapsed());
        let (terminal_cols, _) = hooks.use_terminal_size();
        let (theme_name, _) = crate::components::design_system::theme_provider::use_theme(&hooks);
        // Cometix display prefs live in AppState (Config preview). The
        // store-absent fallbacks recorded here on 2026-08-01 are gone:
        // retained Messages always mounts under AppStateProvider, and the
        // values come from the state defaults themselves (both true).
        let expand_thinking =
            crate::state::app_state::use_app_state(&mut hooks, |state| state.expand_thinking);
        let expand_collapsed_read_search =
            crate::state::app_state::use_app_state(&mut hooks, |state| {
                state.expand_collapsed_read_search
            });
        // CC `Messages.tsx:441-449` is a `useMemo` over `streamingThinking`:
        // the clock is read when the value changes, and REPL's timer clears it
        // at 30s (`REPL.tsx:1261-1277`).
        let streaming_thinking_visible = hooks.use_memo(
            || {
                is_streaming_thinking_visible(
                    props.streaming_thinking.as_deref(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis() as u64,
                )
            },
            streaming_thinking_memo_key(props.streaming_thinking.as_deref()),
        );
        // CC `Messages.tsx:455-481`, a `useMemo` over `normalizedMessages`,
        // `hidePastThinking` and the visibility; off the transcript screen it
        // returns before searching. The search reads the rows Messages was
        // given: it passes over the user rows `normalize_messages` drops, and
        // the assistant rows it drops hold no thinking block, so the result is
        // the one CC finds in `normalizedMessages`.
        let last_thinking_block_id = hooks.use_memo(
            || {
                last_thinking_block_id(
                    props.hide_past_thinking,
                    streaming_thinking_visible,
                    &props.messages,
                )
            },
            (
                messages_key.clone(),
                props.hide_past_thinking,
                streaming_thinking_visible,
            ),
        );
        let next_key = MessagesMemoKey {
            render_range: props.render_range,
            messages: messages_key,
            conversation_id: props.conversation_id,
            is_loading: props.is_loading,
            verbose: props.verbose,
            is_transcript_mode: props.is_transcript_mode,
            show_all_in_transcript: props.show_all_in_transcript,
            toggle_show_all_shortcut: toggle_show_all_shortcut.clone(),
            expand_thinking,
            expand_collapsed_read_search,
            show_logo: props.show_logo,
            agent_definitions: props
                .agent_definitions
                .as_ref()
                .map(|definitions| Arc::as_ptr(definitions) as usize),
            columns: terminal_cols,
            local_command_ui_pauses_animation: props.local_command_ui_pauses_animation,
            tool_use_confirm_queue_len: props.tool_use_confirm_queue_len,
            is_message_selector_visible: props.is_message_selector_visible,
            classifier_checking_tool_use_id: props.classifier_checking_tool_use_id.clone(),
            classifier_checking_is_auto: props.classifier_checking_is_auto,
            streaming_text: props.streaming_text.clone(),
            in_progress_tool_use_ids: tool_use_id_set_memo_key(&props.in_progress_tool_use_ids),
            streaming_tool_use_ids: tool_use_id_set_memo_key(&props.streaming_tool_use_ids),
            tool_pool: tool_pool_memo_key(&props.tools),
            hide_past_thinking: props.hide_past_thinking,
            streaming_thinking: streaming_thinking_memo_key(props.streaming_thinking.as_deref()),
            is_brief_only: props.is_brief_only,
            theme: theme_name,
        };

        // Match official `Messages = React.memo(...)`: prompt-only frames keep
        // the message subtree mounted without touching layout or children —
        // except that a descendant's own AppState subscription still gets
        // through, as React re-renders a subscriber past a memoized ancestor
        // (Contract D: a manual bailout checks `children_have_pending_change`).
        if !props.is_loading
            && self.last_key.as_ref() == Some(&next_key)
            && !updater.children_have_pending_change()
        {
            if let Some(start) = profile_start {
                let elapsed = start.elapsed();
                if elapsed >= Duration::from_millis(5) {
                    eprintln!(
                        "cometix-component name=Messages action=retain elapsed={:?} prepare={:?} messages_len={} collapsed_len={} is_loading={} streaming_len={} columns={}",
                        elapsed,
                        prepare_elapsed.unwrap_or_default(),
                        props.messages.len(),
                        prepared.collapsed.len(),
                        props.is_loading,
                        props.streaming_text.as_ref().map_or(0, String::len),
                        terminal_cols,
                    );
                }
            }
            return;
        }
        self.last_key = Some(next_key);

        let mut style = iocraft::taffy::style::Style::default();
        style.flex_direction = iocraft::taffy::style::FlexDirection::Column;
        updater.set_layout_style_if_changed(style);

        let has_rendered_rows = props
            .render_range
            .map_or(!prepared.collapsed.is_empty(), |(start, end)| {
                start < end.min(prepared.collapsed.len())
            });
        let mut children = Vec::<AnyElement<'static>>::new();
        if props.show_logo && !props.render_range.is_some_and(|(start, _)| start > 0) {
            let agent_definitions = props.agent_definitions.clone();
            // CC React.memo compares LogoHeader props only, `agentDefinitions`
            // by identity (`Messages.tsx:78-82`). Terminal width is
            // deliberately absent: LogoV2's own terminal-size hook invalidates
            // its child subtree without dirtying the header from parent frames.
            // The theme is here because React re-renders a context consumer
            // past the memo and iocraft does not.
            let logo_memo_key = format!(
                "logo-header:{theme_name:?}:{:?}",
                agent_definitions.as_ref().map(Arc::as_ptr)
            );
            children.push(
                element! {
                    Memo(key: "logo-header".to_string(), memo_key: logo_memo_key, compare: memo_key_eq as MemoComparator) {
                        LogoHeader(agent_definitions: agent_definitions)
                    }
                }
                .into(),
            );
        }
        // Maps to CC `Messages.tsx:923-942`: both legacy transcript cap
        // indicators are Messages-owned siblings before the rendered rows.
        if prepared.has_truncated_messages {
            children.push(
                element! {
                    Divider(
                        title: format!(
                            "{} to show \x1b[1m{}\x1b[22m previous messages",
                            toggle_show_all_shortcut,
                            prepared.hidden_message_count,
                        ),
                        width: terminal_cols as u32,
                    )
                }
                .into(),
            );
        }
        // CC's fourth condition `!disableRenderCap` (Messages.tsx:935-938) is
        // the `[` dump-to-scrollback escape hatch; that REPL prop has no Rust
        // counterpart, so the condition is constant-true here.
        if props.is_transcript_mode
            && props.show_all_in_transcript
            && prepared.hidden_message_count > 0
        {
            children.push(
                element! {
                    Divider(
                        title: format!(
                            "{} to hide \x1b[1m{}\x1b[22m previous messages",
                            toggle_show_all_shortcut,
                            prepared.hidden_message_count,
                        ),
                        width: terminal_cols as u32,
                    )
                }
                .into(),
            );
        }
        let classifier_context = props
            .classifier_checking_tool_use_id
            .as_ref()
            .map(|tool_use_id| {
                ClassifierApprovalsState::start_checking(ClassifierChecking {
                    tool_use_id: tool_use_id.clone(),
                    is_auto: props.classifier_checking_is_auto,
                })
            })
            .unwrap_or_default();
        // Keep `streamingText` out of the formal row memo key. In CC
        // `components/Messages.tsx`, the preview is rendered as a sibling after
        // `messageRows`, so text deltas do not re-run message normalization,
        // grouping, or row construction.
        // Maps to: CC `Messages.tsx:764-767`.
        let can_animate = can_animate(
            props.local_command_ui_pauses_animation,
            props.tool_use_confirm_queue_len,
            props.is_message_selector_visible,
        );
        let mut rows_key = message_rows_memo_key(
            &prepared,
            props.conversation_id,
            props.is_loading,
            props.verbose,
            props.is_transcript_mode,
            expand_thinking,
            expand_collapsed_read_search,
            terminal_cols,
            props.classifier_checking_tool_use_id.as_deref(),
            props.classifier_checking_is_auto,
            &props.in_progress_tool_use_ids,
            &props.streaming_tool_use_ids,
            &props.tools,
            last_thinking_block_id.as_deref(),
            theme_name,
        );
        rows_key.can_animate = can_animate;
        let rows_memo_key = format!("{:?}:{:?}", props.render_range, rows_key);
        children.push(
            element! {
                Memo(key: "message-rows".to_string(), memo_key: rows_memo_key, compare: memo_key_eq as MemoComparator) {
                    ContextProvider(value: Context::owned(classifier_context)) {
                        MessageRows(
                            render_range: props.render_range,
                            prepared: prepared.clone(),
                            conversation_id: props.conversation_id,
                            is_loading: props.is_loading,
                            verbose: props.verbose,
                            is_transcript_mode: props.is_transcript_mode,
                            expand_thinking: expand_thinking,
                            expand_collapsed_read_search: expand_collapsed_read_search,
                            columns: terminal_cols,
                            can_animate: can_animate,
                            classifier_checking_tool_use_id: props.classifier_checking_tool_use_id.clone(),
                            classifier_checking_is_auto: props.classifier_checking_is_auto,
                            in_progress_tool_use_ids: Arc::clone(&props.in_progress_tool_use_ids),
                            streaming_tool_use_ids: Arc::clone(&props.streaming_tool_use_ids),
                            // CC `Messages.tsx:822` `tools={tools}` — the row
                            // map is this component in the port's L1 split.
                            tools: Arc::clone(&props.tools),
                            last_thinking_block_id: last_thinking_block_id.clone(),
                            theme: theme_name,
                        )
                    }
                }
            }
            .into(),
        );

        // Maps to: CC `Messages.tsx:979` `streamingText && !isBriefOnly`.
        if let Some(streaming_text) = props
            .streaming_text
            .clone()
            .filter(|_| !props.is_brief_only)
        {
            children.push(
                element! {
                    // Official Messages.tsx streaming preview uses marginTop={1}.
                    StreamingAssistantTextMessage(content: streaming_text, add_margin: true)
                }
                .into(),
            );
        }

        // Maps to: CC `Messages.tsx:997-1009`, under `!isBriefOnly`. Only the
        // transcript site passes `streamingThinking`, and it passes no
        // `isBriefOnly` (`REPL.tsx:5819-5842`).
        if let Some(streaming_thinking) = props
            .streaming_thinking
            .as_ref()
            .filter(|_| streaming_thinking_visible && !props.is_brief_only)
        {
            children.push(
                element! {
                    View(margin_top: 1u32) {
                        AssistantThinkingMessage(
                            content: streaming_thinking.thinking.clone(),
                            add_margin: false,
                            is_transcript_mode: true,
                            verbose: props.verbose,
                            expand_by_default: expand_thinking,
                            hide_in_transcript: false,
                        )
                    }
                }
                .into(),
            );
        }

        // REPL owns SpinnerWithVerb as a sibling of Messages (CC
        // `screens/REPL.tsx`), so Messages only retains the trailing spacer
        // when it owns the final visible row. During non-streaming loading the
        // REPL-owned spinner supplies the final row and spacer.
        // The existing interactive terminal spacer is not a CC Messages row;
        // headless exports preserve the source fragment's exact final newline.
        if props.render_range.is_none()
            && (props.streaming_text.is_some() || (has_rendered_rows && !props.is_loading))
        {
            children.push(element! { View(height: 1u32) {} }.into());
        }

        let child_count = children.len();
        updater.update_children(children, None);
        if let Some(start) = profile_start {
            let elapsed = start.elapsed();
            if elapsed >= Duration::from_millis(5) {
                eprintln!(
                    "cometix-component name=Messages action=update elapsed={:?} prepare={:?} children={} messages_len={} collapsed_len={} is_loading={} streaming_len={} columns={}",
                    elapsed,
                    prepare_elapsed.unwrap_or_default(),
                    child_count,
                    props.messages.len(),
                    prepared.collapsed.len(),
                    props.is_loading,
                    props.streaming_text.as_ref().map_or(0, String::len),
                    terminal_cols,
                );
            }
        }
    }
}

/// Maps to CC `components/Messages.tsx:249-313` `Props` subset.
#[derive(Default, Props)]
pub struct MessagesProps {
    /// Maps to: CC `Messages.tsx:314-320,677-684` post-collapse export slice.
    pub render_range: Option<(usize, usize)>,
    pub messages: Arc<Vec<RenderableMessage>>,
    /// Maps to: CC `Messages.tsx:262` `conversationId` (REPL.tsx:2017).
    pub conversation_id: u64,
    pub verbose: bool,
    pub screen: Screen,
    pub show_all_in_transcript: bool,
    pub hide_logo: bool,
    pub is_loading: bool,
    /// Maps to CC `Messages.tsx:266` `agentDefinitions?`.
    pub agent_definitions: Option<Arc<AgentDefinitionsResult>>,
    /// Maps to: CC `Messages.tsx:254-258` `toolJSX` — see
    /// `MessagesImplProps::local_command_ui_pauses_animation`. The prompt site
    /// passes REPL's (REPL.tsx:6165); the transcript site passes `null`
    /// (:5824), which is this field's default.
    pub local_command_ui_pauses_animation: bool,
    /// Maps to: CC `Messages.tsx:259` `toolUseConfirmQueue`, of which only
    /// the length is read. Transcript site: `[]` (:5825).
    pub tool_use_confirm_queue_len: usize,
    /// Maps to: CC `Messages.tsx:261` `isMessageSelectorVisible`. Transcript
    /// site: `false` (:5827).
    pub is_message_selector_visible: bool,
    pub streaming_text: Option<String>,
    pub classifier_checking_tool_use_id: Option<String>,
    pub classifier_checking_is_auto: bool,
    /// Maps to: CC `Messages.tsx:260` `inProgressToolUseIDs: Set<string>` —
    /// REPL-owned state (`REPL.tsx:1897`) passed down, not re-derived here.
    pub in_progress_tool_use_ids: Arc<HashSet<String>>,
    /// Maps to: CC `Messages.tsx:264` `streamingToolUses`, reduced at `:690` to
    /// the id set. REPL-owned (`REPL.tsx:1255`).
    pub streaming_tool_use_ids: Arc<HashSet<String>>,
    /// Maps to: CC `Messages.tsx:251` `tools: Tools` — the live main-loop pool
    /// REPL hands down at `REPL.tsx:5821` (transcript) and `:6162` (prompt).
    pub tools: Arc<Vec<crate::types::tools::Tool>>,
    /// Maps to: CC `Messages.tsx:272` `hidePastThinking` — `true` only from
    /// the transcript site (`REPL.tsx:5835`).
    pub hide_past_thinking: bool,
    /// Maps to: CC `Messages.tsx:274` `streamingThinking` — passed only from
    /// the transcript site (`REPL.tsx:5836`).
    pub streaming_thinking: Option<Arc<crate::utils::messages::StreamingThinking>>,
    /// Maps to: CC `Messages.tsx:278` `isBriefOnly` — the prompt site passes
    /// `viewedAgentTask ? false : isBriefOnly` (`REPL.tsx:6183`), the
    /// transcript site nothing.
    pub is_brief_only: bool,
}

/// Maps to CC `components/Messages.tsx`.
///
/// Message normalization, LogoHeader, rows, streaming preview, and the
/// complete retained frame remain in this component. Static rows stay mounted;
/// iocraft's inline backend owns any geometry-triggered terminal reset.
#[component]
pub fn Messages(props: &MessagesProps) -> impl Into<AnyElement<'static>> {
    let is_transcript_mode = props.screen == Screen::Transcript;

    element! {
        MessagesImpl(
            render_range: props.render_range,
            messages: Arc::clone(&props.messages),
            conversation_id: props.conversation_id,
            is_loading: props.is_loading,
            verbose: props.verbose,
            is_transcript_mode: is_transcript_mode,
            show_all_in_transcript: props.show_all_in_transcript,
            show_logo: !props.hide_logo,
            agent_definitions: props.agent_definitions.clone(),
            local_command_ui_pauses_animation: props.local_command_ui_pauses_animation,
            tool_use_confirm_queue_len: props.tool_use_confirm_queue_len,
            is_message_selector_visible: props.is_message_selector_visible,
            streaming_text: props.streaming_text.clone(),
            classifier_checking_tool_use_id: props.classifier_checking_tool_use_id.clone(),
            classifier_checking_is_auto: props.classifier_checking_is_auto,
            in_progress_tool_use_ids: Arc::clone(&props.in_progress_tool_use_ids),
            streaming_tool_use_ids: Arc::clone(&props.streaming_tool_use_ids),
            tools: Arc::clone(&props.tools),
            hide_past_thinking: props.hide_past_thinking,
            streaming_thinking: props.streaming_thinking.clone(),
            is_brief_only: props.is_brief_only,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::message::{SystemMessageLevel, ToolResultStatus, ToolUseStatus};
    use crate::utils::claudemd::MAX_MEMORY_CHARACTER_COUNT;
    use crate::utils::feature_flags::FeatureFlag;
    use crate::utils::test_env::{
        EnvVarGuard, FeatureOverrideGuard, TEST_ENV_LOCK, TempProjectDir,
    };
    use crate::utils::theme;
    use futures::StreamExt;

    /// Maps to: CC `Messages.tsx:209-247` `dropTextInBriefTurns` — a turn
    /// that called SendUserMessage drops its assistant text rows; tool rows,
    /// the Brief call itself, and text in turns without a Brief call all
    /// stay. Tool_result and meta user rows do not advance the turn counter.
    #[test]
    fn drop_text_in_brief_turns_matches_official_turn_scoping() {
        use crate::types::message::{AssistantContent, ToolUseBlock, UserContent};
        let user = |uuid: &str, text: &str| {
            RenderableMessage::user_block(uuid, UserContent::Text(text.to_string().into()))
        };
        let assistant_text = |uuid: &str, text: &str| {
            RenderableMessage::assistant_block(
                uuid,
                AssistantContent::Text(text.to_string().into()),
            )
        };
        let brief_use = |uuid: &str, id: &str| {
            RenderableMessage::assistant_block(
                uuid,
                AssistantContent::ToolUse(ToolUseBlock {
                    id: crate::types::ids::ToolUseId(id.to_string()),
                    name: crate::tools::brief_tool::prompt::BRIEF_TOOL_NAME.to_string(),
                    input: serde_json::json!({"message": "answer"}),
                }),
            )
        };
        let tool_result = |uuid: &str, id: &str| {
            RenderableMessage::user_block(
                uuid,
                UserContent::ToolResult(crate::types::message::ToolResult {
                    tool_use_id: crate::types::ids::ToolUseId(id.to_string()),
                    content: "Message delivered to user.".to_string(),
                    is_error: false,
                    content_blocks: Vec::new(),
                    tool_use_result: Some(serde_json::json!({"message": "answer"})),
                }),
            )
        };

        // Turn 1 calls Brief: its working-notes text drops, even the text
        // that follows the tool_result (same turn — tool_result rows do not
        // advance the counter). Turn 2 has no Brief call: text stays.
        let history = vec![
            user("u1", "question"),
            assistant_text("a1", "working notes"),
            brief_use("b1", "toolu-brief-1"),
            tool_result("r1", "toolu-brief-1"),
            assistant_text("a2", "post-result notes"),
            user("u2", "follow-up"),
            assistant_text("a3", "plain answer"),
        ];
        let names = [crate::tools::brief_tool::prompt::BRIEF_TOOL_NAME];
        let kept = drop_text_in_brief_turns(history, &names);
        let uuids: Vec<&str> = kept.iter().map(|row| row.uuid.as_str()).collect();
        assert_eq!(uuids, vec!["u1", "b1", "r1", "u2", "a3"]);

        // No Brief call anywhere: the pass is the identity.
        let untouched = vec![user("u1", "question"), assistant_text("a1", "plain answer")];
        assert_eq!(
            drop_text_in_brief_turns(untouched.clone(), &names),
            untouched
        );

        // The legacy `Brief` alias is NOT in CC's nameSet — exact match only.
        let legacy = vec![
            user("u1", "question"),
            assistant_text("a1", "working notes"),
            RenderableMessage::assistant_block(
                "b1",
                AssistantContent::ToolUse(ToolUseBlock {
                    id: crate::types::ids::ToolUseId("toolu-legacy".to_string()),
                    name: "Brief".to_string(),
                    input: serde_json::json!({"message": "answer"}),
                }),
            ),
        ];
        assert_eq!(drop_text_in_brief_turns(legacy.clone(), &names), legacy);
    }

    /// A one-turn history that calls SendUserMessage, then a turn that does
    /// not: user `question`, text `working notes`, the Brief call and its
    /// result (`the answer`), user `follow-up`, text `plain answer`.
    fn brief_history() -> Vec<RenderableMessage> {
        use crate::types::message::{AssistantContent, ToolUseBlock, UserContent};
        vec![
            RenderableMessage::user("u1", "question"),
            RenderableMessage::assistant_block(
                "a1",
                AssistantContent::Text("working notes".to_string().into()),
            ),
            RenderableMessage::assistant_block(
                "b1",
                AssistantContent::ToolUse(ToolUseBlock {
                    id: crate::types::ids::ToolUseId("toolu-brief".to_string()),
                    name: crate::tools::brief_tool::prompt::BRIEF_TOOL_NAME.to_string(),
                    input: serde_json::json!({"message": "the answer"}),
                }),
            ),
            RenderableMessage::user_block(
                "r1",
                UserContent::ToolResult(crate::types::message::ToolResult {
                    tool_use_id: crate::types::ids::ToolUseId("toolu-brief".to_string()),
                    content: "Message delivered to user.".to_string(),
                    is_error: false,
                    content_blocks: Vec::new(),
                    tool_use_result: Some(serde_json::json!({"message": "the answer"})),
                }),
            ),
            RenderableMessage::user("u2", "follow-up"),
            RenderableMessage::assistant_block(
                "a2",
                AssistantContent::Text("plain answer".to_string().into()),
            ),
        ]
    }

    /// Maps to: CC `Messages.tsx:119-195` `filterForBriefTool`: the Brief
    /// call and its result, real user input and the user's queued prompt
    /// stay; assistant text, other tools' results, meta rows, per-turn
    /// `api_metrics` and queued notifications drop; other system rows and an
    /// API error stay.
    #[test]
    fn filter_for_brief_tool_keeps_the_brief_turns_and_the_users_input() {
        use crate::types::message::{
            AssistantContent, AssistantMessageIdentity, SystemBase, ToolUseBlock, UserContent,
        };
        let queued = |uuid: &str, mode: &str| RenderableMessage {
            uuid: uuid.to_string(),
            kind: RenderableMessageKind::Attachment(Attachment::QueuedCommand {
                prompt: serde_json::json!("typed meanwhile"),
                source_uuid: None,
                image_paste_ids: None,
                command_mode: Some(mode.to_string()),
                origin: None,
                is_meta: None,
            }),
        };
        let mut history = brief_history();
        history.extend([
            RenderableMessage::assistant_block(
                "t1",
                AssistantContent::ToolUse(ToolUseBlock {
                    id: crate::types::ids::ToolUseId("toolu-read".to_string()),
                    name: "Read".to_string(),
                    input: serde_json::json!({"file_path": "a.rs"}),
                }),
            ),
            RenderableMessage::user_block(
                "t2",
                UserContent::ToolResult(crate::types::message::ToolResult {
                    tool_use_id: crate::types::ids::ToolUseId("toolu-read".to_string()),
                    content: "fn main() {}".to_string(),
                    is_error: false,
                    content_blocks: Vec::new(),
                    tool_use_result: None,
                }),
            ),
            RenderableMessage::user_block("m1", UserContent::MetaText("tick".to_string().into())),
            RenderableMessage::system("s1", "compacted"),
            RenderableMessage {
                uuid: "s2".to_string(),
                kind: RenderableMessageKind::System(SystemMessage::ApiMetrics {
                    base: SystemBase::with_uuid("s2"),
                    ttft_ms: None,
                    otps: None,
                    is_p50: None,
                    hook_duration_ms: None,
                    turn_duration_ms: None,
                    tool_duration_ms: None,
                    classifier_duration_ms: None,
                    tool_count: None,
                    hook_count: None,
                    classifier_count: None,
                    config_write_count: None,
                }),
            },
            RenderableMessage::assistant_blocks(
                "e1",
                vec![
                    AssistantContent::Text("API Error: overloaded".to_string().into()),
                    AssistantContent::MessageIdentity(AssistantMessageIdentity {
                        is_api_error_message: true,
                        ..Default::default()
                    }),
                ],
            ),
            queued("q1", "prompt"),
            queued("q2", "task-notification"),
        ]);
        let kept = filter_for_brief_tool(
            history,
            &[crate::tools::brief_tool::prompt::BRIEF_TOOL_NAME],
        );
        let uuids: Vec<&str> = kept.iter().map(|row| row.uuid.as_str()).collect();
        assert_eq!(uuids, vec!["u1", "b1", "r1", "u2", "s1", "e1", "q1"]);
    }

    /// Renders `history` through Messages under a default AppState.
    fn render_brief_messages(
        history: Vec<RenderableMessage>,
        screen: Screen,
        is_brief_only: bool,
        streaming_text: Option<&str>,
    ) -> String {
        let input = Arc::new(history);
        let tools = Arc::new(crate::tools::get_all_base_tools());
        let streaming_text = streaming_text.map(str::to_string);
        let current_theme = *theme::current();
        element! {
            ContextProvider(value: Context::owned(current_theme)) {
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        Messages(
                            messages: Arc::clone(&input),
                            tools: Arc::clone(&tools),
                            screen: screen,
                            verbose: screen == Screen::Transcript,
                            hide_logo: true,
                            is_loading: streaming_text.is_some(),
                            streaming_text: streaming_text.clone(),
                            is_brief_only: is_brief_only,
                        )
                    }.into_any()),
                )
            }
        }
        .render(Some(100))
        .to_string()
    }

    /// CC `Messages.tsx:600-623` with KAIROS_BRIEF on, as in the production
    /// build: brief-only shows the SendUserMessage turn and the user's input;
    /// the default view drops only the text of the turn that called it; the
    /// transcript screen is unfiltered.
    #[test]
    fn the_production_build_filters_messages_by_the_brief_view() {
        let brief_only = render_brief_messages(brief_history(), Screen::Prompt, true, None);
        for shown in ["question", "the answer", "follow-up"] {
            assert!(brief_only.contains(shown), "{shown}; canvas=\n{brief_only}");
        }
        for hidden in ["working notes", "plain answer"] {
            assert!(
                !brief_only.contains(hidden),
                "{hidden}; canvas=\n{brief_only}"
            );
        }

        let default = render_brief_messages(brief_history(), Screen::Prompt, false, None);
        assert!(!default.contains("working notes"), "canvas=\n{default}");
        assert!(default.contains("plain answer"), "canvas=\n{default}");

        for is_brief_only in [false, true] {
            let transcript =
                render_brief_messages(brief_history(), Screen::Transcript, is_brief_only, None);
            assert!(
                transcript.contains("working notes") && transcript.contains("plain answer"),
                "is_brief_only={is_brief_only}; canvas=\n{transcript}"
            );
        }
    }

    /// Without the brief build features there is no filter at all. Set before
    /// the list mounts.
    #[test]
    fn no_brief_filtering_without_the_brief_build_features() {
        let _brief = FeatureOverrideGuard::set(FeatureFlag::KairosBrief, false);
        let canvas = render_brief_messages(brief_history(), Screen::Prompt, true, None);
        assert!(canvas.contains("working notes"), "canvas=\n{canvas}");
        assert!(canvas.contains("plain answer"), "canvas=\n{canvas}");
    }

    /// CC `Messages.tsx:979`: brief-only hides the streaming preview.
    #[test]
    fn the_brief_only_view_hides_the_streaming_text() {
        let history = vec![RenderableMessage::user("u1", "question")];
        let shown = render_brief_messages(
            history.clone(),
            Screen::Prompt,
            false,
            Some("streamed words"),
        );
        assert!(shown.contains("streamed words"), "canvas=\n{shown}");
        let hidden = render_brief_messages(history, Screen::Prompt, true, Some("streamed words"));
        assert!(!hidden.contains("streamed words"), "canvas=\n{hidden}");
    }

    struct TestGlobalConfigGuard(Option<crate::utils::config::GlobalConfig>);

    impl Drop for TestGlobalConfigGuard {
        fn drop(&mut self) {
            crate::utils::config::replace_test_global_config(self.0.take());
        }
    }

    fn message(id: usize) -> RenderableMessage {
        RenderableMessage::user(format!("msg-{id}"), format!("message {id}"))
    }

    fn messages(count: usize) -> Vec<RenderableMessage> {
        (0..count).map(message).collect()
    }

    /// CC `Messages` keeps static rows in the complete next frame. The Rust
    /// component must therefore render the full idle projection rather than
    /// submitting and removing a completed prefix through a second transport.
    #[test]
    fn messages_retains_complete_idle_frame_matches_official_messages() {
        let current_theme = *theme::current();
        let retained = Arc::new(messages(3));
        let rendered = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        Messages(
                            messages: Arc::clone(&retained),
                            hide_logo: true,
                            is_loading: false,
                        )
                    }.into_any()),
                )
            }
        }
        .render(Some(80))
        .to_string();

        for index in 0..3 {
            assert!(
                rendered.contains(&format!("message {index}")),
                "complete retained frame lost row {index}; canvas=\n{rendered}"
            );
        }
    }

    /// UI-037: a permission rejected with Esc leaves the tool's REJECT result
    /// and the `[Request interrupted by user for tool use]` marker. CC shows
    /// one line under the tool — the rejected row (`UserToolRejectMessage` →
    /// `FallbackToolUseRejectedMessage`) — and drops the marker
    /// (`Messages.tsx:437`, `utils/messages.ts:715-718`).
    #[test]
    fn a_rejected_tool_shows_one_interrupted_line() {
        // Fullscreen off, as in the external build that was checked live:
        // `isFullscreenEnvEnabled()` defaults on for internal builds
        // (`utils/fullscreen.ts:128`), which makes every Bash call collapsible
        // (`utils/collapseReadSearch.ts:221-226`) and folds this one into a
        // read/search group.
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _fullscreen = EnvVarGuard::set("CLAUDE_CODE_NO_FLICKER", "0");
        let current_theme = *theme::current();
        let rows = Arc::new(vec![
            tool_use_named("a1", "toolu_rejected", "Bash", "touch x"),
            tool_result("r1", "toolu_rejected", ToolResultStatus::Rejected),
            RenderableMessage::user("m1", crate::utils::messages::INTERRUPT_MESSAGE_FOR_TOOL_USE),
        ]);
        let tools = Arc::new(crate::tools::get_all_base_tools());
        let rendered = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        Messages(
                            messages: Arc::clone(&rows),
                            tools: Arc::clone(&tools),
                            hide_logo: true,
                            is_loading: false,
                        )
                    }.into_any()),
                )
            }
        }
        .render(Some(80))
        .to_string();

        assert_eq!(
            rendered.matches("Interrupted").count(),
            1,
            "canvas=\n{rendered}"
        );
        assert!(
            rendered.contains("Interrupted · What should Claude do instead?"),
            "canvas=\n{rendered}"
        );
    }

    /// CC `Messages.tsx:1105-1107` makes every transcript row static, which
    /// only gates the row memo: `SystemAPIErrorMessage`'s own `useInterval`
    /// keeps repainting it (`SystemAPIErrorMessage.tsx:25-30`), since Ink
    /// restores only clean nodes from its cache
    /// (`render-node-to-output.ts:452-480`). Mounted from the `Messages` root so
    /// the row sits behind the same `Memo` and `CachedSubtree` as in the REPL.
    #[test]
    fn transcript_api_error_row_keeps_counting_down_from_the_messages_root() {
        use futures::StreamExt;
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _timeout = EnvVarGuard::unset("API_TIMEOUT_MS");
        let current_theme = *theme::current();
        let rows = Arc::new(vec![
            RenderableMessage::user("u1", "hello"),
            RenderableMessage {
                uuid: "api1".to_string(),
                kind: RenderableMessageKind::System(SystemMessage::ApiError {
                    base: crate::types::message::SystemBase::with_uuid("api1"),
                    error: "Overloaded".to_string(),
                    retry_in_ms: 3000,
                    retry_attempt: 4,
                    max_retries: 10,
                }),
            },
        ]);
        let mut app = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        Messages(
                            messages: Arc::clone(&rows),
                            hide_logo: true,
                            is_loading: true,
                            screen: Screen::Transcript,
                        )
                    }.into_any()),
                )
            }
        };
        futures::executor::block_on(async {
            let (_keys, events) = async_channel::unbounded::<TerminalEvent>();
            let mut frames =
                Box::pin(app.mock_terminal_render_loop(MockTerminalConfig::with_events(events)));
            // Every second must be painted: a frame that already shows a
            // smaller number means the expected one was covered up.
            let seconds_shown = |text: &str| {
                let rest = text.split("Retrying in ").nth(1)?;
                rest.split(' ').next()?.parse::<u32>().ok()
            };
            for expected in [3u32, 2, 1] {
                loop {
                    let text = frames.next().await.expect("the list ended").to_string();
                    match seconds_shown(&text) {
                        Some(shown) if shown == expected => break,
                        Some(shown) if shown < expected => {
                            panic!("{expected} seconds was never painted:\n{text}")
                        }
                        _ => {}
                    }
                }
            }
        });
    }

    /// The whole `tools` prop chain, mounted at its head.
    ///
    /// CC threads the main-loop pool `REPL.tsx:5821`/`:6162` → `Messages.tsx:251`
    /// → `:822` → `MessageRow.tsx:201` → `Message.tsx:250` →
    /// `GroupedToolUseContent.tsx:16` → `:69` → `AgentTool/UI.tsx:835` → `:847`
    /// → `:1096` `findToolByName`. Every hop here is an iocraft prop, and
    /// iocraft props derive `Default`, so a dropped hop compiles — it silently
    /// degrades to an EMPTY pool instead. This test is that compile error's
    /// stand-in: rendering `Messages` with a pool that carries the nested tool
    /// must reach the agent progress line, and rendering it without must not.
    /// Drop the prop at ANY hop and the first assertion fails.
    #[test]
    fn the_tools_prop_reaches_the_agent_progress_line_from_the_messages_root() {
        // Two Agent tool_uses out of ONE assistant message: `apply_grouping`
        // keeps a singleton ungrouped (CC `groupToolUses.ts`), and only the
        // grouped row reaches `GroupedToolUseContent`.
        let agent_row = |uuid: &str, tool_use_id: &str, description: &str| {
            tool_use_in_message(
                uuid,
                "msg-agents",
                tool_use_id,
                "Agent",
                Some(serde_json::json!({
                    "description": description,
                    "prompt": "do the work",
                })),
                description,
            )
        };
        let nested =
            |uuid: &str, block: crate::types::message::AssistantContent| RenderableMessage {
                uuid: format!("progress-{uuid}"),
                kind: RenderableMessageKind::Progress {
                    tool_use_id: "toolu_agent_1".to_string(),
                    parent_tool_use_id: "toolu_agent_1".to_string(),
                    data: ToolUseProgressMessage::AgentProgress {
                        message: Box::new(RenderableMessage::assistant_block(
                            format!("nested-{uuid}"),
                            block,
                        )),
                        prompt: String::new(),
                        agent_id: "agent-1".to_string(),
                    },
                },
            };
        let input = Arc::new(vec![
            agent_row("agent-1", "toolu_agent_1", "Inspect auth"),
            agent_row("agent-2", "toolu_agent_2", "Inspect storage"),
            nested(
                "use",
                crate::types::message::AssistantContent::ToolUse(
                    crate::types::message::ToolUseBlock {
                        id: crate::types::ids::ToolUseId("nested_1".to_string()),
                        name: "Read".to_string(),
                        input: serde_json::json!({ "file_path": "src/a.rs" }),
                    },
                ),
            ),
            RenderableMessage {
                uuid: "progress-result".to_string(),
                kind: RenderableMessageKind::Progress {
                    tool_use_id: "toolu_agent_1".to_string(),
                    parent_tool_use_id: "toolu_agent_1".to_string(),
                    data: ToolUseProgressMessage::AgentProgress {
                        message: Box::new(RenderableMessage::user_tool_result(
                            "nested-result",
                            "nested_1",
                            "ok",
                            false,
                        )),
                        prompt: String::new(),
                        agent_id: "agent-1".to_string(),
                    },
                },
            },
        ]);

        let render = |names: &[&str]| {
            let input = Arc::clone(&input);
            let tools = Arc::new(
                names
                    .iter()
                    .map(|name| crate::types::tools::Tool {
                        name: (*name).to_string(),
                        ..Default::default()
                    })
                    .collect::<Vec<_>>(),
            );
            let current_theme = *theme::current();
            element! {
                ContextProvider(value: Context::owned(current_theme)) {
                    crate::state::app_state::AppStateProvider(
                        children: crate::state::app_state::ProviderChildren::new(move || element! {
                            Messages(
                                messages: Arc::clone(&input),
                                hide_logo: true,
                                is_loading: false,
                                tools: Arc::clone(&tools),
                            )
                        }.into_any()),
                    )
                }
            }
            .render(Some(100))
            .to_string()
        };

        // Read is in the pool: `tool.userFacingName` + `tool.getToolUseSummary`
        // (`UI.tsx:1105-1116`).
        let pooled = render(&["Agent", "Read"]);
        assert!(pooled.contains("Read: src/a.rs"), "canvas=\n{pooled}");

        // Read narrowed out of the pool: the raw wire name and no summary
        // (`UI.tsx:1096-1098`).
        let unpooled = render(&["Agent"]);
        assert!(
            !unpooled.contains("src/a.rs"),
            "an unpooled tool must not reach its own getToolUseSummary; canvas=\n{unpooled}"
        );
    }

    #[derive(Default, Props)]
    struct MessagesPromptOnlyRerenderProbeProps {
        pub is_loading: bool,
    }

    #[component]
    fn MessagesPromptOnlyRerenderProbe(
        props: &MessagesPromptOnlyRerenderProbeProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        let mut system = hooks.use_context_mut::<SystemContext>();
        let mut tick = hooks.use_state(|| 0u8);
        let stable_messages = hooks.use_const(|| Arc::new(messages(3)));
        if tick.get() < 2 {
            tick += 1;
        } else {
            system.exit();
        }

        let current_theme = *theme::current();
        // Captured by value: the children thunk is `Fn` and outlives this body.
        let is_loading_for_tree = props.is_loading;
        let tick_for_tree = tick.get();

        element! {
            ContextProvider(value: Context::owned(current_theme)) {
                // MessagesImpl reads `expand_thinking` / `expand_collapsed_read_search`.
                // Default AppState has both `true`, which is exactly what the
                // removed `.unwrap_or(true)` supplied — so these harnesses render
                // what they always rendered, they just get it from the store now.
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        View(flex_direction: FlexDirection::Column, width: 80u32) {
                            Messages(messages: Arc::clone(&stable_messages), is_loading: is_loading_for_tree)
                            Text(content: format!("tick {}", tick_for_tree))
                        }
                    }.into_any()),
                )
            }
        }
    }

    fn render_prompt_only_probe(is_loading: bool) -> String {
        let canvases = futures::executor::block_on(
            element!(MessagesPromptOnlyRerenderProbe(is_loading: is_loading))
                .mock_terminal_render_loop(MockTerminalConfig::default().with_size(80, 24))
                .collect::<Vec<_>>(),
        );
        canvases
            .last()
            .expect("mock render should produce a final canvas")
            .to_string()
    }

    /// CC `Messages.tsx:78-95`: LogoHeader puts StatusNotices one blank line
    /// under the logo (`gap={1}`); StatusNotices reads the memory files
    /// itself and draws nothing until they arrive (the Suspense fallback).
    #[test]
    fn messages_logo_header_renders_status_notices_at_official_boundary() {
        use crate::utils::test_render::{KeyBatch, play_keys};
        const NOTICE: &str = "Large CLAUDE.md will impact performance";
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let large = "x".repeat(MAX_MEMORY_CHARACTER_COUNT + 1);
        let _project = TempProjectDir::with_files(&[("CLAUDE.md", &large)]);
        let current_theme = *theme::current();
        let messages = Arc::new(vec![RenderableMessage::user("u1", "hello")]);

        eprintln!("waiting for: the large CLAUDE.md notice under the logo");
        let played = play_keys(
            element! {
                ContextProvider(value: Context::owned(current_theme)) {
                    crate::state::app_state::AppStateProvider(
                        children: crate::state::app_state::ProviderChildren::new(move || element! {
                            Messages(
                                messages: Arc::clone(&messages),
                                hide_logo: false,
                                agent_definitions: Some(Arc::new(AgentDefinitionsResult::default())),
                            )
                        }.into_any()),
                    )
                }
            }
            .into_any(),
            (120, 40),
            vec![KeyBatch::after(NOTICE, Vec::new())],
        );

        let first = played.frames[0].to_string();
        assert!(!first.contains(NOTICE), "canvas=\n{first}");
        let rendered = played.settled[0].to_string();
        assert!(rendered.contains("hello"), "canvas=\n{rendered}");
        // The gap: the line above the notice is blank.
        let lines = rendered.lines().collect::<Vec<_>>();
        let notice_line = lines
            .iter()
            .position(|line| line.contains(NOTICE))
            .expect("notice line");
        assert!(
            notice_line > 0 && lines[notice_line - 1].trim().is_empty(),
            "canvas=\n{rendered}"
        );
    }

    #[derive(Default, Props)]
    struct ResizeKeyProbeProps {
        agent_definitions: Option<Arc<AgentDefinitionsResult>>,
    }

    /// Messages under a key counter, so a key after a resize gives a frame
    /// that shows the resize handled.
    #[component]
    fn ResizeKeyProbe(
        props: &ResizeKeyProbeProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        let mut keys = hooks.use_state(|| 0usize);
        hooks.use_terminal_events(move |event| {
            if let TerminalEvent::Key(key) = event {
                if key.kind == KeyEventKind::Press {
                    keys.set(keys.get() + 1);
                }
            }
        });
        let messages = hooks.use_const(|| Arc::new(vec![RenderableMessage::user("u1", "hello")]));
        let agent_definitions = props.agent_definitions.clone();
        element! {
            View(flex_direction: FlexDirection::Column) {
                Text(content: format!("keys={}", keys.get()))
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        Messages(
                            messages: Arc::clone(&messages),
                            hide_logo: false,
                            agent_definitions: agent_definitions.clone(),
                        )
                    }.into_any()),
                )
            }
        }
    }

    /// React re-renders only the component whose state changed, so LogoV2
    /// taking a new terminal size does not re-render StatusNotices (which
    /// would read the auth sources again). iocraft re-runs LogoHeader on
    /// LogoV2's update; the Memo around StatusNotices keeps it out.
    #[test]
    fn a_logo_update_does_not_re_evaluate_the_status_notices() {
        const NOTICE: &str = "Large CLAUDE.md will impact performance";
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let large = "x".repeat(MAX_MEMORY_CHARACTER_COUNT + 1);
        let _project = TempProjectDir::with_files(&[("CLAUDE.md", &large)]);
        let current_theme = *theme::current();
        let (events_tx, events) = async_channel::unbounded();

        futures::executor::block_on(async {
            let mut app = element! {
                ContextProvider(value: Context::owned(current_theme)) {
                    ResizeKeyProbe(agent_definitions: Some(Arc::new(AgentDefinitionsResult::default())))
                }
            };
            let mut render_loop = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(120, 40),
            ));
            eprintln!("waiting for: the status notice");
            loop {
                let canvas = render_loop.next().await.expect("frame");
                if canvas.to_string().contains(NOTICE) {
                    break;
                }
            }
            reset_logo_header_render_count();
            crate::components::status_notices::STATUS_NOTICES_EVALUATIONS
                .with(|count| count.set(0));

            events_tx
                .try_send(TerminalEvent::Resize(100, 40))
                .expect("event channel open");
            events_tx
                .try_send(TerminalEvent::Key(KeyEvent::new(
                    KeyEventKind::Press,
                    KeyCode::F(1),
                )))
                .expect("event channel open");
            eprintln!("waiting for: keys=1");
            loop {
                let canvas = render_loop.next().await.expect("frame");
                if canvas.to_string().contains("keys=1") {
                    break;
                }
            }
        });

        assert!(
            logo_header_render_count() > 0,
            "the resize never reached LogoV2, so this checks nothing"
        );
        assert_eq!(
            crate::components::status_notices::STATUS_NOTICES_EVALUATIONS
                .with(std::cell::Cell::get),
            0
        );
    }

    #[test]
    fn messages_loading_state_does_not_render_repl_owned_spinner() {
        let current_theme = *theme::current();
        let rendered = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        Messages(
                            messages: Arc::new(Vec::new()),
                            hide_logo: true,
                            is_loading: true,
                        )
                    }.into_any()),
                )
            }
        }
        .render(Some(80))
        .to_string();

        assert!(
            rendered.trim().is_empty(),
            "Messages must not render REPL-owned SpinnerWithVerb; canvas=\n{rendered}"
        );
    }

    /// AppState of a swarm worker waiting on its leader for `tool_use_id`
    /// (swarmWorkerHandler.ts:62-65).
    fn worker_waiting_on(tool_use_id: &str) -> crate::state::app_state_store::AppState {
        crate::state::app_state_store::AppState {
            pending_worker_request: Some(Arc::new(
                crate::hooks::use_inbox_poller::PendingWorkerRequest {
                    tool_name: "Bash".to_string(),
                    tool_use_id: tool_use_id.to_string(),
                    description: "echo permission-gated".to_string(),
                },
            )),
            ..Default::default()
        }
    }

    #[derive(Default, Props)]
    struct PendingWorkerRequestFlipProbeProps {
        pub store: Option<crate::state::store::AppStore>,
    }

    /// A sibling subscriber whose text always changes with the probe's write,
    /// so that write is guaranteed to produce a frame whether or not the tool
    /// row updates.
    #[component]
    fn VerboseEcho(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let verbose = crate::state::app_state::use_app_state(&mut hooks, |state| state.verbose);
        element! { Text(content: format!("verbose={verbose}")) }
    }

    /// A running tool row while the worker waits on it. The test drives the
    /// store from outside between captured frames, so Messages' props and the
    /// idle `is_loading` never change and every memo above the row bails.
    #[component]
    fn PendingWorkerRequestFlipProbe(
        props: &PendingWorkerRequestFlipProbeProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        let store = props.store.clone().expect("probe store");
        let messages = hooks.use_const(|| {
            Arc::new(vec![tool_use_named_with_input(
                "assistant-tool",
                "toolu_1",
                "Bash",
                None,
                "echo permission-gated",
            )])
        });
        let in_progress = hooks
            .use_const(|| Arc::new(["toolu_1".to_string()].into_iter().collect::<HashSet<_>>()));
        let current_theme = *theme::current();
        element! {
            ContextProvider(value: Context::owned(current_theme)) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(store),
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        View(flex_direction: FlexDirection::Column) {
                            Messages(
                                messages: Arc::clone(&messages),
                                is_loading: false,
                                in_progress_tool_use_ids: Arc::clone(&in_progress),
                            )
                            VerboseEcho
                        }
                    }.into_any()),
                )
            }
        }
    }

    #[test]
    fn messages_idle_tool_row_follows_a_pending_worker_request_store_write() {
        // Contract D: the row's own AppState subscription gets past the
        // MessagesImpl / MessageRows / MessageRow bailouts, as CC's
        // `useSyncExternalStore` subscriber re-renders past memoized parents.
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _fullscreen = EnvVarGuard::set("CLAUDE_CODE_NO_FLICKER", "0");
        let store = crate::state::store::AppStore::new(worker_waiting_on("toolu_1"), None);
        // Frame-driven, no timers: take the mount frame, answer the worker
        // request, then take the frame that write produces. The same write
        // flips `verbose` for the sibling echo, so a frame always follows.
        let (mounted, answered) = futures::executor::block_on(async {
            let mut probe = element!(PendingWorkerRequestFlipProbe(store: Some(store.clone())));
            let frames =
                probe.mock_terminal_render_loop(MockTerminalConfig::default().with_size(100, 24));
            futures::pin_mut!(frames);
            let mounted = frames.next().await.expect("mount frame").to_string();
            store.replace_with(|state| {
                state.pending_worker_request = None;
                state.verbose = true;
            });
            let mut answered = frames
                .next()
                .await
                .expect("frame after the write")
                .to_string();
            // Settle past any intermediate frame to the one showing the write.
            while !answered.contains("verbose=true") {
                answered = frames
                    .next()
                    .await
                    .expect("frame showing the write")
                    .to_string();
            }
            (mounted, answered)
        });
        assert!(
            mounted.contains("Waiting for permission…"),
            "mount frame:\n{mounted}"
        );
        assert!(mounted.contains("verbose=false"), "mount frame:\n{mounted}");
        assert!(
            !answered.contains("Waiting for permission…"),
            "frame after the write:\n{answered}"
        );
    }

    /// Messages whose only changing prop is `isBriefOnly`, which the store's
    /// `verbose` stands in for.
    #[component]
    fn BriefFlipMessages(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let brief_only = crate::state::app_state::use_app_state(&mut hooks, |state| state.verbose);
        let messages = hooks.use_const(|| Arc::new(brief_history()));
        let tools = hooks.use_const(|| Arc::new(crate::tools::get_all_base_tools()));
        element! {
            Messages(
                messages: Arc::clone(&messages),
                tools: Arc::clone(&tools),
                hide_logo: true,
                is_brief_only: brief_only,
            )
        }
    }

    /// CC's Messages comparator re-renders on an `isBriefOnly` change alone,
    /// so a mounted list follows the view as it flips (ctrl+shift+b, /config).
    #[test]
    fn a_mounted_list_follows_the_brief_only_view() {
        let store = crate::state::store::AppStore::new(Default::default(), None);
        let (default, brief_only) = futures::executor::block_on(async {
            let current_theme = *theme::current();
            let tree_store = store.clone();
            let mut probe = element! {
                ContextProvider(value: Context::owned(current_theme)) {
                    crate::state::app_state::AppStateProvider(
                        prebuilt_store: Some(tree_store),
                        children: crate::state::app_state::ProviderChildren::new(|| element! {
                            View(flex_direction: FlexDirection::Column) {
                                BriefFlipMessages
                                VerboseEcho
                            }
                        }.into_any()),
                    )
                }
            };
            let frames =
                probe.mock_terminal_render_loop(MockTerminalConfig::default().with_size(100, 30));
            futures::pin_mut!(frames);
            let default = frames.next().await.expect("mount frame").to_string();
            store.replace_with(|state| state.verbose = true);
            let mut brief_only = frames
                .next()
                .await
                .expect("frame after the write")
                .to_string();
            while !brief_only.contains("verbose=true") {
                brief_only = frames
                    .next()
                    .await
                    .expect("frame showing the write")
                    .to_string();
            }
            (default, brief_only)
        });
        assert!(default.contains("plain answer"), "mount frame:\n{default}");
        assert!(
            !brief_only.contains("plain answer") && brief_only.contains("the answer"),
            "frame after the flip:\n{brief_only}"
        );
    }

    #[derive(Default, Props)]
    struct InProgressFlipMessagesProps {
        pub is_loading: bool,
    }

    /// Messages whose only changing prop is `inProgressToolUseIDs`: the store's
    /// `verbose` stands in for REPL's `setInProgressToolUseIDs` and picks one
    /// of two fixed sets. Messages' own `verbose` prop stays at its default.
    #[component]
    fn InProgressFlipMessages(
        props: &InProgressFlipMessagesProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        let started = crate::state::app_state::use_app_state(&mut hooks, |state| state.verbose);
        let messages = hooks.use_const(|| {
            Arc::new(vec![tool_use_named_with_input(
                "assistant-tool",
                "toolu_1",
                "Bash",
                None,
                "echo queued-then-running",
            )])
        });
        let queued = hooks.use_const(|| Arc::new(HashSet::new()));
        let running = hooks
            .use_const(|| Arc::new(["toolu_1".to_string()].into_iter().collect::<HashSet<_>>()));
        let in_progress = if started { running } else { queued };
        element! {
            Messages(
                messages: Arc::clone(&messages),
                is_loading: props.is_loading,
                in_progress_tool_use_ids: Arc::clone(&in_progress),
            )
        }
    }

    #[derive(Default, Props)]
    struct InProgressFlipProbeProps {
        pub store: Option<crate::state::store::AppStore>,
        pub is_loading: bool,
    }

    #[component]
    fn InProgressFlipProbe(props: &InProgressFlipProbeProps) -> impl Into<AnyElement<'static>> {
        let store = props.store.clone().expect("probe store");
        let is_loading = props.is_loading;
        let current_theme = *theme::current();
        element! {
            ContextProvider(value: Context::owned(current_theme)) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(store),
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        View(flex_direction: FlexDirection::Column) {
                            InProgressFlipMessages(is_loading: is_loading)
                            VerboseEcho
                        }
                    }.into_any()),
                )
            }
        }
    }

    #[test]
    fn messages_tool_row_follows_an_in_progress_set_change_alone() {
        // CC's Messages comparator re-renders when `inProgressToolUseIDs`
        // stops being `setsEqual` (Messages.tsx:1064-1068), and the row's
        // `isQueued` reads the set (AssistantToolUseMessage.tsx:121). Idle,
        // the MessagesImpl bailout used to swallow the change; loading, the
        // `message-rows` Memo did. Frame-driven: the same write flips the
        // sibling echo, so a frame always follows.
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _fullscreen = EnvVarGuard::set("CLAUDE_CODE_NO_FLICKER", "0");
        for is_loading in [false, true] {
            let store = crate::state::store::AppStore::new(Default::default(), None);
            let (queued, started) = futures::executor::block_on(async {
                let mut probe = element!(InProgressFlipProbe(
                    store: Some(store.clone()),
                    is_loading: is_loading,
                ));
                let frames = probe
                    .mock_terminal_render_loop(MockTerminalConfig::default().with_size(100, 24));
                futures::pin_mut!(frames);
                let queued = frames.next().await.expect("mount frame").to_string();
                store.replace_with(|state| state.verbose = true);
                let mut started = frames
                    .next()
                    .await
                    .expect("frame after the write")
                    .to_string();
                while !started.contains("verbose=true") {
                    started = frames
                        .next()
                        .await
                        .expect("frame showing the write")
                        .to_string();
                }
                (queued, started)
            });
            assert!(
                queued.contains("Waiting…"),
                "is_loading={is_loading} mount frame:\n{queued}"
            );
            // The row itself must still be there, now Running (Bash renders
            // "Running…", BashTool/UI.tsx), not merely gone.
            assert!(
                !started.contains("Waiting…") && started.contains("Running…"),
                "is_loading={is_loading} frame after the set change:\n{started}"
            );
        }
    }

    /// A read group mounted through Messages: running (in progress, loading)
    /// until the store's `verbose` flips, then finished (resolved, idle).
    #[component]
    fn CollapsedGroupFlipMessages(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let finished = crate::state::app_state::use_app_state(&mut hooks, |state| state.verbose);
        let running_messages = hooks.use_const(|| {
            Arc::new(vec![tool_use_named(
                "assistant-read",
                "toolu_read",
                "Read",
                "src/main.rs",
            )])
        });
        let finished_messages = hooks.use_const(|| {
            Arc::new(vec![
                tool_use_named("assistant-read", "toolu_read", "Read", "src/main.rs"),
                tool_result("result-read", "toolu_read", ToolResultStatus::Success),
            ])
        });
        let running = hooks.use_const(|| {
            Arc::new(
                ["toolu_read".to_string()]
                    .into_iter()
                    .collect::<HashSet<_>>(),
            )
        });
        let none = hooks.use_const(|| Arc::new(HashSet::new()));
        let tools = hooks.use_const(|| Arc::new(crate::tools::get_all_base_tools()));
        let (messages, in_progress) = if finished {
            (finished_messages, none)
        } else {
            (running_messages, running)
        };
        element! {
            Messages(
                messages: Arc::clone(&messages),
                tools: Arc::clone(&tools),
                is_loading: !finished,
                in_progress_tool_use_ids: Arc::clone(&in_progress),
            )
        }
    }

    #[derive(Default, Props)]
    struct CollapsedGroupFlipProbeProps {
        pub store: Option<crate::state::store::AppStore>,
    }

    #[component]
    fn CollapsedGroupFlipProbe(
        props: &CollapsedGroupFlipProbeProps,
    ) -> impl Into<AnyElement<'static>> {
        let store = props.store.clone().expect("probe store");
        let current_theme = *theme::current();
        element! {
            ContextProvider(value: Context::owned(current_theme)) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(store),
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        View(flex_direction: FlexDirection::Column) {
                            CollapsedGroupFlipMessages
                            VerboseEcho
                        }
                    }.into_any()),
                )
            }
        }
    }

    /// Mounts `CollapsedGroupFlipProbe` and returns the mount frame and the
    /// first frame showing the store write that finishes the read.
    fn collapsed_group_flip_frames(expand: bool) -> (iocraft::Canvas, iocraft::Canvas) {
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState {
                expand_collapsed_read_search: expand,
                ..Default::default()
            },
            None,
        );
        futures::executor::block_on(async {
            let mut probe = element!(CollapsedGroupFlipProbe(store: Some(store.clone())));
            let frames =
                probe.mock_terminal_render_loop(MockTerminalConfig::default().with_size(100, 24));
            futures::pin_mut!(frames);
            let running = frames.next().await.expect("mount frame");
            store.replace_with(|state| state.verbose = true);
            let mut finished = frames.next().await.expect("frame after the write");
            while !finished.to_string().contains("verbose=true") {
                finished = frames.next().await.expect("frame showing the write");
            }
            (running, finished)
        })
    }

    /// CC `MessageRow.tsx` `isActiveCollapsedGroup` and
    /// `CollapsedReadSearchContent.tsx:46-619`, through Messages: a group whose
    /// read is in progress while loading is active — present tense, ellipsis,
    /// the hint under it — and once the read resolved and the turn ended the
    /// same row reads past tense with no hint. Expanded, the read's row reads
    /// unresolved, then resolved, from the in-progress set and `lookups`.
    #[test]
    fn a_collapsed_group_through_messages_goes_from_active_to_finished() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _fullscreen = EnvVarGuard::set("CLAUDE_CODE_NO_FLICKER", "0");

        let (running, finished) = collapsed_group_flip_frames(false);
        let (running, finished) = (running.to_string(), finished.to_string());
        assert!(
            running.contains("Reading 1 file…") && running.contains("⎿  src/main.rs"),
            "mount frame:\n{running}"
        );
        assert!(
            finished.contains("Read 1 file (ctrl+o to expand)")
                && !finished.contains("Reading")
                && !finished.contains("⎿  src/main.rs"),
            "frame after the read finished:\n{finished}"
        );

        let theme = *theme::current();
        let (running, finished) = collapsed_group_flip_frames(true);
        // The loader is the 2-wide cell before the name; while running it
        // blinks, so its glyph may be a space.
        let loader_color = |canvas: &iocraft::Canvas| {
            let text = canvas.to_string();
            let (y, row) = text
                .lines()
                .enumerate()
                .find(|(_, row)| row.contains("Read(src/main.rs)"))
                .unwrap_or_else(|| panic!("no expanded row:\n{text}"));
            let x = row[..row.find("Read(").unwrap()].chars().count() - 2;
            canvas
                .resolved_text_style(x, y)
                .and_then(|style| style.color)
        };
        assert_ne!(loader_color(&running), Some(theme.success), "{running}");
        assert_eq!(loader_color(&finished), Some(theme.success), "{finished}");
    }

    /// Previews the light theme on `p`; every key bumps a visible count so a
    /// frame always follows.
    #[component]
    fn PreviewLightOnKey(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let preview = crate::components::design_system::theme_provider::use_preview_theme(&hooks);
        let mut presses = hooks.use_state(|| 0usize);
        hooks.use_terminal_events(move |event| {
            let TerminalEvent::Key(key) = event else {
                return;
            };
            if key.kind != KeyEventKind::Press {
                return;
            }
            presses.set(presses.get() + 1);
            match key.code {
                KeyCode::Char('p') => preview.set_preview_theme(
                    crate::utils::theme::ThemeSetting::Named(crate::utils::theme::ThemeName::Light),
                ),
                KeyCode::Char('c') => preview.cancel_preview(),
                _ => {}
            }
        });
        element! { Text(content: format!("presses={}", presses.get())) }
    }

    #[derive(Default, Props)]
    struct ThemeFlipProbeProps {
        pub is_loading: bool,
        pub show_logo: bool,
    }

    #[component]
    fn ThemeFlipProbe(
        props: &ThemeFlipProbeProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        use crate::components::design_system::theme_provider::{ThemeProvider, ThemeSaveHandler};
        let messages =
            hooks.use_const(|| Arc::new(vec![RenderableMessage::user("u1", "hello theme")]));
        let is_loading = props.is_loading;
        let hide_logo = !props.show_logo;
        element! {
            ThemeProvider(
                initial_state: Some(crate::utils::theme::ThemeSetting::Named(theme::ThemeName::Dark)),
                on_theme_save: Some(Arc::new(|_| {}) as ThemeSaveHandler),
            ) {
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        View(flex_direction: FlexDirection::Column) {
                            Messages(messages: Arc::clone(&messages), is_loading: is_loading, hide_logo: hide_logo)
                            PreviewLightOnKey
                        }
                    }.into_any()),
                )
            }
        }
    }

    fn background_at(canvas: &iocraft::Canvas, needle: &str) -> Option<iocraft::Color> {
        use unicode_width::UnicodeWidthStr;
        let text = canvas.to_string();
        let (y, line) = text
            .lines()
            .enumerate()
            .find(|(_, line)| line.contains(needle))?;
        let x = line[..line.find(needle)?].width();
        canvas.cell(x, y).and_then(|cell| cell.background_color)
    }

    #[test]
    fn messages_rows_repaint_when_the_provider_previews_another_theme() {
        // CC re-renders every themed descendant past `React.memo` when the
        // ThemeProvider value changes (ThemeProvider.tsx:136). The user row
        // is static, so it sits behind the MessagesImpl bailout (idle), the
        // `message-rows` Memo (loading), its own static key and CachedSubtree;
        // the theme name in those keys is what carries the change through.
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _fullscreen = EnvVarGuard::set("CLAUDE_CODE_NO_FLICKER", "0");
        for is_loading in [false, true] {
            let (before, after) = futures::executor::block_on(async {
                let (keys, events) = async_channel::unbounded();
                let mut probe = element!(ThemeFlipProbe(is_loading: is_loading));
                let mut render_loop = Box::pin(probe.mock_terminal_render_loop(
                    MockTerminalConfig::with_events(events).with_size(100, 12),
                ));
                let mut before = None;
                while let Some(canvas) = render_loop.next().await {
                    let text = canvas.to_string();
                    assert!(
                        text.contains("presses="),
                        "the probe stopped rendering:\n{text}"
                    );
                    if before.is_none() && text.contains("presses=0") {
                        before = Some(background_at(&canvas, "hello theme"));
                        keys.send(TerminalEvent::Key(KeyEvent::new(
                            KeyEventKind::Press,
                            KeyCode::Char('p'),
                        )))
                        .await
                        .unwrap();
                    } else if text.contains("presses=1") {
                        return (before.flatten(), background_at(&canvas, "hello theme"));
                    }
                }
                panic!("render loop ended early");
            });
            assert_eq!(
                before,
                Some(theme::DARK.user_message_bg),
                "is_loading={is_loading}"
            );
            assert_eq!(
                after,
                Some(theme::LIGHT.user_message_bg),
                "is_loading={is_loading}"
            );
        }
    }

    #[derive(Default, Props)]
    struct TurnSummaryThemeProbeProps {
        pub store: Option<crate::state::store::AppStore>,
    }

    #[component]
    fn TurnSummaryThemeProbe(
        props: &TurnSummaryThemeProbeProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        use crate::components::design_system::theme_provider::{ThemeProvider, ThemeSaveHandler};
        use crate::types::message::{SystemBase, SystemMessage};
        let store = props.store.clone().expect("probe store");
        let messages = hooks.use_const(|| {
            let base = SystemBase::new();
            Arc::new(vec![RenderableMessage {
                uuid: base.uuid.clone(),
                kind: RenderableMessageKind::System(SystemMessage::TurnDuration {
                    base,
                    duration_ms: 5_000,
                    budget_tokens: None,
                    budget_limit: None,
                    budget_nudges: None,
                    message_count: None,
                }),
            }])
        });
        element! {
            ThemeProvider(
                initial_state: Some(crate::utils::theme::ThemeSetting::Named(theme::ThemeName::Dark)),
                on_theme_save: Some(Arc::new(|_| {}) as ThemeSaveHandler),
            ) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(store),
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        View(flex_direction: FlexDirection::Column) {
                            Messages(messages: Arc::clone(&messages), hide_logo: true)
                            PreviewLightOnKey
                        }
                    }.into_any()),
                )
            }
        }
    }

    #[test]
    fn messages_theme_preview_keeps_a_turn_summary_taken_at_mount() {
        // CC's turn-duration row snapshots the running background tasks at
        // mount (SystemTextMessage.tsx:352-357); a theme preview re-renders it
        // in place, it does not remount it, so a task that has since finished
        // still reads "still running" in that historical row.
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _fullscreen = EnvVarGuard::set("CLAUDE_CODE_NO_FLICKER", "0");
        let store = crate::state::store::AppStore::new(Default::default(), None);
        store.replace_with(|state| {
            Arc::make_mut(&mut state.tasks).insert(
                "agent-1".to_string(),
                Arc::new(crate::tasks::types::TaskState::LocalAgent(
                    crate::tasks::local_agent_task::local_agent_task_state_for_test(
                        "agent-1", "running",
                    ),
                )),
            );
        });
        let frames = futures::executor::block_on({
            let store = store.clone();
            async move {
                let (keys, events) = async_channel::unbounded();
                let mut probe = element!(TurnSummaryThemeProbe(store: Some(store.clone())));
                let mut render_loop = Box::pin(probe.mock_terminal_render_loop(
                    MockTerminalConfig::with_events(events).with_size(100, 12),
                ));
                let mut frames = Vec::new();
                while let Some(canvas) = render_loop.next().await {
                    let text = canvas.to_string();
                    assert!(
                        text.contains("presses="),
                        "the probe stopped rendering:\n{text}"
                    );
                    if !text.contains(&format!("presses={}", frames.len())) {
                        continue;
                    }
                    frames.push(text);
                    if frames.len() == 2 {
                        break;
                    }
                    // The task finishes before the preview.
                    store.replace_with(|state| {
                        Arc::make_mut(&mut state.tasks).clear();
                    });
                    keys.send(TerminalEvent::Key(KeyEvent::new(
                        KeyEventKind::Press,
                        KeyCode::Char('p'),
                    )))
                    .await
                    .unwrap();
                }
                frames
            }
        });
        for frame in &frames {
            assert!(
                frame.contains("1 local agent still running"),
                "the historical summary changed:\n{frame}"
            );
        }
    }

    fn foreground_at(canvas: &iocraft::Canvas, needle: &str) -> Option<iocraft::Color> {
        use unicode_width::UnicodeWidthStr;
        let text = canvas.to_string();
        let (y, line) = text
            .lines()
            .enumerate()
            .find(|(_, line)| line.contains(needle))?;
        let x = line[..line.find(needle)?].width();
        canvas
            .cell(x, y)
            .and_then(|cell| cell.text_style())
            .and_then(|style| style.color)
    }

    #[test]
    fn messages_logo_follows_a_preview_and_its_cancel() {
        // The logo's dim text previews light and returns to dark on cancel,
        // as every themed descendant does under CC's ThemeProvider.
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _fullscreen = EnvVarGuard::set("CLAUDE_CODE_NO_FLICKER", "0");
        let colors = futures::executor::block_on(async {
            let (keys, events) = async_channel::unbounded();
            let mut probe = element!(ThemeFlipProbe(show_logo: true));
            let mut render_loop = Box::pin(probe.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(120, 40),
            ));
            let mut colors = Vec::new();
            let press =
                |c| TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, KeyCode::Char(c)));
            let keys_in_order = ['p', 'c'];
            while let Some(canvas) = render_loop.next().await {
                let text = canvas.to_string();
                assert!(
                    text.contains("presses="),
                    "the probe stopped rendering:\n{text}"
                );
                if !text.contains(&format!("presses={}", colors.len())) {
                    continue;
                }
                colors.push((foreground_at(&canvas, "Opus now defaults"), text));
                let Some(key) = keys_in_order.get(colors.len() - 1) else {
                    break;
                };
                keys.send(press(*key)).await.unwrap();
            }
            colors
        });
        let expected = [
            theme::DARK.inactive,
            theme::LIGHT.inactive,
            theme::DARK.inactive,
        ];
        assert_eq!(colors.len(), expected.len());
        for ((color, text), expected) in colors.iter().zip(expected) {
            assert_eq!(*color, Some(expected), "canvas:\n{text}");
        }
    }

    #[test]
    fn messages_tool_use_reads_pending_worker_request_for_waiting_permission_row() {
        // CC AssistantToolUseMessage.tsx:58-60,122: the row reads
        // `pendingWorkerRequest` from AppState; Messages passes nothing.
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _fullscreen = EnvVarGuard::set("CLAUDE_CODE_NO_FLICKER", "0");
        let current_theme = *theme::current();
        let messages = Arc::new(vec![tool_use_named_with_input(
            "assistant-tool",
            "toolu_1",
            "Bash",
            None,
            "echo permission-gated",
        )]);

        let rendered = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                crate::state::app_state::AppStateProvider(
                    initial_state: Some(worker_waiting_on("toolu_1")),
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        Messages(
                            messages: Arc::clone(&messages),
                            is_loading: false,
                            // The worker's tool is running while it waits
                            // (CC :204 `!isResolved && !isQueued`).
                            in_progress_tool_use_ids: Arc::new(
                                ["toolu_1".to_string()].into_iter().collect::<HashSet<_>>(),
                            ),
                        )
                    }.into_any()),
                )
            }
        }
        .render(Some(100))
        .to_string();

        assert!(
            rendered.contains("Waiting for permission…"),
            "canvas=\n{rendered}"
        );
        assert!(!rendered.contains("Waiting…"), "canvas=\n{rendered}");
    }

    #[test]
    fn messages_classifier_checking_tool_use_renders_official_auxiliary_row() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _fullscreen = EnvVarGuard::set("CLAUDE_CODE_NO_FLICKER", "0");
        let current_theme = *theme::current();
        let messages = Arc::new(vec![tool_use_named_with_input(
            "assistant-tool",
            "toolu_1",
            "Bash",
            None,
            "rm -rf tmp",
        )]);

        let rendered = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                crate::state::app_state::AppStateProvider(
                    initial_state: Some(worker_waiting_on("toolu_1")),
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        Messages(
                            messages: Arc::clone(&messages),
                            is_loading: false,
                            classifier_checking_tool_use_id: Some("toolu_1".to_string()),
                            classifier_checking_is_auto: true,
                            // Liveness is set membership (CC `REPL.tsx:1897`),
                            // not a status stored on the row.
                            in_progress_tool_use_ids: Arc::new(
                                ["toolu_1".to_string()].into_iter().collect::<HashSet<_>>(),
                            ),
                        )
                    }.into_any()),
                )
            }
        }
        .render(Some(100))
        .to_string();

        assert!(
            rendered.contains("Auto classifier checking…"),
            "canvas=\n{rendered}"
        );
        assert!(
            !rendered.contains("Waiting for permission…"),
            "canvas=\n{rendered}"
        );
    }

    #[test]
    fn messages_tool_use_dot_does_not_dim_title_in_mock_rows() {
        // Guard against sibling env pollution (Review A F3):
        // fullscreen_collapse_surfaces_git_outcomes_without_double_counting_bash
        // sets CLAUDE_CODE_NO_FLICKER=1 under TEST_ENV_LOCK; without holding
        // the lock and forcing a falsy value here, the lone Bash fixture
        // (input: None) becomes collapsible via is_fullscreen_env_enabled()
        // and the "Bash" row assertion fails in parallel runs.
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _fullscreen = EnvVarGuard::set("CLAUDE_CODE_NO_FLICKER", "0");
        let current_theme = *theme::current();
        for status in [ToolUseStatus::Running, ToolUseStatus::Queued] {
            let messages = Arc::new(vec![tool_use_named_with_input(
                &format!("assistant-tool-{status:?}"),
                &format!("toolu_{status:?}"),
                "Bash",
                None,
                "echo hi",
            )]);

            let canvas = element! {
                ContextProvider(value: Context::owned(current_theme)) {
                    crate::state::app_state::AppStateProvider(
                        children: crate::state::app_state::ProviderChildren::new(move || element! {
                            Messages(messages: Arc::clone(&messages), hide_logo: true, is_loading: false)
                        }.into_any()),
                    )
                }
            }
            .render(Some(100));

            let rendered = canvas.to_string();
            let row = rendered
                .lines()
                .position(|line| line.contains("Bash"))
                .unwrap_or_else(|| panic!("tool row missing; canvas=\n{rendered}"));
            let dot_style = canvas.resolved_text_style(0, row).expect("dot style");
            assert_eq!(dot_style.color, None, "canvas=\n{rendered}");
            assert!(dot_style.dim);
            assert_eq!(dot_style.weight, Weight::Light);
            let title_style = canvas.resolved_text_style(2, row).expect("title style");
            assert_eq!(title_style.color, None);
            assert_eq!(title_style.weight, Weight::Bold);
            assert!(!title_style.dim, "canvas=\n{rendered}");
        }
    }

    #[test]
    fn message_rows_remain_mounted_across_prompt_only_rerenders() {
        let rendered = render_prompt_only_probe(false);

        assert!(rendered.contains("message 0"));
        assert!(rendered.contains("message 2"));
        assert!(rendered.contains("tick 2"));
    }

    #[test]
    fn logo_header_memo_skips_idle_parent_rerenders() {
        reset_logo_header_render_count();
        crate::components::logo_v2::logo_v2::reset_logo_display_data_current_call_count();

        let rendered = render_prompt_only_probe(false);

        assert!(rendered.contains("message 0"));
        assert_eq!(logo_header_render_count(), 1);
        assert_eq!(
            crate::components::logo_v2::logo_v2::logo_display_data_current_call_count(),
            1,
            "LogoV2 data helpers must run once across idle parent frames"
        );
    }

    #[test]
    fn static_message_rows_remain_mounted_while_loading_rerenders() {
        let rendered = render_prompt_only_probe(true);

        assert!(rendered.contains("message 0"));
        assert!(rendered.contains("message 2"));
        assert!(rendered.contains("tick 2"));
    }

    fn tool_use(id: &str, tool_use_id: &str) -> RenderableMessage {
        tool_use_named(id, tool_use_id, "Bash", "echo hi")
    }

    fn tool_use_named(
        id: &str,
        tool_use_id: &str,
        tool_name: &str,
        description: &str,
    ) -> RenderableMessage {
        let input = match tool_name {
            "Bash" | "PowerShell" => Some(serde_json::json!({"command": description})),
            "Read" => Some(serde_json::json!({"file_path": description})),
            "Write" => Some(serde_json::json!({
                "file_path": description,
                "content": "fixture"
            })),
            "Edit" => Some(serde_json::json!({
                "file_path": description,
                "old_string": "before",
                "new_string": "after"
            })),
            _ => None,
        };
        tool_use_named_with_input(id, tool_use_id, tool_name, input, description)
    }

    fn tool_use_in_message(
        uuid: &str,
        message_id: &str,
        tool_use_id: &str,
        tool_name: &str,
        input: Option<serde_json::Value>,
        description: &str,
    ) -> RenderableMessage {
        let input = input.unwrap_or_else(|| serde_json::json!({ "command": description }));
        RenderableMessage::assistant_blocks(
            uuid,
            vec![
                crate::types::message::AssistantContent::ToolUse(
                    crate::types::message::ToolUseBlock {
                        id: crate::types::ids::ToolUseId(tool_use_id.to_string()),
                        name: tool_name.to_string(),
                        input,
                    },
                ),
                crate::types::message::AssistantContent::MessageIdentity(
                    crate::types::message::AssistantMessageIdentity {
                        api_message_id: Some(message_id.to_string()),
                        ..Default::default()
                    },
                ),
            ],
        )
    }

    fn tool_use_named_with_input(
        id: &str,
        tool_use_id: &str,
        tool_name: &str,
        input: Option<serde_json::Value>,
        description: &str,
    ) -> RenderableMessage {
        // Grouping keys off the owning API message id, carried by the
        // MessageIdentity sibling (same shape the recovery path produces).
        // The description parameter is absorbed into the input when none is
        // given so Bash-style summaries still render.
        let input = input.unwrap_or_else(|| serde_json::json!({ "command": description }));
        RenderableMessage::assistant_blocks(
            id,
            vec![
                crate::types::message::AssistantContent::ToolUse(
                    crate::types::message::ToolUseBlock {
                        id: crate::types::ids::ToolUseId(tool_use_id.to_string()),
                        name: tool_name.to_string(),
                        input,
                    },
                ),
                crate::types::message::AssistantContent::MessageIdentity(
                    crate::types::message::AssistantMessageIdentity {
                        api_message_id: Some(id.to_string()),
                        ..Default::default()
                    },
                ),
            ],
        )
    }

    fn tool_result(id: &str, tool_use_id: &str, status: ToolResultStatus) -> RenderableMessage {
        // The row carries wire data — the status the old field stored is
        // derived from the content sentinels + is_error at consumption time.
        let (content, is_error) = match status {
            ToolResultStatus::Success => ("stdout".to_string(), false),
            ToolResultStatus::Error => ("stdout".to_string(), true),
            ToolResultStatus::Rejected => {
                (crate::utils::messages::REJECT_MESSAGE.to_string(), true)
            }
            ToolResultStatus::Canceled => {
                (crate::utils::messages::CANCEL_MESSAGE.to_string(), true)
            }
        };
        RenderableMessage::user_tool_result(id, tool_use_id, content, is_error)
    }

    fn collapsible_read_transcript(read_count: usize) -> Vec<RenderableMessage> {
        let mut rows = Vec::with_capacity(read_count * 2);
        for index in 0..read_count {
            let tool_use_id = format!("toolu_read_{index}");
            let path = format!("src/file_{index}.rs");
            rows.push(tool_use_named(
                &format!("read-{index}"),
                &tool_use_id,
                "Read",
                &path,
            ));
            rows.push(
                RenderableMessage::user_tool_result(
                    format!("result-read-{index}"),
                    &tool_use_id,
                    format!("     1→file {index}"),
                    false,
                )
                .with_tool_use_result(Some(serde_json::json!({
                    "type": "text",
                    "file": {
                        "filePath": path,
                        "content": format!("file {index}"),
                        "numLines": 1,
                        "startLine": 1,
                        "totalLines": 1
                    }
                }))),
            );
        }
        rows
    }

    fn hook(id: &str, tool_use_id: &str, event: &str, name: &str) -> RenderableMessage {
        RenderableMessage {
            uuid: id.to_string(),
            kind: RenderableMessageKind::Attachment(Attachment::HookSystemMessage {
                content: String::new(),
                hook_name: name.to_string(),
                tool_use_id: tool_use_id.to_string(),
                hook_event: event.to_string(),
            }),
        }
    }

    fn api_error(id: &str, error: &str) -> RenderableMessage {
        RenderableMessage {
            uuid: id.to_string(),
            kind: RenderableMessageKind::System(SystemMessage::ApiError {
                base: crate::types::message::SystemBase::with_uuid(id),
                error: error.to_string(),
                retry_in_ms: 2000,
                retry_attempt: 1,
                max_retries: 3,
            }),
        }
    }

    fn teammate_shutdown(id: &str) -> RenderableMessage {
        RenderableMessage {
            uuid: id.to_string(),
            kind: RenderableMessageKind::Attachment(Attachment::TaskStatus {
                task_id: id.to_string(),
                task_type: "in_process_teammate".to_string(),
                status: "completed".to_string(),
                description: "teammate".to_string(),
                delta_summary: None,
                output_file_path: None,
            }),
        }
    }

    fn stop_hook_summary(
        id: &str,
        label: Option<&str>,
        hook_count: usize,
        prevented_continuation: bool,
        has_output: bool,
        total_duration_ms: Option<u64>,
    ) -> RenderableMessage {
        RenderableMessage {
            uuid: id.to_string(),
            kind: RenderableMessageKind::System(SystemMessage::StopHookSummary {
                base: crate::types::message::SystemBase::with_uuid(id),
                hook_label: label.map(String::from),
                hook_count,
                hook_infos: vec![StopHookInfo {
                    command: Some(format!("hook-{id}")),
                    duration_ms: total_duration_ms,
                    ..StopHookInfo::default()
                }],
                hook_errors: Vec::new(),
                prevented_continuation,
                stop_reason: prevented_continuation.then(|| "blocked".to_string()),
                has_output,
                level: SystemMessageLevel::Info,
                tool_use_id: None,
                total_duration_ms,
            }),
        }
    }

    /// CC `Messages.tsx:553-652,923-942` caps the filtered/reordered raw list
    /// before Read/Search collapse, then renders the Messages-owned divider.
    /// Twenty Read pairs are forty raw rows but collapse to one visible row, so
    /// this rendered test catches the former post-collapse cap directly.
    #[test]
    fn transcript_dividers_cap_raw_rows_and_use_configured_shortcut_matches_official() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _fullscreen = EnvVarGuard::set("CLAUDE_CODE_NO_FLICKER", "0");
        let input = Arc::new(collapsible_read_transcript(20));
        // The expanded group rows look their tool up in the pool (CC
        // `CollapsedReadSearchContent.tsx:63-69`).
        let tools = Arc::new(crate::tools::get_all_base_tools());
        let render = |show_all_in_transcript: bool| {
            let input = Arc::clone(&input);
            let tools = Arc::clone(&tools);
            let runtime = crate::keybindings::keybinding_context::KeybindingRuntime::new(vec![
                crate::keybindings::types::ParsedBinding {
                    chord: crate::keybindings::parser::parse_chord("ctrl+y"),
                    action: Some("transcript:toggleShowAll".to_string()),
                    context: crate::keybindings::types::ContextName::Transcript,
                },
            ]);
            let current_theme = *theme::current();
            element! {
                ContextProvider(value: Context::owned(runtime)) {
                    ContextProvider(value: Context::owned(current_theme)) {
                        crate::state::app_state::AppStateProvider(
                            children: crate::state::app_state::ProviderChildren::new(move || element! {
                                Messages(
                                    messages: Arc::clone(&input),
                                    tools: Arc::clone(&tools),
                                    screen: Screen::Transcript,
                                    verbose: true,
                                    show_all_in_transcript: show_all_in_transcript,
                                    hide_logo: true,
                                    is_loading: false,
                                )
                            }.into_any()),
                        )
                    }
                }
            }
            .render(Some(100))
        };

        let capped = render(false);
        let capped_text = capped.to_string();
        assert!(
            capped_text.contains("src/file_5.rs"),
            "canvas=\n{capped_text}"
        );
        assert!(
            !capped_text.contains("src/file_0.rs"),
            "the first five Read/result pairs must be outside the raw 30-row slice; canvas=\n{capped_text}"
        );
        assert!(
            capped_text.contains("ctrl+y to show 10 previous messages"),
            "canvas=\n{capped_text}"
        );
        let (row, line) = capped_text
            .lines()
            .enumerate()
            .find(|(_, line)| line.contains("ctrl+y to show 10 previous messages"))
            .expect("truncation divider row");
        let chars = line.chars().collect::<Vec<_>>();
        let count_column = chars
            .windows(2)
            .position(|window| window == ['1', '0'])
            .expect("bold count column");
        let count_style = capped
            .resolved_text_style(count_column, row)
            .expect("count style");
        assert_eq!(count_style.weight, Weight::Bold);
        assert!(count_style.dim);
        assert!(count_style.is_dim());

        let expanded = render(true).to_string();
        assert!(
            expanded.contains("src/file_0.rs"),
            "Ctrl+E must restore rows omitted before grouping; canvas=\n{expanded}"
        );
        assert!(
            expanded.contains("ctrl+y to hide 10 previous messages"),
            "canvas=\n{expanded}"
        );
        assert!(
            !expanded.contains("ctrl+y to show 10 previous messages"),
            "canvas=\n{expanded}"
        );

        let fullscreen_env_only = {
            let _fullscreen = EnvVarGuard::set("CLAUDE_CODE_NO_FLICKER", "1");
            render(false).to_string()
        };
        assert!(
            fullscreen_env_only.contains("src/file_5.rs")
                && !fullscreen_env_only.contains("src/file_0.rs")
                && fullscreen_env_only.contains("ctrl+y to show 10 previous messages"),
            "the fullscreen env flag alone is not CC's live virtualScrollRuntimeGate; canvas=\n{fullscreen_env_only}"
        );
    }

    #[test]
    fn compute_render_slice_keeps_short_lists_unchanged() {
        let input = Arc::new(messages(12));
        let mut anchor = None;
        let slice = compute_render_slice(&input, &mut anchor);

        assert_eq!(
            slice.iter().cloned().collect::<Vec<_>>(),
            input.as_ref().clone()
        );
        assert_eq!(anchor.as_ref().map(|anchor| anchor.idx), Some(0));
    }

    #[test]
    fn compute_render_slice_owns_main_screen_render_cap() {
        let input = Arc::new(messages(
            MAX_MESSAGES_WITHOUT_VIRTUALIZATION + MESSAGE_CAP_STEP + 10,
        ));
        let mut anchor = None;
        let slice = compute_render_slice(&input, &mut anchor);

        assert_eq!(slice.len(), MAX_MESSAGES_WITHOUT_VIRTUALIZATION);
        assert_eq!(
            slice.iter().next().map(|message| message.uuid.as_str()),
            Some("msg-60")
        );
        assert_eq!(anchor.as_ref().map(|anchor| anchor.idx), Some(60));
    }

    #[test]
    fn render_slice_anchor_advances_only_after_step_budget() {
        let mut anchor = None;

        let first_messages = Arc::new(messages(
            MAX_MESSAGES_WITHOUT_VIRTUALIZATION + MESSAGE_CAP_STEP + 10,
        ));
        let first = compute_render_slice(&first_messages, &mut anchor);
        assert_eq!(
            first.iter().next().map(|message| message.uuid.as_str()),
            Some("msg-60")
        );

        let within_step_messages = Arc::new(messages(
            MAX_MESSAGES_WITHOUT_VIRTUALIZATION + MESSAGE_CAP_STEP + 60,
        ));
        let within_step = compute_render_slice(&within_step_messages, &mut anchor);
        assert_eq!(
            within_step
                .iter()
                .next()
                .map(|message| message.uuid.as_str()),
            Some("msg-60")
        );

        let beyond_step_messages = Arc::new(messages(
            MAX_MESSAGES_WITHOUT_VIRTUALIZATION + MESSAGE_CAP_STEP + 61,
        ));
        let beyond_step = compute_render_slice(&beyond_step_messages, &mut anchor);
        assert_eq!(
            beyond_step
                .iter()
                .next()
                .map(|message| message.uuid.as_str()),
            Some("msg-111")
        );
    }

    /// Maps to: CC `Messages.tsx:579-584`. The history array keeps every
    /// pre-compact row (CC appends the post-compact block rather than
    /// replacing the array), so hiding them is a render-time slice that
    /// verbose and fullscreen skip — otherwise ctrl+o/verbose and the
    /// scrollback-less alt buffer would have no way to reach them.
    #[test]
    fn compact_boundary_slice_hides_history_only_outside_verbose() {
        // The slice is also skipped in fullscreen (`Messages.tsx:579-584`
        // `verbose || isFullscreenEnvEnabled()`), and fullscreen defaults ON
        // for ant builds (CLAUDE_CODE_NO_FLICKER's audience default). Pin the
        // env so BOTH audiences exercise the main-screen slice this test is
        // about; the fullscreen skip itself is fullscreen.rs's contract.
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::set("CLAUDE_CODE_NO_FLICKER", "0");
        let boundary = RenderableMessage {
            uuid: "boundary".to_string(),
            kind: RenderableMessageKind::System(
                crate::types::message::SystemMessage::CompactBoundary {
                    base: crate::types::message::SystemBase::with_uuid("boundary"),
                    compact_metadata: None,
                    logical_parent_uuid: None,
                },
            ),
        };
        let rows = vec![
            RenderableMessage::user("before-1", "old prompt"),
            RenderableMessage::assistant_block(
                "before-2",
                crate::types::message::AssistantContent::Text("old reply".to_string().into()),
            ),
            boundary,
            RenderableMessage::user("after-1", "new prompt"),
        ];

        let hidden = compact_aware_messages(rows.clone(), false);
        assert_eq!(
            hidden
                .iter()
                .map(|row| row.uuid.as_str())
                .collect::<Vec<_>>(),
            vec!["boundary", "after-1"],
            "the boundary itself is included, matching upstream"
        );

        let shown = compact_aware_messages(rows.clone(), true);
        assert_eq!(shown.len(), rows.len(), "verbose sees the whole history");

        // Without a boundary nothing is sliced away.
        let no_boundary = vec![RenderableMessage::user("only", "prompt")];
        assert_eq!(compact_aware_messages(no_boundary.clone(), false).len(), 1);
        crate::utils::process_env::remove("CLAUDE_CODE_NO_FLICKER");
    }

    #[test]
    fn compute_render_slice_returns_shared_window_without_cloning_messages() {
        let messages = Arc::new(messages(
            MAX_MESSAGES_WITHOUT_VIRTUALIZATION + MESSAGE_CAP_STEP + 10,
        ));
        let mut anchor = None;

        let slice = compute_render_slice(&messages, &mut anchor);

        assert!(Arc::ptr_eq(&slice.messages, &messages));
        assert_eq!(slice.start, 60);
        assert_eq!(slice.len(), MAX_MESSAGES_WITHOUT_VIRTUALIZATION);
        assert_eq!(
            slice.iter().next().map(|message| message.uuid.as_str()),
            Some("msg-60")
        );
    }

    #[test]
    fn messages_memo_key_is_stable_for_prompt_only_rerenders() {
        let messages = Arc::new(messages(24));
        let same_messages = Arc::clone(&messages);
        let rebuilt_same_content = Arc::new(messages.as_ref().clone());

        assert_eq!(
            messages_memo_key(&messages),
            messages_memo_key(&same_messages)
        );
        assert_ne!(
            messages_memo_key(&messages),
            messages_memo_key(&rebuilt_same_content)
        );
    }

    #[test]
    fn message_rows_memo_key_is_stable_for_prompt_only_rerenders() {
        let messages = Arc::new(messages(24));
        let prepared = MessagesPreparedPipeline {
            collapsed: Arc::clone(&messages),
            ..MessagesPreparedPipeline::default()
        };
        let same_prepared = prepared.clone();
        let rebuilt_prepared = MessagesPreparedPipeline {
            collapsed: Arc::new(messages.as_ref().clone()),
            ..MessagesPreparedPipeline::default()
        };

        let tools = |names: &[&str]| {
            names
                .iter()
                .map(|name| crate::types::tools::Tool {
                    name: (*name).to_string(),
                    ..Default::default()
                })
                .collect::<Vec<_>>()
        };
        let pool = tools(&["Bash", "Read"]);
        let rebuilt_pool = tools(&["Bash", "Read"]);
        let narrowed_pool = tools(&["Bash"]);

        // The terms each assertion varies; the rest stay at one baseline
        // (not transcript mode, both expand preferences on, 120 columns).
        let key = |prepared: &MessagesPreparedPipeline,
                   conversation_id: u64,
                   verbose: bool,
                   classifier: Option<&str>,
                   classifier_is_auto: bool,
                   pool: &[crate::types::tools::Tool]| {
            message_rows_memo_key(
                prepared,
                conversation_id,
                false,
                verbose,
                false,
                true,
                true,
                120,
                classifier,
                classifier_is_auto,
                &HashSet::new(),
                &HashSet::new(),
                pool,
                None,
                ThemeName::Dark,
            )
        };
        let baseline = key(&prepared, 0, false, None, false, &pool);

        assert_eq!(baseline, key(&same_prepared, 0, false, None, false, &pool));
        assert_ne!(
            baseline,
            key(&rebuilt_prepared, 0, false, None, false, &pool)
        );
        assert_ne!(baseline, key(&prepared, 0, true, None, false, &pool));
        assert_ne!(
            baseline,
            key(&prepared, 0, false, Some("toolu_1"), true, &pool)
        );
        // CC Messages.tsx:764-767: `canAnimate` flipping (a permission dialog
        // queued, the selector opening) must reach the rows.
        let mut blocked = key(&prepared, 0, false, None, false, &pool);
        blocked.can_animate = false;
        assert_ne!(baseline, blocked);
        // CC Messages.tsx:792-795: a conversationId bump alone must change the
        // row keys (compact-reset remount, REPL.tsx:3461-3463).
        assert_ne!(baseline, key(&prepared, 1, false, None, false, &pool));
        // CC Messages.tsx:1079-1087: a rebuilt pool with the SAME names is
        // equal, a pool that lost a tool is not — the rows must re-render so a
        // narrowed-out tool stops reading its own members
        // (`AgentTool/UI.tsx:1096-1098`).
        assert_eq!(
            baseline,
            key(&prepared, 0, false, None, false, &rebuilt_pool)
        );
        assert_ne!(
            baseline,
            key(&prepared, 0, false, None, false, &narrowed_pool)
        );
        // CC Messages.tsx:1030-1036,1064-1068: the in-progress set compares by
        // `setsEqual` — a rebuilt set with the same ids is equal whatever its
        // iteration order, a set that gained an id is not. The streaming set
        // is the same shape (`:690`).
        let ids = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<HashSet<_>>();
        let with_sets = |in_progress: &HashSet<String>, streaming: &HashSet<String>| {
            message_rows_memo_key(
                &prepared,
                0,
                false,
                false,
                false,
                true,
                true,
                120,
                None,
                false,
                in_progress,
                streaming,
                &pool,
                None,
                ThemeName::Dark,
            )
        };
        let running = with_sets(&ids(&["toolu_2", "toolu_1"]), &HashSet::new());
        assert_ne!(baseline, running);
        assert_eq!(
            running,
            with_sets(&ids(&["toolu_1", "toolu_2"]), &HashSet::new())
        );
        assert_ne!(baseline, with_sets(&HashSet::new(), &ids(&["toolu_1"])));
        // A theme change alone reaches the rows (see `MessageRowsMemoKey::theme`).
        let mut light = key(&prepared, 0, false, None, false, &pool);
        light.theme = ThemeName::Light;
        assert_ne!(baseline, light);
    }

    #[test]
    fn can_animate_matches_official_terms() {
        // CC Messages.tsx:764-767, with the transcript site's inputs first
        // (`null`, `[]`, `false`, REPL.tsx:5824-5827).
        assert!(can_animate(false, 0, false));
        assert!(!can_animate(true, 0, false));
        assert!(!can_animate(false, 1, false));
        assert!(!can_animate(false, 0, true));
    }

    /// CC `Messages.tsx:437`, `utils/messages.ts:689-720`: the normalized
    /// rows keep what `isNotEmptyMessage` keeps. The tool-use interrupt marker
    /// a rejected permission leaves goes (UI-037), as do a blank text,
    /// "(no content)" and an empty assistant text; the plain interrupt marker,
    /// a message of several blocks and system rows stay. u6 is the function's
    /// own rule (`:706-709`); production rows reach Messages already split one
    /// block per row at the mapper seam, as CC's `normalizeMessages` splits
    /// them before the filter. A blank assistant text with its identity
    /// sibling is still a lone blank block.
    #[test]
    fn normalize_messages_keeps_what_is_not_empty_message_keeps() {
        use crate::types::message::{AssistantContent, AssistantMessageIdentity, UserContent};
        use crate::utils::messages::{
            INTERRUPT_MESSAGE, INTERRUPT_MESSAGE_FOR_TOOL_USE, NO_CONTENT_MESSAGE,
        };
        let input = vec![
            RenderableMessage::user("u1", "hello"),
            RenderableMessage::user("u2", INTERRUPT_MESSAGE_FOR_TOOL_USE),
            RenderableMessage::user("u3", INTERRUPT_MESSAGE),
            RenderableMessage::user("u4", "   "),
            RenderableMessage::user("u5", NO_CONTENT_MESSAGE),
            RenderableMessage::user_blocks(
                "u6",
                vec![
                    UserContent::Text(INTERRUPT_MESSAGE_FOR_TOOL_USE.to_string().into()),
                    UserContent::Text("more".to_string().into()),
                ],
            ),
            RenderableMessage::assistant_block("a1", AssistantContent::Text(String::new().into())),
            RenderableMessage::assistant_block(
                "a2",
                AssistantContent::Text("reply".to_string().into()),
            ),
            RenderableMessage::assistant_blocks(
                "a3",
                vec![
                    AssistantContent::Text("  ".to_string().into()),
                    AssistantContent::MessageIdentity(AssistantMessageIdentity::new(
                        Some("req_1".to_string()),
                        Some("msg_1".to_string()),
                    )),
                ],
            ),
            RenderableMessage::system("s1", "notice"),
        ];
        let kept = normalize_messages(&input)
            .into_iter()
            .map(|row| row.uuid)
            .collect::<Vec<_>>();
        assert_eq!(kept, vec!["u1", "u3", "u6", "a2", "s1"]);
    }

    #[test]
    fn official_pipeline_stages_keep_plain_non_empty_rows_unchanged() {
        let input = vec![
            RenderableMessage::user("u1", "hello"),
            RenderableMessage::system("s1", "notice"),
            RenderableMessage::assistant_block(
                "a1",
                crate::types::message::AssistantContent::Text("reply".to_string().into()),
            ),
        ];

        let normalized = normalize_messages(&input);
        let filtered = filter_non_rendering_messages(normalized.clone(), false);
        let reordered = reorder_messages_for_ui(filtered.clone());
        let grouped = apply_grouping(reordered.clone(), false);
        let collapsed = collapse_hook_summaries(collapse_teammate_shutdowns(
            collapse_read_search_groups(grouped.clone()),
        ));

        assert_eq!(normalized, input);
        assert_eq!(filtered, input);
        assert_eq!(reordered, input);
        assert_eq!(grouped, input);
        assert_eq!(collapsed, input);
    }

    #[test]
    fn null_rendering_attachments_are_removed_before_visible_pipeline_count() {
        let input = vec![
            RenderableMessage {
                uuid: "hidden".to_string(),
                kind: RenderableMessageKind::Attachment(Attachment::CriticalSystemReminder {
                    content: "model only".to_string(),
                }),
            },
            RenderableMessage {
                uuid: "max-turns".to_string(),
                kind: RenderableMessageKind::Attachment(Attachment::MaxTurnsReached {
                    max_turns: 10,
                    turn_count: 10,
                }),
            },
            RenderableMessage::user("visible", "hello"),
        ];
        // Compare by clone of the surviving row — the user constructor stamps
        // Utc::now(), so two separate constructions never compare equal.
        let expected = input[2].clone();
        assert_eq!(filter_non_rendering_messages(input, false), vec![expected]);
    }

    #[test]
    fn background_bash_task_notifications_do_not_collapse_in_main_screen_path() {
        let input = vec![
            RenderableMessage::user(
                "bg-1",
                "<task-notification><status>completed</status><summary>Background bash: cargo check</summary></task-notification>",
            ),
            RenderableMessage::user(
                "bg-2",
                "<task-notification><status>completed</status><summary>Background bash: cargo test</summary></task-notification>",
            ),
        ];

        let collapsed = collapse_teammate_shutdowns(input.clone());

        assert_eq!(collapsed, input);
    }

    #[test]
    fn reorder_messages_pairs_tool_results_with_originating_tool_use() {
        let input = vec![
            tool_use_in_message("tool-1", "msg-1", "toolu_1", "Bash", None, "grep summary"),
            tool_use_in_message("tool-2", "msg-1", "toolu_2", "Bash", None, "grep subtype"),
            RenderableMessage::user_tool_result("result-1", "toolu_1", "(No output)", false),
            RenderableMessage::user_tool_result("result-2", "toolu_2", "stdout", false),
        ];

        let reordered = reorder_messages_for_ui(input);
        let ids = reordered
            .iter()
            .map(|message| message.uuid.as_str())
            .collect::<Vec<_>>();

        assert_eq!(ids, vec!["tool-1", "result-1", "tool-2", "result-2"]);
    }

    #[test]
    fn reorder_messages_places_hooks_around_tool_result_like_official_ui() {
        let input = vec![
            tool_use("tool-1", "toolu_1"),
            tool_use("tool-2", "toolu_2"),
            hook("pre-1", "toolu_1", "PreToolUse", "guard"),
            tool_result("result-1", "toolu_1", ToolResultStatus::Success),
            hook("post-1", "toolu_1", "PostToolUse", "notify"),
            tool_result("result-2", "toolu_2", ToolResultStatus::Success),
        ];

        let reordered = reorder_messages_for_ui(input);
        let ids = reordered
            .iter()
            .map(|message| message.uuid.as_str())
            .collect::<Vec<_>>();

        assert_eq!(
            ids,
            vec![
                "tool-1", "pre-1", "result-1", "post-1", "tool-2", "result-2"
            ]
        );
    }

    #[test]
    fn reorder_messages_keeps_only_tail_api_error_retry_row() {
        let input = vec![
            RenderableMessage::user("u1", "hello"),
            api_error("api-1", "first retry"),
            api_error("api-2", "second retry"),
        ];

        let reordered = reorder_messages_for_ui(input);
        let ids = reordered
            .iter()
            .map(|message| message.uuid.as_str())
            .collect::<Vec<_>>();

        assert_eq!(ids, vec!["u1", "api-2"]);
    }

    fn advisor_row(
        uuid: &str,
        tool_use_id: &str,
        content: crate::types::message::AdvisorResult,
    ) -> RenderableMessage {
        RenderableMessage {
            uuid: uuid.to_string(),
            kind: RenderableMessageKind::Assistant {
                message: crate::types::message::AssistantMessage {
                    uuid: uuid.to_string(),
                    timestamp: chrono::Utc::now(),
                    content: vec![crate::types::message::AssistantContent::Advisor {
                        tool_use_id: crate::types::ids::ToolUseId(tool_use_id.to_string()),
                        content,
                    }],
                    model: None,
                    stop_reason: None,
                    usage: None,
                },
            },
        }
    }

    /// Maps to: CC `utils/messages.ts:1250-1261`. A server-side result lives
    /// inside the assistant message; collecting only from user tool_results
    /// left it unresolved, so the tool_use rendered as pending forever.
    #[test]
    fn build_message_lookups_resolves_server_side_results_from_the_assistant() {
        let input = vec![
            tool_use("tool-1", "srvtoolu_advisor"),
            advisor_row(
                "advisor-1",
                "srvtoolu_advisor",
                crate::types::message::AdvisorResult::Result {
                    text: "advice".to_string(),
                },
            ),
        ];

        let lookups = build_message_lookups(&input, &input);

        assert!(lookups.resolved_tool_use_ids.contains("srvtoolu_advisor"));
        assert!(
            !lookups.errored_tool_use_ids.contains("srvtoolu_advisor"),
            "a plain advisor result is not an error"
        );
    }

    /// CC `:1262-1270` marks errored only for the `advisor_tool_result_error`
    /// subtype — a redacted result is a success that withholds its text.
    #[test]
    fn build_message_lookups_distinguishes_advisor_error_from_redacted() {
        let errored = vec![advisor_row(
            "advisor-err",
            "srvtoolu_err",
            crate::types::message::AdvisorResult::Error {
                error_code: "unavailable".to_string(),
            },
        )];
        let redacted = vec![advisor_row(
            "advisor-red",
            "srvtoolu_red",
            crate::types::message::AdvisorResult::Redacted {
                encrypted_content: "AAAA".to_string(),
            },
        )];

        let errored_lookups = build_message_lookups(&errored, &errored);
        let redacted_lookups = build_message_lookups(&redacted, &redacted);

        assert!(
            errored_lookups
                .errored_tool_use_ids
                .contains("srvtoolu_err")
        );
        assert!(
            redacted_lookups
                .resolved_tool_use_ids
                .contains("srvtoolu_red")
        );
        assert!(
            !redacted_lookups
                .errored_tool_use_ids
                .contains("srvtoolu_red"),
            "redacted withholds text but did not fail"
        );
    }

    /// Maps to: CC `useGetToolFromMessages` pairing over the FULL array — a
    /// tool_use row that AssistantToolUseMessage null-renders (NotebookEdit
    /// without cell_type, UI.tsx:36) is physically dropped from the show set
    /// here, but its result must still resolve the tool for the success leaf.
    #[test]
    fn nonvisual_tool_use_rows_still_pair_their_results_in_lookups() {
        let mut nonvisual = tool_use_named("tool-nb", "toolu_nb", "NotebookEdit", "");
        if let RenderableMessageKind::Assistant { message } = &mut nonvisual.kind {
            if let Some(crate::types::message::AssistantContent::ToolUse(tool_use)) =
                message.content.first_mut()
            {
                // No cell_type → renderToolUseMessage None → nonvisual.
                tool_use.input = serde_json::json!({
                    "notebook_path": "/tmp/nb.ipynb",
                    "cell_id": "cell-a",
                    "new_source": "print('x')",
                    "edit_mode": "replace"
                });
            }
        }
        assert!(
            assistant_row_is_nonvisual_tool_use(&nonvisual),
            "fixture must be the nonvisual shape"
        );
        let normalized = vec![
            nonvisual,
            tool_result("result-nb", "toolu_nb", ToolResultStatus::Success),
        ];
        // The show set drops the nonvisual row exactly like the pipeline.
        let to_show: Vec<_> = normalized
            .iter()
            .filter(|row| !assistant_row_is_nonvisual_tool_use(row))
            .cloned()
            .collect();
        let lookups = build_message_lookups(&normalized, &to_show);
        assert!(
            lookups.tool_use_by_tool_use_id.contains_key("toolu_nb"),
            "the result row must still resolve its tool"
        );
    }

    #[test]
    fn build_message_lookups_tracks_tool_results_and_resolved_hooks() {
        let input = vec![
            tool_use("tool-1", "toolu_1"),
            hook("pre-a", "toolu_1", "PreToolUse", "guard"),
            hook("pre-b", "toolu_1", "PreToolUse", "guard"),
            tool_result("result-1", "toolu_1", ToolResultStatus::Error),
        ];

        let lookups = build_message_lookups(&input, &input);

        assert_eq!(lookups.normalized_message_count, input.len());
        assert!(lookups.tool_use_by_tool_use_id.contains_key("toolu_1"));
        assert!(lookups.tool_result_by_tool_use_id.contains_key("toolu_1"));
        assert!(lookups.resolved_tool_use_ids.contains("toolu_1"));
        assert!(lookups.errored_tool_use_ids.contains("toolu_1"));
        assert_eq!(
            lookups
                .sibling_tool_use_ids
                .get("toolu_1")
                .cloned()
                .unwrap_or_default(),
            BTreeSet::from(["toolu_1".to_string()])
        );
        assert_eq!(
            lookups
                .resolved_hook_counts
                .get("toolu_1")
                .and_then(|by_event| by_event.get("PreToolUse")),
            Some(&1)
        );
    }

    #[test]
    fn build_message_lookups_tracks_progress_messages_by_tool_use_id() {
        // Maps to: CC `utils/messages.ts:1214-1223` — progress arrives as an
        // independent message and the lookups group it by `parentToolUseID`.
        // The tool-use row itself carries none.
        let progress = ToolUseProgressMessage::QueryUpdate {
            query: "native scrollback".to_string(),
        };
        let input = vec![
            tool_use_in_message(
                "tool-1",
                "msg-1",
                "toolu_1",
                "WebSearch",
                None,
                "native scrollback",
            ),
            RenderableMessage {
                uuid: "progress-1".to_string(),
                kind: RenderableMessageKind::Progress {
                    tool_use_id: "toolu_1".to_string(),
                    parent_tool_use_id: "toolu_1".to_string(),
                    data: progress.clone(),
                },
            },
        ];

        let lookups = build_message_lookups(&input, &input);

        assert_eq!(
            lookups.progress_messages_by_tool_use_id.get("toolu_1"),
            Some(&vec![progress])
        );
    }

    // The Agent display variant (and its embedded progress carrier) is
    // gone — Progress rows are the single lookup source, so the old
    // variant-collection and dual-source dedup tests dissolved with it.
    #[test]
    fn build_message_lookups_deduplicates_duplicate_progress_snapshots() {
        // The same snapshot arriving twice as live Progress rows must not
        // double up in the lookups.
        let progress = ToolUseProgressMessage::AgentProgress {
            message: Box::new(RenderableMessage::assistant_block(
                "nested-assistant",
                crate::types::message::AssistantContent::Text("Read auth files".to_string().into()),
            )),
            prompt: String::new(),
            agent_id: "agent-1".to_string(),
        };
        let input = vec![
            RenderableMessage {
                uuid: "progress-1".to_string(),
                kind: RenderableMessageKind::Progress {
                    tool_use_id: "toolu_agent".to_string(),
                    parent_tool_use_id: "toolu_agent".to_string(),
                    data: progress.clone(),
                },
            },
            RenderableMessage {
                uuid: "progress-1".to_string(),
                kind: RenderableMessageKind::Progress {
                    tool_use_id: "toolu_agent".to_string(),
                    parent_tool_use_id: "toolu_agent".to_string(),
                    data: progress.clone(),
                },
            },
        ];

        let lookups = build_message_lookups(&input, &input);

        assert_eq!(
            lookups.progress_messages_by_tool_use_id.get("toolu_agent"),
            Some(&vec![progress])
        );
    }

    #[test]
    fn build_message_lookups_tracks_sibling_tool_uses_by_message_id() {
        let input = vec![
            tool_use_in_message("tool-1", "msg-siblings", "toolu_1", "Bash", None, "rg one"),
            tool_use_in_message("tool-2", "msg-siblings", "toolu_2", "Bash", None, "rg two"),
        ];

        let lookups = build_message_lookups(&input, &input);

        assert_eq!(
            lookups
                .sibling_tool_use_ids
                .get("toolu_1")
                .cloned()
                .unwrap_or_default(),
            BTreeSet::from(["toolu_1".to_string(), "toolu_2".to_string()])
        );
        assert_eq!(
            lookups
                .sibling_tool_use_ids
                .get("toolu_2")
                .cloned()
                .unwrap_or_default(),
            BTreeSet::from(["toolu_1".to_string(), "toolu_2".to_string()])
        );
    }

    /// CC Messages.tsx:633-650,677-684: renderRange indexes the collapsed
    /// array, not raw messages; grouped tool siblings and results stay intact.
    #[test]
    fn messages_render_range_matches_official_post_group_slice() {
        let input = Arc::new(vec![
            tool_use_in_message(
                "agent-1",
                "msg-agents",
                "toolu_agent_1",
                "Agent",
                Some(serde_json::json!({"description": "Inspect auth"})),
                "Inspect auth",
            ),
            tool_use_in_message(
                "agent-2",
                "msg-agents",
                "toolu_agent_2",
                "Agent",
                Some(serde_json::json!({"description": "Inspect storage"})),
                "Inspect storage",
            ),
            tool_result("result-1", "toolu_agent_1", ToolResultStatus::Success),
            tool_result("result-2", "toolu_agent_2", ToolResultStatus::Success),
            RenderableMessage::user("after", "after-group-sentinel"),
        ]);
        let render = |range| {
            let input = Arc::clone(&input);
            futures::executor::block_on(crate::utils::static_render::render_to_string(
                element! {
                    crate::state::app_state::AppStateProvider(
                        children: crate::state::app_state::ProviderChildren::new(move || element! {
                            Messages(messages: Arc::clone(&input), render_range: Some(range), hide_logo: true)
                        }.into_any())
                    )
                }.into_any(), Some(80),
            ))
        };
        let second = render((1, 2));
        assert!(second.contains("after-group-sentinel"), "{second:?}");
        assert!(!second.contains("Inspect auth"));
        assert!(render((2, 3)).trim().is_empty());
    }

    #[test]
    fn apply_grouping_groups_agent_tools_from_same_message_and_skips_results() {
        let input = vec![
            tool_use_in_message(
                "agent-1",
                "msg-agents",
                "toolu_agent_1",
                "Agent",
                Some(serde_json::json!({"description": "Inspect auth"})),
                "Inspect auth",
            ),
            tool_use_in_message(
                "agent-2",
                "msg-agents",
                "toolu_agent_2",
                "Agent",
                Some(serde_json::json!({"description": "Inspect storage"})),
                "Inspect storage",
            ),
            tool_result("agent-result-1", "toolu_agent_1", ToolResultStatus::Success),
            tool_result("agent-result-2", "toolu_agent_2", ToolResultStatus::Success),
        ];

        let grouped = apply_grouping(input, false);

        assert_eq!(grouped.len(), 1);
        assert_eq!(grouped[0].uuid, "grouped-agent-1");
        let RenderableMessageKind::GroupedToolUse(GroupedToolUseMessage {
            tool_name,
            messages,
            results,
        }) = &grouped[0].kind
        else {
            panic!("expected grouped tool-use message");
        };
        assert_eq!(tool_name, "Agent");
        // CC `groupToolUses.ts:150-151`: the group carries the tool_use rows
        // and their matching result rows whole; nothing is pre-rendered.
        assert_eq!(
            messages
                .iter()
                .map(|row| assistant_tool_use_id(row).unwrap_or_default())
                .collect::<Vec<_>>(),
            vec!["toolu_agent_1", "toolu_agent_2"]
        );
        assert_eq!(
            results
                .iter()
                .map(|row| user_tool_result_id(row).unwrap_or_default())
                .collect::<Vec<_>>(),
            vec!["toolu_agent_1", "toolu_agent_2"]
        );
    }

    #[test]
    fn apply_grouping_keeps_singletons_and_non_groupable_tools() {
        let input = vec![
            tool_use_named("bash-1", "toolu_bash_1", "Bash", "echo one"),
            tool_use_in_message(
                "agent-1",
                "msg-agent-1",
                "toolu_agent_1",
                "Agent",
                Some(serde_json::json!({"description": "Inspect auth"})),
                "Inspect auth",
            ),
            tool_use_in_message(
                "agent-2",
                "msg-agent-2",
                "toolu_agent_2",
                "Agent",
                Some(serde_json::json!({"description": "Inspect storage"})),
                "Inspect storage",
            ),
        ];

        let grouped = apply_grouping(input.clone(), false);

        assert_eq!(grouped, input);
    }

    #[test]
    fn apply_grouping_is_identity_in_verbose_mode() {
        // CC groupToolUses.ts:59-64: verbose renders each tool use/result at
        // its original position — even 2+ Agent rows stay ungrouped.
        let input = vec![
            tool_use_in_message(
                "agent-1",
                "msg-agents-verbose",
                "toolu_agent_1",
                "Agent",
                Some(serde_json::json!({"description": "Audit auth"})),
                "Audit auth",
            ),
            tool_use_in_message(
                "agent-2",
                "msg-agents-verbose",
                "toolu_agent_2",
                "Agent",
                Some(serde_json::json!({"description": "Inspect storage"})),
                "Inspect storage",
            ),
            tool_result("agent-result-1", "toolu_agent_1", ToolResultStatus::Success),
            tool_result("agent-result-2", "toolu_agent_2", ToolResultStatus::Success),
        ];
        assert_eq!(apply_grouping(input.clone(), true), input);
        // The same shape groups when verbose is off.
        assert_ne!(apply_grouping(input.clone(), false), input);
    }

    #[test]
    fn collapse_read_search_groups_consecutive_tools_and_results() {
        let input = vec![
            tool_use_named("read-1", "toolu_read", "Read", "src/main.rs"),
            tool_result("result-read", "toolu_read", ToolResultStatus::Success),
            tool_use_named_with_input(
                "search-1",
                "toolu_search",
                "Grep",
                Some(serde_json::json!({"pattern": "needle", "path": "src"})),
                "pattern: \"needle\", path: \"src\"",
            ),
            tool_result("result-search", "toolu_search", ToolResultStatus::Success),
            RenderableMessage::user("u1", "next prompt"),
        ];

        let collapsed = collapse_read_search_groups(input);

        assert_eq!(collapsed.len(), 2);
        assert!(matches!(
            &collapsed[0].kind,
            RenderableMessageKind::CollapsedReadSearch(CollapsedReadSearchGroup {
                read_count: 1,
                search_count: 1,
                list_count: 0,
                bash_count: 0,
                mcp_call_count: 0,
                hint,
                ..
            }) if hint == "\"needle\""
        ));
        assert_eq!(collapsed[1].uuid, "u1");
    }

    #[test]
    fn fullscreen_collapse_surfaces_git_outcomes_without_double_counting_bash() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = EnvVarGuard::set("CLAUDE_CODE_NO_FLICKER", "1");
        let input = vec![
            tool_use_named(
                "bash-commit",
                "toolu_bash_commit",
                "Bash",
                "git commit -m test",
            ),
            RenderableMessage::user_tool_result(
                "result-commit",
                "toolu_bash_commit",
                "[main abc1234] test",
                false,            )
            // Git-operation detection reads the raw `toolUseResult`.
            .with_tool_use_result(Some(serde_json::json!({
                "stdout": "[main abc1234] test",
                "stderr": "",
                "interrupted": false,
                "noOutputExpected": false
            }))),
        ];

        let collapsed = collapse_read_search_groups(input);
        let RenderableMessageKind::CollapsedReadSearch(group) = &collapsed[0].kind else {
            panic!("expected collapsed Bash group");
        };
        assert_eq!(group.bash_count, 1);
        assert_eq!(group.git_op_bash_count, 1);
        assert_eq!(group.commits.len(), 1);
        assert_eq!(group.commits[0].sha, "abc123");
        assert_eq!(
            group.commits[0].kind,
            crate::tools::shared::git_operation_tracking::CommitKind::Committed
        );
    }

    #[test]
    fn collapse_read_search_counts_unique_file_reads_like_official() {
        let input = vec![
            tool_use_named("read-1", "toolu_read_1", "Read", "src/main.rs"),
            tool_result("result-read-1", "toolu_read_1", ToolResultStatus::Success),
            tool_use_named("read-2", "toolu_read_2", "Read", "src/main.rs"),
            tool_result("result-read-2", "toolu_read_2", ToolResultStatus::Success),
            tool_use_named("bash-read", "toolu_bash_read", "Bash", "cat Cargo.toml"),
            tool_result(
                "result-bash-read",
                "toolu_bash_read",
                ToolResultStatus::Success,
            ),
            RenderableMessage::user("u1", "next prompt"),
        ];

        let collapsed = collapse_read_search_groups(input);

        assert!(matches!(
            &collapsed[0].kind,
            RenderableMessageKind::CollapsedReadSearch(CollapsedReadSearchGroup {
                read_count: 1,
                search_count: 0,
                list_count: 0,
                ..
            })
        ));
    }

    /// CC `CollapsedReadSearchContent.tsx:230-255` walks the group's tool
    /// uses and reads each one's result from `lookups` by tool-use ID when it
    /// renders; the group keeps only the uses and absorbs the result rows.
    #[test]
    fn collapse_read_search_keeps_the_tool_uses_and_absorbs_their_results() {
        let read_raw = serde_json::json!({
            "type": "text",
            "file": {
                "filePath": "src/main.rs",
                "content": "fn main() {}",
                "numLines": 1,
                "startLine": 1,
                "totalLines": 1
            }
        });
        let input = vec![
            tool_use_named_with_input(
                "read-1",
                "toolu_read",
                "Read",
                Some(serde_json::json!({"file_path":"src/main.rs"})),
                "src/main.rs",
            ),
            RenderableMessage::user_tool_result(
                "result-read",
                "toolu_read",
                "     1→fn main() {}",
                false,
            )
            .with_tool_use_result(Some(read_raw.clone())),
            RenderableMessage::user("u1", "next prompt"),
        ];

        let collapsed = collapse_read_search_groups(input);

        assert_eq!(collapsed.len(), 2, "the result row joins the group");
        assert!(matches!(
            &collapsed[0].kind,
            RenderableMessageKind::CollapsedReadSearch(CollapsedReadSearchGroup {
                verbose_entries,
                ..
            }) if verbose_entries == &vec![
                CollapsedReadSearchEntry::ToolUse {
                    tool_name: "Read".to_string(),
                    input: Some(serde_json::json!({"file_path":"src/main.rs"})),
                    tool_use_id: Some("toolu_read".to_string()),
                },
            ]
        ));
        assert_eq!(collapsed[1].uuid, "u1");
    }

    #[test]
    fn collapse_classification_keeps_raw_read_identity_independent_of_ui_schema_parse() {
        let invalid_use = tool_use_in_message(
            "invalid-read",
            "invalid-read",
            "toolu_invalid",
            "Read",
            Some(serde_json::json!({"path": "src/main.rs"})),
            "src/main.rs",
        );
        let collapsed = collapse_read_search_groups(vec![
            invalid_use,
            RenderableMessage::user("u-invalid", "next prompt"),
        ]);
        assert!(
            collapsed.iter().any(|message| matches!(
                &message.kind,
                RenderableMessageKind::CollapsedReadSearch(_)
            ))
        );
    }

    /// An errored result joins the group like any other; its error is read
    /// from `lookups.erroredToolUseIDs` when the group renders (CC
    /// `CollapsedReadSearchContent.tsx:72,142`).
    #[test]
    fn collapse_read_search_absorbs_read_error_result_rows() {
        let error_result =
            RenderableMessage::user_tool_result("result-read", "toolu_read", "disk exploded", true)
                .with_tool_use_result(Some(serde_json::Value::String("disk exploded".to_string())));
        let collapsed = collapse_read_search_groups(vec![
            tool_use_named("read", "toolu_read", "Read", "src/main.rs"),
            error_result,
            RenderableMessage::user("u-error", "next prompt"),
        ]);
        assert_eq!(collapsed.len(), 2);
        assert!(matches!(
            &collapsed[0].kind,
            RenderableMessageKind::CollapsedReadSearch(CollapsedReadSearchGroup {
                verbose_entries,
                ..
            }) if matches!(
                verbose_entries.as_slice(),
                [CollapsedReadSearchEntry::ToolUse {
                    tool_use_id: Some(tool_use_id),
                    ..
                }] if tool_use_id == "toolu_read"
            )
        ));
    }

    #[test]
    fn collapse_read_search_schema_invalid_success_matches_official_hidden_summary() {
        let malformed_result = RenderableMessage::user_tool_result(
            "result-read",
            "toolu_read",
            "raw model content",
            false,
        )
        .with_tool_use_result(Some(serde_json::json!({
            "type": "text",
            "file": {"filePath": "src/main.rs"}
        })));
        let collapsed = collapse_read_search_groups(vec![
            tool_use_named("read", "toolu_read", "Read", "src/main.rs"),
            malformed_result,
            RenderableMessage::user("u-malformed", "next prompt"),
        ]);
        assert!(matches!(
            &collapsed[0].kind,
            RenderableMessageKind::CollapsedReadSearch(CollapsedReadSearchGroup {
                verbose_entries,
                ..
            }) if matches!(
                verbose_entries.as_slice(),
                [CollapsedReadSearchEntry::ToolUse {
                    tool_use_id: Some(tool_use_id),
                        ..
                }] if tool_use_id == "toolu_read"
            )
        ));
    }

    #[test]
    fn collapse_read_search_classifies_bash_search_read_and_list_commands() {
        let input = vec![
            tool_use_named("bash-search", "toolu_bash_search", "Bash", "rg needle src"),
            tool_result(
                "result-search",
                "toolu_bash_search",
                ToolResultStatus::Success,
            ),
            tool_use_named("bash-read", "toolu_bash_read", "Bash", "cat Cargo.toml"),
            tool_result("result-read", "toolu_bash_read", ToolResultStatus::Success),
            tool_use_named("bash-list", "toolu_bash_list", "Bash", "ls src"),
            tool_result("result-list", "toolu_bash_list", ToolResultStatus::Success),
            RenderableMessage::user("u1", "next prompt"),
        ];

        let collapsed = collapse_read_search_groups(input);

        assert_eq!(collapsed.len(), 2);
        assert!(matches!(
            &collapsed[0].kind,
            RenderableMessageKind::CollapsedReadSearch(CollapsedReadSearchGroup {
                read_count: 1,
                search_count: 1,
                list_count: 1,
                bash_count: 0,
                mcp_call_count: 0,
                hint,
                ..
            }) if hint == "$ ls src"
        ));
        assert_eq!(collapsed[1].uuid, "u1");
    }

    #[test]
    fn collapse_read_search_counts_official_mcp_search_read_calls_by_server() {
        let input = vec![
            tool_use_named_with_input(
                "mcp-1",
                "toolu_mcp_1",
                "mcp__claude.ai slack__slack_search_public",
                Some(serde_json::json!({"query": "deploys"})),
                "query: \"deploys\"",
            ),
            tool_result("result-mcp-1", "toolu_mcp_1", ToolResultStatus::Success),
            tool_use_named_with_input(
                "mcp-2",
                "toolu_mcp_2",
                "mcp__claude.ai slack__slack_read_channel",
                Some(serde_json::json!({"channel": "eng"})),
                "channel: \"eng\"",
            ),
            tool_result("result-mcp-2", "toolu_mcp_2", ToolResultStatus::Success),
            RenderableMessage::user("u1", "next prompt"),
        ];

        let collapsed = collapse_read_search_groups(input);

        assert_eq!(collapsed.len(), 2);
        assert!(matches!(
            &collapsed[0].kind,
            RenderableMessageKind::CollapsedReadSearch(CollapsedReadSearchGroup {
                read_count: 0,
                search_count: 0,
                list_count: 0,
                bash_count: 0,
                mcp_call_count: 2,
                mcp_server_names,
                hint,
                ..
            // CC `:811-814`: only an input `query` rewrites the hint, so the
            // second call (no query) leaves the first call's.
            }) if mcp_server_names == &vec!["claude.ai slack".to_string()] && hint == "\"deploys\""
        ));
        assert_eq!(collapsed[1].uuid, "u1");
    }

    #[test]
    fn collapse_read_search_keeps_unknown_mcp_tool_visible_like_official_classifier() {
        let input = vec![
            tool_use_named(
                "mcp-unknown",
                "toolu_mcp_unknown",
                "mcp__claude.ai slack__slack_post_message",
                "channel: \"eng\"",
            ),
            tool_result(
                "result-mcp-unknown",
                "toolu_mcp_unknown",
                ToolResultStatus::Success,
            ),
        ];

        let collapsed = collapse_read_search_groups(input.clone());

        assert_eq!(collapsed, input);
    }

    #[test]
    fn collapse_read_search_tracks_managed_memory_operations_separately() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-collapse-session-memory-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let config = root.join("config");
        let config_text = config.display().to_string();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_text);
        let session_file = config.join("session-memory/nested/session.md");
        let session_search_dir = config.join("session-memory/nested");
        let session_file_text = session_file.display().to_string();
        let session_search_dir_text = session_search_dir.display().to_string();
        let input = vec![
            tool_use_named("mem-read", "toolu_mem_read", "Read", &session_file_text),
            tool_result(
                "result-mem-read",
                "toolu_mem_read",
                ToolResultStatus::Success,
            ),
            tool_use_named_with_input(
                "mem-search",
                "toolu_mem_search",
                "Grep",
                Some(serde_json::json!({
                    "pattern": "todo",
                    "path": session_search_dir_text
                })),
                "pattern: \"todo\"",
            ),
            tool_result(
                "result-mem-search",
                "toolu_mem_search",
                ToolResultStatus::Success,
            ),
            tool_use_named("mem-write", "toolu_mem_write", "Write", &session_file_text),
            tool_result(
                "result-mem-write",
                "toolu_mem_write",
                ToolResultStatus::Success,
            ),
            RenderableMessage::user("u1", "next prompt"),
        ];

        let collapsed = collapse_read_search_groups(input);

        assert_eq!(collapsed.len(), 2);
        assert!(matches!(
            &collapsed[0].kind,
            RenderableMessageKind::CollapsedReadSearch(CollapsedReadSearchGroup {
                read_count: 0,
                search_count: 0,
                list_count: 0,
                memory_read_count: 1,
                memory_search_count: 1,
                memory_write_count: 1,
                ..
            })
        ));
        assert_eq!(collapsed[1].uuid, "u1");
    }

    /// CC `latestDisplayHint` (`collapseReadSearch.ts:810-880`): a read of an
    /// ordinary file writes its display path (cwd-relative), while a memory
    /// read, a memory search and a shell search with no `pattern` input write
    /// nothing, so the earlier hint stands.
    #[test]
    fn collapse_read_search_hint_comes_only_from_official_hint_sources() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-collapse-hint-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let project = root.join("project");
        let _project = crate::utils::test_env::PinnedProjectDir::at(&project);
        let config = root.join("config");
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config.display().to_string());
        let source_file = project.join("src/lib.rs").display().to_string();
        let memory_file = config
            .join("session-memory/nested/session.md")
            .display()
            .to_string();
        let memory_dir = config.join("session-memory/nested").display().to_string();
        let input = vec![
            tool_use_named("read", "toolu_read", "Read", &source_file),
            tool_result("result-read", "toolu_read", ToolResultStatus::Success),
            tool_use_named("mem-read", "toolu_mem_read", "Read", &memory_file),
            tool_result(
                "result-mem-read",
                "toolu_mem_read",
                ToolResultStatus::Success,
            ),
            tool_use_named_with_input(
                "mem-search",
                "toolu_mem_search",
                "Grep",
                Some(serde_json::json!({"pattern": "todo", "path": memory_dir})),
                "pattern: \"todo\"",
            ),
            tool_result(
                "result-mem-search",
                "toolu_mem_search",
                ToolResultStatus::Success,
            ),
            tool_use_named("bash-search", "toolu_bash_search", "Bash", "rg needle src"),
            tool_result(
                "result-bash-search",
                "toolu_bash_search",
                ToolResultStatus::Success,
            ),
            RenderableMessage::user("u1", "next prompt"),
        ];

        let collapsed = collapse_read_search_groups(input);

        assert_eq!(collapsed.len(), 2);
        assert!(
            matches!(
                &collapsed[0].kind,
                RenderableMessageKind::CollapsedReadSearch(CollapsedReadSearchGroup {
                    read_count: 1,
                    search_count: 1,
                    memory_read_count: 1,
                    memory_search_count: 1,
                    hint,
                    ..
                }) if hint == "src/lib.rs"
            ),
            "{:?}",
            collapsed[0].kind
        );
    }

    #[test]
    fn collapse_read_search_tracks_memory_edit_operations_separately() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-collapse-memory-edit-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let config_text = root.join("config").display().to_string();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_text);
        let session_file = root
            .join("config/session-memory/nested/session.md")
            .display()
            .to_string();
        let input = vec![
            tool_use_named("mem-edit", "toolu_mem_edit", "Edit", &session_file),
            tool_result(
                "result-mem-edit",
                "toolu_mem_edit",
                ToolResultStatus::Success,
            ),
            RenderableMessage::user("u1", "next prompt"),
        ];

        let collapsed = collapse_read_search_groups(input);

        assert_eq!(collapsed.len(), 2);
        assert!(matches!(
            &collapsed[0].kind,
            RenderableMessageKind::CollapsedReadSearch(CollapsedReadSearchGroup {
                read_count: 0,
                search_count: 0,
                list_count: 0,
                memory_write_count: 1,
                team_memory_write_count: 0,
                ..
            })
        ));
        assert_eq!(collapsed[1].uuid, "u1");
    }

    /// Collapses a read, a search and a write of team memory under a fresh
    /// auto-memory root into one group.
    fn collapse_team_memory_ops() -> CollapsedReadSearchGroup {
        let root = std::env::temp_dir().join(format!(
            "cometix-collapse-team-memory-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let root_text = root.display().to_string();
        let _override = EnvVarGuard::set("CLAUDE_COWORK_MEMORY_PATH_OVERRIDE", &root_text);
        let _enabled = EnvVarGuard::set("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "false");
        let team_file = root.join("team/MEMORY.md").display().to_string();
        let team_search_dir = root.join("team/topics").display().to_string();
        let input = vec![
            tool_use_named("team-read", "toolu_team_read", "Read", &team_file),
            tool_result(
                "result-team-read",
                "toolu_team_read",
                ToolResultStatus::Success,
            ),
            tool_use_named_with_input(
                "team-search",
                "toolu_team_search",
                "Grep",
                Some(serde_json::json!({ "pattern": "todo", "path": team_search_dir })),
                "pattern: \"todo\"",
            ),
            tool_result(
                "result-team-search",
                "toolu_team_search",
                ToolResultStatus::Success,
            ),
            tool_use_named("team-write", "toolu_team_write", "Write", &team_file),
            tool_result(
                "result-team-write",
                "toolu_team_write",
                ToolResultStatus::Success,
            ),
            RenderableMessage::user("u1", "next prompt"),
        ];
        let collapsed = collapse_read_search_groups(input);
        assert_eq!(collapsed.len(), 2);
        let RenderableMessageKind::CollapsedReadSearch(group) = &collapsed[0].kind else {
            panic!("the team memory ops collapse into one group")
        };
        group.clone()
    }

    /// CC `collapseReadSearch.ts:791/:845/:865` with `TEAMMEM` on (the
    /// production build) and the team-memory cohort gate open: team memory
    /// counts as team memory.
    #[test]
    fn collapse_read_search_counts_team_memory_where_the_cohort_gate_opens() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _team_memory = FeatureOverrideGuard::set(FeatureFlag::TeamMemory, true);
        let group = collapse_team_memory_ops();
        assert_eq!(
            (
                group.team_memory_read_count,
                group.team_memory_search_count,
                group.team_memory_write_count
            ),
            (1, 1, 1)
        );
    }

    /// Without `TEAMMEM` the same ops are the user's own memory.
    #[test]
    fn collapse_read_search_counts_team_memory_as_memory_without_teammem() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _team_memory = FeatureOverrideGuard::set(FeatureFlag::TeamMemory, true);
        let _team_mem = FeatureOverrideGuard::set(FeatureFlag::TeamMem, false);
        let group = collapse_team_memory_ops();
        assert_eq!(
            (
                group.team_memory_read_count,
                group.team_memory_search_count,
                group.team_memory_write_count
            ),
            (0, 0, 0)
        );
        assert_eq!((group.memory_read_count, group.memory_write_count), (1, 1));
    }

    #[test]
    fn collapse_read_search_team_memory_tracking_ignores_growthbook_delivery() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-collapse-team-memory-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let root_text = root.display().to_string();
        let _override = EnvVarGuard::set("CLAUDE_COWORK_MEMORY_PATH_OVERRIDE", &root_text);
        let _enabled = EnvVarGuard::set("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "false");
        let mut config = crate::utils::config::GlobalConfig::default();
        config.cached_growth_book_features = Some(std::collections::HashMap::from([(
            "tengu_herring_clock".to_string(),
            serde_json::json!(true),
        )]));
        config.growth_book_overrides = Some(std::collections::HashMap::from([(
            "tengu_herring_clock".to_string(),
            serde_json::json!(true),
        )]));
        let _config = TestGlobalConfigGuard(crate::utils::config::replace_test_global_config(
            Some(config),
        ));
        let team_file = root.join("team/MEMORY.md").display().to_string();
        let team_search_dir = root.join("team/topics").display().to_string();
        let input = vec![
            tool_use_named("team-read", "toolu_team_read", "Read", &team_file),
            tool_result(
                "result-team-read",
                "toolu_team_read",
                ToolResultStatus::Success,
            ),
            tool_use_named_with_input(
                "team-search",
                "toolu_team_search",
                "Grep",
                Some(serde_json::json!({
                    "pattern": "todo",
                    "path": team_search_dir
                })),
                "pattern: \"todo\"",
            ),
            tool_result(
                "result-team-search",
                "toolu_team_search",
                ToolResultStatus::Success,
            ),
            tool_use_named("team-write", "toolu_team_write", "Write", &team_file),
            tool_result(
                "result-team-write",
                "toolu_team_write",
                ToolResultStatus::Success,
            ),
            RenderableMessage::user("u1", "next prompt"),
        ];

        let collapsed = collapse_read_search_groups(input);

        // The path shape is still a team-memory path; only the cohort gate,
        // which no longer reads the injected GrowthBook cache, keeps the
        // team-memory counters at zero.
        assert!(crate::memdir::team_mem_paths::is_team_mem_path(
            std::path::Path::new(&team_file)
        ));
        assert!(!crate::memdir::team_mem_paths::is_team_memory_enabled());
        assert_eq!(collapsed.len(), 2);
        assert!(matches!(
            &collapsed[0].kind,
            RenderableMessageKind::CollapsedReadSearch(CollapsedReadSearchGroup {
                team_memory_read_count: 0,
                team_memory_search_count: 0,
                team_memory_write_count: 0,
                ..
            })
        ));
        assert_eq!(collapsed[1].uuid, "u1");
    }

    fn read_then_toolsearch() -> Vec<RenderableMessage> {
        vec![
            tool_use_named("read-1", "toolu_read", "Read", "src/lib.rs"),
            tool_result("result-read", "toolu_read", ToolResultStatus::Success),
            tool_use_named(
                "toolsearch-1",
                "toolu_toolsearch",
                "ToolSearch",
                "load deferred tool schemas",
            ),
            RenderableMessage::user_tool_result(
                "result-toolsearch",
                "toolu_toolsearch",
                "loaded",
                false,
            ),
            RenderableMessage::user("u1", "next prompt"),
        ]
    }

    /// CC `collapseReadSearch.ts:177-192`: without the fullscreen environment
    /// ToolSearch is not a search or read, so it ends the read group and stays
    /// on screen as its own row.
    #[test]
    fn collapse_read_search_toolsearch_breaks_the_group_without_fullscreen() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _fullscreen = EnvVarGuard::set("CLAUDE_CODE_NO_FLICKER", "0");

        let collapsed = collapse_read_search_groups(read_then_toolsearch());

        assert!(matches!(
            &collapsed[0].kind,
            RenderableMessageKind::CollapsedReadSearch(CollapsedReadSearchGroup {
                read_count: 1,
                verbose_entries,
                ..
            }) if verbose_entries.iter().all(|entry| !matches!(
                entry,
                CollapsedReadSearchEntry::ToolUse { tool_name, .. } if tool_name == "ToolSearch"
            ))
        ));
        assert_eq!(collapsed[1].uuid, "toolsearch-1");
    }

    #[test]
    fn collapse_read_search_absorbs_toolsearch_without_counts_or_hint_override() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _fullscreen = EnvVarGuard::set("CLAUDE_CODE_NO_FLICKER", "1");

        let collapsed = collapse_read_search_groups(read_then_toolsearch());

        assert_eq!(collapsed.len(), 2);
        assert!(matches!(
            &collapsed[0].kind,
            RenderableMessageKind::CollapsedReadSearch(CollapsedReadSearchGroup {
                read_count: 1,
                search_count: 0,
                list_count: 0,
                bash_count: 0,
                mcp_call_count: 0,
                hint,
                verbose_entries,
                ..
            }) if hint == "src/lib.rs"
                && verbose_entries.iter().any(|entry| matches!(
                    entry,
                    CollapsedReadSearchEntry::ToolUse { tool_name, .. } if tool_name == "ToolSearch"
                ))
        ));
        assert_eq!(collapsed[1].uuid, "u1");
    }

    #[test]
    fn collapse_read_search_absorbs_repl_wrapper_without_counts_or_hint_override() {
        let input = vec![
            tool_use_named("read-1", "toolu_read", "Read", "src/lib.rs"),
            tool_result("result-read", "toolu_read", ToolResultStatus::Success),
            tool_use_named("repl-1", "toolu_repl", "REPL", "batch file operations"),
            RenderableMessage::user_tool_result("result-repl", "toolu_repl", "ok", false),
            tool_use_named_with_input(
                "grep-1",
                "toolu_grep",
                "Grep",
                Some(serde_json::json!({"pattern": "needle"})),
                "pattern: \"needle\"",
            ),
            tool_result("result-grep", "toolu_grep", ToolResultStatus::Success),
            RenderableMessage::user("u1", "next prompt"),
        ];

        let collapsed = collapse_read_search_groups(input);

        assert_eq!(collapsed.len(), 2);
        assert!(matches!(
            &collapsed[0].kind,
            RenderableMessageKind::CollapsedReadSearch(CollapsedReadSearchGroup {
                read_count: 1,
                search_count: 1,
                list_count: 0,
                bash_count: 0,
                mcp_call_count: 0,
                hint,
                verbose_entries,
                ..
            }) if hint == "\"needle\""
                && verbose_entries.iter().any(|entry| matches!(
                    entry,
                    CollapsedReadSearchEntry::ToolUse { tool_name, .. } if tool_name == "REPL"
                ))
        ));
        assert_eq!(collapsed[1].uuid, "u1");
    }

    #[test]
    fn collapse_read_search_keeps_non_search_bash_visible_on_main_screen() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _fullscreen = EnvVarGuard::set("CLAUDE_CODE_NO_FLICKER", "0");
        let input = vec![
            tool_use_named("bash-run", "toolu_bash_run", "Bash", "npm test"),
            tool_result("result-run", "toolu_bash_run", ToolResultStatus::Success),
        ];

        let collapsed = collapse_read_search_groups(input.clone());

        assert_eq!(collapsed, input);
    }

    #[test]
    fn collapse_read_search_classifies_powershell_read_and_search_like_official() {
        let input = vec![
            tool_use_named(
                "ps-read",
                "toolu_ps_read",
                "PowerShell",
                "Get-Content .\\README.md",
            ),
            tool_result("result-read", "toolu_ps_read", ToolResultStatus::Success),
            tool_use_named(
                "ps-search",
                "toolu_ps_search",
                "PowerShell",
                "Select-String -Path src\\*.rs -Pattern needle",
            ),
            tool_result(
                "result-search",
                "toolu_ps_search",
                ToolResultStatus::Success,
            ),
            RenderableMessage::user("u1", "next prompt"),
        ];

        let collapsed = collapse_read_search_groups(input);

        assert_eq!(collapsed.len(), 2);
        assert!(matches!(
            &collapsed[0].kind,
            RenderableMessageKind::CollapsedReadSearch(CollapsedReadSearchGroup {
                read_count: 1,
                search_count: 1,
                list_count: 0,
                bash_count: 0,
                mcp_call_count: 0,
                hint,
                verbose_entries,
                ..
            // CC `:839-882`: the read has no `file_path`, so its command is the
            // hint; a shell search has no `pattern` and leaves it.
            }) if hint == "$ Get-Content .\\README.md"
                && verbose_entries.iter().any(|entry| matches!(
                    entry,
                    CollapsedReadSearchEntry::ToolUse { tool_name, input: Some(input), .. }
                        if tool_name == "PowerShell"
                            && input["command"].as_str().is_some_and(|command| command.contains("Get-Content"))
                ))
                && verbose_entries.iter().any(|entry| matches!(
                    entry,
                    CollapsedReadSearchEntry::ToolUse { tool_name, input: Some(input), .. }
                        if tool_name == "PowerShell"
                            && input["command"].as_str().is_some_and(|command| command.contains("Select-String"))
                ))
        ));
        assert_eq!(collapsed[1].uuid, "u1");
    }

    #[test]
    fn collapse_read_search_defers_skippable_rows_after_summary() {
        let input = vec![
            tool_use_named("read-1", "toolu_read", "Read", "src/lib.rs"),
            RenderableMessage::assistant_block(
                "thinking",
                crate::types::message::AssistantContent::Thinking {
                    text: "thinking".to_string(),
                    signature: String::new(),
                },
            ),
            tool_result("result-read", "toolu_read", ToolResultStatus::Error),
            RenderableMessage::assistant_block(
                "a1",
                crate::types::message::AssistantContent::Text("done".to_string().into()),
            ),
        ];

        let collapsed = collapse_read_search_groups(input);
        let ids = collapsed
            .iter()
            .map(|message| message.uuid.as_str())
            .collect::<Vec<_>>();

        assert_eq!(ids, vec!["collapsed-read-1", "thinking", "a1"]);
        assert!(matches!(
            &collapsed[0].kind,
            RenderableMessageKind::CollapsedReadSearch(_)
        ));
    }

    #[test]
    fn collapse_read_search_absorbs_pre_tool_use_hook_timing() {
        let input = vec![
            tool_use_named("read-1", "toolu_read", "Read", "src/lib.rs"),
            stop_hook_summary("hook-1", Some("PreToolUse"), 2, false, false, Some(250)),
            tool_result("result-read", "toolu_read", ToolResultStatus::Success),
            RenderableMessage::user("u1", "next prompt"),
        ];

        let collapsed = collapse_read_search_groups(input);
        let ids = collapsed
            .iter()
            .map(|message| message.uuid.as_str())
            .collect::<Vec<_>>();

        assert_eq!(ids, vec!["collapsed-read-1", "u1"]);
        assert!(matches!(
            &collapsed[0].kind,
            RenderableMessageKind::CollapsedReadSearch(CollapsedReadSearchGroup {
                hook_total_ms: Some(250),
                hook_count: 2,
                hook_infos,
                ..
            }) if hook_infos.len() == 1
        ));
    }

    #[test]
    fn collapse_read_search_keeps_nested_memory_attachment_outside_deferred_badge() {
        let input = vec![
            tool_use_named("read-1", "toolu_read", "Read", "src/lib.rs"),
            RenderableMessage {
                uuid: "nested-memory".to_string(),
                kind: RenderableMessageKind::Attachment(Attachment::NestedMemory {
                    path: "project-memory.md".to_string(),
                    content: crate::utils::claudemd::MemoryFileInfo {
                        path: "project-memory.md".to_string(),
                        memory_type: "Project".to_string(),
                        content: String::new(),
                        parent: None,
                        globs: None,
                        content_differs_from_disk: None,
                        raw_content: None,
                    },
                    display_path: "project-memory.md".to_string(),
                }),
            },
            tool_result("result-read", "toolu_read", ToolResultStatus::Success),
            RenderableMessage::user("u1", "next prompt"),
        ];

        let collapsed = collapse_read_search_groups(input);
        let ids = collapsed
            .iter()
            .map(|message| message.uuid.as_str())
            .collect::<Vec<_>>();

        assert_eq!(ids, vec!["nested-memory", "collapsed-read-1", "u1"]);
    }

    #[test]
    fn collapse_read_search_absorbs_relevant_memories_into_memory_read_count() {
        let input = vec![
            tool_use_named("read-1", "toolu_read", "Read", "src/lib.rs"),
            RenderableMessage {
                uuid: "memories".to_string(),
                kind: RenderableMessageKind::Attachment(Attachment::RelevantMemories {
                    memories: vec![
                        RelevantMemory {
                            path: "/tmp/alpha.md".to_string(),
                            content: "alpha".to_string(),
                            mtime_ms: Some(1),
                            header: None,
                            limit: None,
                        },
                        RelevantMemory {
                            path: "/tmp/beta.md".to_string(),
                            content: "beta".to_string(),
                            mtime_ms: Some(2),
                            header: None,
                            limit: None,
                        },
                    ],
                }),
            },
            tool_result("result-read", "toolu_read", ToolResultStatus::Success),
            RenderableMessage::user("u1", "next prompt"),
        ];

        let collapsed = collapse_read_search_groups(input);
        let ids = collapsed
            .iter()
            .map(|message| message.uuid.as_str())
            .collect::<Vec<_>>();

        assert_eq!(ids, vec!["collapsed-read-1", "u1"]);
        assert!(matches!(
            &collapsed[0].kind,
            RenderableMessageKind::CollapsedReadSearch(CollapsedReadSearchGroup {
                read_count: 1,
                memory_read_count: 2,
                relevant_memories,
                ..
            }) if relevant_memories.len() == 2
        ));
    }

    #[test]
    fn collapse_teammate_shutdowns_batches_consecutive_teammate_shutdowns() {
        let input = vec![
            teammate_shutdown("mate-1"),
            teammate_shutdown("mate-2"),
            RenderableMessage::assistant_block(
                "text",
                crate::types::message::AssistantContent::Text("done".to_string().into()),
            ),
            teammate_shutdown("mate-3"),
        ];

        let collapsed = collapse_teammate_shutdowns(input);

        assert_eq!(collapsed.len(), 3);
        assert!(matches!(
            &collapsed[0].kind,
            RenderableMessageKind::Attachment(Attachment::TeammateShutdownBatch { count: 2 })
        ));
        assert_eq!(collapsed[1].uuid, "text");
        assert!(matches!(
            &collapsed[2].kind,
            RenderableMessageKind::Attachment(Attachment::TaskStatus { .. })
        ));
    }

    #[test]
    fn collapse_hook_summaries_merges_consecutive_same_labeled_hooks() {
        let input = vec![
            stop_hook_summary("hook-1", Some("PreToolUse"), 1, false, false, Some(120)),
            stop_hook_summary("hook-2", Some("PreToolUse"), 2, true, true, Some(250)),
            stop_hook_summary("hook-3", Some("PostToolUse"), 1, false, false, Some(50)),
        ];

        let collapsed = collapse_hook_summaries(input);

        assert_eq!(collapsed.len(), 2);
        assert!(matches!(
            &collapsed[0].kind,
            RenderableMessageKind::System(SystemMessage::StopHookSummary {
                hook_label: Some(label),
                hook_count: 3,
                prevented_continuation: true,
                has_output: true,
                total_duration_ms: Some(250),
                ..
            }) if label == "PreToolUse"
        ));
        assert_eq!(collapsed[1].uuid, "hook-3");
    }

    #[test]
    fn collapse_hook_summaries_leaves_unlabeled_stop_summaries_standalone() {
        let input = vec![
            stop_hook_summary("stop-1", None, 1, false, false, None),
            stop_hook_summary("stop-2", None, 1, false, false, None),
        ];

        let collapsed = collapse_hook_summaries(input);
        let ids = collapsed
            .iter()
            .map(|message| message.uuid.as_str())
            .collect::<Vec<_>>();

        assert_eq!(ids, vec!["stop-1", "stop-2"]);
    }

    #[test]
    fn row_metadata_matches_official_message_row_boundaries() {
        let rows = vec![
            RenderableMessage::user("u1", "first"),
            RenderableMessage::user("u2", "second"),
            RenderableMessage {
                uuid: "collapsed".to_string(),
                kind: RenderableMessageKind::CollapsedReadSearch(CollapsedReadSearchGroup {
                    read_count: 1,
                    search_count: 0,
                    list_count: 0,
                    bash_count: 0,
                    git_op_bash_count: 0,
                    commits: Vec::new(),
                    pushes: Vec::new(),
                    branches: Vec::new(),
                    prs: Vec::new(),
                    mcp_call_count: 0,
                    mcp_server_names: Vec::new(),
                    memory_search_count: 0,
                    memory_read_count: 0,
                    memory_write_count: 0,
                    team_memory_search_count: 0,
                    team_memory_read_count: 0,
                    team_memory_write_count: 0,
                    hook_total_ms: None,
                    hook_count: 0,
                    hook_infos: Vec::new(),
                    relevant_memories: Vec::new(),
                    verbose_entries: Vec::new(),
                    hint: "Reading".to_string(),
                }),
            },
            RenderableMessage::assistant_block(
                "thinking",
                crate::types::message::AssistantContent::Thinking {
                    text: "skip".to_string(),
                    signature: String::new(),
                },
            ),
            RenderableMessage::assistant_block(
                "a1",
                crate::types::message::AssistantContent::Text("content".to_string().into()),
            ),
        ];

        assert!(!is_user_continuation(&rows, 0));
        assert!(is_user_continuation(&rows, 1));
        assert!(has_content_after_index(&rows, 2));
        assert!(!has_content_after_index(&rows, 0));
    }

    fn thinking_row(uuid: &str, text: &str) -> RenderableMessage {
        RenderableMessage::assistant_block(
            uuid,
            crate::types::message::AssistantContent::Thinking {
                text: text.to_string(),
                signature: String::new(),
            },
        )
    }

    fn text_row(uuid: &str, text: &str) -> RenderableMessage {
        RenderableMessage::assistant_block(
            uuid,
            crate::types::message::AssistantContent::Text(text.to_string().into()),
        )
    }

    /// Two turns: the earlier one's thinking, then the current one's first
    /// thinking, a tool round trip, and its last thinking.
    fn two_thinking_turns() -> Vec<RenderableMessage> {
        vec![
            RenderableMessage::user("q1", "first question"),
            thinking_row("t-old", "OLD_THOUGHT"),
            text_row("a1", "first answer"),
            RenderableMessage::user("q2", "second question"),
            thinking_row("t-first", "FIRST_THOUGHT"),
            tool_use_named("tool", "toolu_1", "Bash", "ls"),
            tool_result("result", "toolu_1", ToolResultStatus::Success),
            thinking_row("t-last", "LAST_THOUGHT"),
            text_row("a2", "second answer"),
        ]
    }

    /// CC `Messages.tsx:460-480`: the search runs back from the end, passes
    /// over tool results and the tool-use interrupt marker (which
    /// `isNotEmptyMessage` drops), and stops at the previous turn's prompt.
    #[test]
    fn last_thinking_block_in_turn_matches_official_backward_search() {
        assert_eq!(
            last_thinking_block_in_turn(&two_thinking_turns()).as_deref(),
            Some("t-last:0")
        );

        let mut no_thinking_this_turn = two_thinking_turns();
        no_thinking_this_turn.truncate(4);
        assert_eq!(
            last_thinking_block_in_turn(&no_thinking_this_turn).as_deref(),
            Some("no-thinking")
        );

        let interrupted = vec![
            RenderableMessage::user("q1", "question"),
            thinking_row("t1", "THOUGHT"),
            RenderableMessage::user(
                "interrupt",
                crate::utils::messages::INTERRUPT_MESSAGE_FOR_TOOL_USE,
            ),
        ];
        assert_eq!(
            last_thinking_block_in_turn(&interrupted).as_deref(),
            Some("t1:0")
        );

        assert_eq!(last_thinking_block_in_turn(&[text_row("a", "x")]), None);
    }

    /// CC `Messages.tsx:441-449,455-459`.
    #[test]
    fn streaming_thinking_visibility_and_the_hidden_id_match_official() {
        let finished_at = |ended_at| crate::utils::messages::StreamingThinking {
            thinking: "t".to_string(),
            is_streaming: false,
            streaming_ended_at: Some(ended_at),
        };
        let now = 1_000_000;
        assert!(!is_streaming_thinking_visible(None, now));
        assert!(is_streaming_thinking_visible(
            Some(&crate::utils::messages::StreamingThinking {
                thinking: "t".to_string(),
                is_streaming: true,
                streaming_ended_at: None,
            }),
            now
        ));
        assert!(is_streaming_thinking_visible(
            Some(&finished_at(now - 29_999)),
            now
        ));
        assert!(!is_streaming_thinking_visible(
            Some(&finished_at(now - 30_000)),
            now
        ));

        let rows = two_thinking_turns();
        assert_eq!(last_thinking_block_id(false, true, &rows), None);
        assert_eq!(last_thinking_block_id(false, false, &rows), None);
        assert_eq!(
            last_thinking_block_id(true, true, &rows).as_deref(),
            Some("streaming")
        );
        assert_eq!(
            last_thinking_block_id(true, false, &rows).as_deref(),
            Some("t-last:0")
        );
        assert_eq!(last_thinking_block_id(true, false, &[]), None);
    }

    fn render_thinking_messages(
        screen: Screen,
        streaming_thinking: Option<Arc<crate::utils::messages::StreamingThinking>>,
    ) -> String {
        let input = Arc::new(two_thinking_turns());
        let tools = Arc::new(crate::tools::get_all_base_tools());
        let current_theme = *theme::current();
        element! {
            ContextProvider(value: Context::owned(current_theme)) {
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        Messages(
                            messages: Arc::clone(&input),
                            tools: Arc::clone(&tools),
                            screen: screen,
                            verbose: screen == Screen::Transcript,
                            hide_logo: true,
                            is_loading: false,
                            hide_past_thinking: screen == Screen::Transcript,
                            streaming_thinking: streaming_thinking.clone(),
                        )
                    }.into_any()),
                )
            }
        }
        .render(Some(100))
        .to_string()
    }

    /// CC `Messages.tsx:455-481`, `Message.tsx:449-461`: the transcript
    /// screen shows only the current turn's last thinking block; the prompt
    /// screen hides none (Cometix shows thinking there, expanded by default).
    #[test]
    fn the_transcript_screen_shows_only_the_turns_last_thinking() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _fullscreen = EnvVarGuard::set("CLAUDE_CODE_NO_FLICKER", "0");
        let transcript = render_thinking_messages(Screen::Transcript, None);
        assert!(
            transcript.contains("LAST_THOUGHT"),
            "transcript:\n{transcript}"
        );
        assert!(
            !transcript.contains("OLD_THOUGHT") && !transcript.contains("FIRST_THOUGHT"),
            "transcript:\n{transcript}"
        );

        let prompt = render_thinking_messages(Screen::Prompt, None);
        for thought in ["OLD_THOUGHT", "FIRST_THOUGHT", "LAST_THOUGHT"] {
            assert!(prompt.contains(thought), "prompt:\n{prompt}");
        }
    }

    /// CC `Messages.tsx:457-458,997-1009`: while the streaming thinking is
    /// visible the transcript hides every completed thinking block and shows
    /// that one after the rows.
    #[test]
    fn visible_streaming_thinking_replaces_the_transcripts_thinking_blocks() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _fullscreen = EnvVarGuard::set("CLAUDE_CODE_NO_FLICKER", "0");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let transcript = render_thinking_messages(
            Screen::Transcript,
            Some(Arc::new(crate::utils::messages::StreamingThinking {
                thinking: "LIVE_THOUGHT".to_string(),
                is_streaming: false,
                streaming_ended_at: Some(now),
            })),
        );
        assert!(
            !transcript.contains("LAST_THOUGHT"),
            "transcript:\n{transcript}"
        );
        let live = transcript
            .find("LIVE_THOUGHT")
            .unwrap_or_else(|| panic!("transcript:\n{transcript}"));
        let answer = transcript.find("second answer").expect("the last row");
        assert!(answer < live, "after the rows:\n{transcript}");
    }

    /// The transcript's Messages with a streaming thinking that each F9
    /// toggles on (ended now) or off, on a settled, not-loading conversation.
    #[component]
    fn StreamingThinkingToggle(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let mut shown = hooks.use_state(|| false);
        hooks.use_terminal_events(move |event| {
            if let TerminalEvent::Key(KeyEvent {
                code: KeyCode::F(9),
                kind: KeyEventKind::Press,
                ..
            }) = event
            {
                shown.set(!shown.get());
            }
        });
        let messages = hooks.use_const(|| Arc::new(two_thinking_turns()));
        let tools = hooks.use_const(|| Arc::new(crate::tools::get_all_base_tools()));
        let streaming_thinking = hooks.use_memo(
            || {
                shown.get().then(|| {
                    Arc::new(crate::utils::messages::StreamingThinking {
                        thinking: "LIVE_THOUGHT".to_string(),
                        is_streaming: false,
                        streaming_ended_at: Some(
                            std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .unwrap()
                                .as_millis() as u64,
                        ),
                    })
                })
            },
            shown.get(),
        );
        element! {
            Messages(
                messages: Arc::clone(&messages),
                tools: Arc::clone(&tools),
                screen: Screen::Transcript,
                verbose: true,
                hide_logo: true,
                is_loading: false,
                hide_past_thinking: true,
                streaming_thinking: streaming_thinking,
            )
        }
    }

    /// The memo keys on a mounted tree (`MessagesMemoKey`,
    /// `MessageRowsMemoKey`, the thinking row's static key): when the
    /// streaming thinking comes and goes on a settled conversation, the turn's
    /// last thinking row hides and comes back and the streaming block appears
    /// and leaves — none of them kept from the frame before.
    #[test]
    fn a_mounted_transcript_follows_the_streaming_thinking_coming_and_going() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _fullscreen = EnvVarGuard::set("CLAUDE_CODE_NO_FLICKER", "0");
        futures::executor::block_on(async {
            let (keys, events) = futures::channel::mpsc::unbounded();
            let current_theme = *theme::current();
            let mut app = element! {
                ContextProvider(value: Context::owned(current_theme)) {
                    crate::state::app_state::AppStateProvider(
                        children: crate::state::app_state::ProviderChildren::new(|| element! {
                            StreamingThinkingToggle
                        }.into_any()),
                    )
                }
            };
            let mut frames = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(100, 40),
            ));
            let without =
                |frame: &str| frame.contains("LAST_THOUGHT") && !frame.contains("LIVE_THOUGHT");
            let with =
                |frame: &str| !frame.contains("LAST_THOUGHT") && frame.contains("LIVE_THOUGHT");
            let first = frames.next().await.expect("a frame").to_string();
            assert!(without(&first), "frame=\n{first}");
            for expected_with in [true, false] {
                keys.unbounded_send(TerminalEvent::Key(KeyEvent::new(
                    KeyEventKind::Press,
                    KeyCode::F(9),
                )))
                .unwrap();
                let frame = frames.next().await.expect("a frame").to_string();
                let matches = if expected_with {
                    with(&frame)
                } else {
                    without(&frame)
                };
                assert!(
                    matches,
                    "streaming thinking {expected_with}, frame=\n{frame}"
                );
            }
        });
    }
}
