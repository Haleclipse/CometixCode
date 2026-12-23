//! Maps to: CC `components/MessageRow.tsx`.
//! The row boundary mirrors Claude Code's native-scrollback safeguards: static
//! rows reuse their retained child tree, while dynamic rows are wrapped in
//! `OffscreenFreeze` so timer/spinner updates stop once they move into terminal
//! scrollback.

use super::message::Message;
use super::messages_list::MessageLookups;
use crate::components::offscreen_freeze::OffscreenFreeze;
use crate::types::message::{RenderableMessage, RenderableMessageKind, SystemMessage};
use crate::utils::theme::ThemeName;
use iocraft::prelude::*;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeSet, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

#[derive(Default, Props)]
pub struct MessageRowProps {
    pub messages: Arc<Vec<RenderableMessage>>,
    pub index: usize,
    /// Maps to: CC `Messages.tsx:792-795` — `conversationId` is part of every
    /// row key (`${msg.uuid}-${conversationId}`), so a compact reset's bump
    /// (REPL.tsx:3461-3463) invalidates cached row subtrees here too.
    pub conversation_id: u64,
    pub add_margin: bool,
    /// Whether the previous renderable row is also a user row.
    pub is_user_continuation: bool,
    /// Whether non-skippable content follows this row. Currently only used by
    /// collapsed read/search rows in the official implementation.
    pub has_content_after: bool,
    /// Animation gate owned by the row layer in official `MessageRow.tsx`.
    pub can_animate: bool,
    /// Overall query loading state, needed by active collapsed groups.
    pub is_loading: bool,
    /// Shared official `buildMessageLookups(...)`-style output.
    pub lookups: Option<Arc<MessageLookups>>,
    /// Official tool/message UI expansion gate.
    pub verbose: bool,
    /// Ctrl+O transcript mode expansion gate.
    pub is_transcript_mode: bool,
    /// Cometix: expand thinking blocks by default.
    pub expand_thinking: bool,
    /// Cometix: expand collapsed read/search groups by default.
    pub expand_collapsed_read_search: bool,
    /// Terminal columns, included in the row memo key because wrapping changes
    /// visible output even when message content is unchanged.
    pub columns: u16,
    /// Maps to: CC `Messages.tsx:260` `inProgressToolUseIDs: Set<string>`,
    /// threaded down from REPL-owned state (`REPL.tsx:1897`).
    pub in_progress_tool_use_ids: Arc<HashSet<String>>,
    /// Maps to: CC `MessageRow.tsx:40` `streamingToolUseIDs: Set<string>`,
    /// reduced from REPL-owned `streamingToolUses` (`REPL.tsx:1255`).
    pub streaming_tool_use_ids: Arc<HashSet<String>>,
    /// Maps to: CC `MessageRow.tsx:121` `tools` (destructured from the row
    /// props, declared on `Props` beside `commands`) — the live main-loop pool
    /// arriving from `Messages.tsx:822`, forwarded to `Message` at `:201`.
    ///
    /// Deliberately absent from [`MessageRowRenderKey`]: CC's
    /// `areMessageRowPropsEqual` (`MessageRow.tsx:306-356`) never compares
    /// `tools`, so a resolved row keeps its rendered tree when the pool
    /// changes. The pool-change re-render happens one level up, where CC's
    /// `Messages` comparator does compare it (`Messages.tsx:1079-1087`).
    pub tools: Arc<Vec<crate::types::tools::Tool>>,
    /// Maps to: CC `MessageRow.tsx:44` `lastThinkingBlockId`, computed by
    /// `Messages.tsx:455-481` and handed to `Message` at `:213`.
    pub last_thinking_block_id: Option<String>,
    /// Maps to: CC `MessageRow.tsx:45` `latestBashOutputUUID`, computed by
    /// `Messages.tsx:483-506` and handed to `Message` at `:214`.
    pub latest_bash_output_uuid: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MessageRowRenderKey {
    message: RenderableMessage,
    /// CC row-key generation term (`Messages.tsx:793`).
    conversation_id: u64,
    add_margin: bool,
    is_user_continuation: bool,
    has_content_after: bool,
    verbose: bool,
    is_transcript_mode: bool,
    expand_thinking: bool,
    expand_collapsed_read_search: bool,
    columns: u16,
    /// CC `MessageRow.tsx:333-341`: compared only for a row with thinking
    /// content (`hasThinkingContent`), so it is `None` for every other row.
    last_thinking_block_id: Option<String>,
    /// CC `MessageRow.tsx:328-331` and `Message.tsx:513-517`: only whether
    /// this row is the latest bash output is compared, not the id itself.
    is_latest_bash_output: bool,
    /// Not an `areMessageRowPropsEqual` term: React re-renders the row's
    /// themed descendants past the memo when the ThemeProvider value changes,
    /// and iocraft reads context only in an update. It also keys the
    /// CachedSubtree, whose cells carry the old palette.
    theme: ThemeName,
}

#[derive(Default)]
pub struct MessageRow {
    last_static_key: Option<MessageRowRenderKey>,
    /// Counts the frames in which a descendant updated itself; part of the
    /// `CachedSubtree` key so such a frame redraws and re-snapshots the row.
    descendant_generation: u64,
}

impl Component for MessageRow {
    type Props<'a> = MessageRowProps;

    fn new(_props: &Self::Props<'_>) -> Self {
        Self::default()
    }

    fn update(
        &mut self,
        props: &mut Self::Props<'_>,
        mut hooks: Hooks,
        updater: &mut ComponentUpdater,
    ) {
        let hooks = hooks.with_context_stack(updater.component_context_stack());
        let (theme, _) = crate::components::design_system::theme_provider::use_theme(&hooks);
        let Some(message) = props.messages.get(props.index).cloned() else {
            if self.last_static_key.is_none() {
                return;
            }
            self.last_static_key = None;
            let mut style = iocraft::taffy::style::Style::default();
            style.flex_direction = iocraft::taffy::style::FlexDirection::Column;
            style.size.width = iocraft::taffy::style::Dimension::percent(1.0);
            updater.set_layout_style_if_changed(style);
            updater.update_children(Vec::<AnyElement<'static>>::new(), None);
            return;
        };

        let next_static_key = message_row_static_key(&message, props, theme);
        // Contract D (PORTING.md `iocraft selected external-store subscription
        // carrier`): a manual bailout must still let a descendant's own
        // AppState subscription through, as CC's `useSyncExternalStore`
        // re-renders a subscriber past any memoized ancestor.
        let descendant_changed = updater.children_have_pending_change();
        if next_static_key.is_some()
            && self.last_static_key.as_ref() == next_static_key.as_ref()
            && !descendant_changed
        {
            return;
        }
        // Contract D again, at the cache: a descendant's own update (a
        // transcript-mode `SystemAPIErrorMessage` countdown) must reach the
        // screen. Ink blits only clean nodes from its cache
        // (`render-node-to-output.ts:452-480`, `!node.dirty`); a snapshot
        // keyed on the unchanged row would paint the old frame over it. A new
        // key redraws this frame, and the quiet frames after it blit the
        // fresh snapshot.
        if descendant_changed {
            self.descendant_generation = self.descendant_generation.wrapping_add(1);
        }
        let generation = self.descendant_generation;
        let static_cache_key = next_static_key
            .as_ref()
            .map(|key| format!("{}-{generation}", message_row_cache_key(key)));
        self.last_static_key = next_static_key;
        let is_active_collapsed_group = is_active_collapsed_group(&message, props);
        // CC `MessageRow.tsx:172-186`.
        let should_animate =
            should_animate_row(&message, props.can_animate, &props.in_progress_tool_use_ids);
        // CC `MessageRow.tsx:189-193` `hasMetadata`: on the transcript screen
        // an assistant row holding a text block gets the right-aligned
        // timestamp and model row (`:227-246`), and its message no margin of
        // its own (`:199`). The timestamp is always set here, so
        // `(timestamp || model)` holds. A grouped or collapsed row's display
        // message carries tool uses, never text.
        let metadata_message = match &message.kind {
            RenderableMessageKind::Assistant {
                message: assistant, ..
            } if props.is_transcript_mode
                && assistant.content.iter().any(|content| {
                    matches!(content, crate::types::message::AssistantContent::Text(_))
                }) =>
            {
                Some(crate::types::message::Message::Assistant(assistant.clone()))
            }
            _ => None,
        };
        let add_margin = if metadata_message.is_some() {
            false
        } else {
            props.add_margin
        };

        let mut style = iocraft::taffy::style::Style::default();
        style.flex_direction = iocraft::taffy::style::FlexDirection::Column;
        style.size.width = iocraft::taffy::style::Dimension::percent(1.0);
        updater.set_layout_style_if_changed(style);

        // One call site for the row whether it is static or not (PORTING `One
        // call site per kept child`): React keeps `<Message>` mounted when only
        // the cache around it turns on or off, and the row's content keeps its
        // state — a collapsed group's max counts, its hint timer — across that
        // change. The cache is `CachedSubtree(enabled)` instead of a second
        // branch.
        let is_static = static_cache_key.is_some();
        updater.update_children(
            std::iter::once(element! {
                OffscreenFreeze(skip_poll: true) {
                    CachedSubtree(
                        cache_key: static_cache_key.unwrap_or_default(),
                        enabled: Some(is_static),
                        damage_on_restore: false,
                    ) {
                        View(width: 100pct, flex_direction: FlexDirection::Column) {
                            #(metadata_message.map(|metadata| element! {
                                View(
                                    flex_direction: FlexDirection::Row,
                                    justify_content: JustifyContent::FLEX_END,
                                    column_gap: 1u32,
                                    margin_top: 1u32,
                                ) {
                                    crate::components::message_timestamp::MessageTimestamp(
                                        message: Some(metadata.clone()),
                                        is_transcript_mode: true,
                                    )
                                    crate::components::message_model::MessageModel(
                                        message: Some(metadata),
                                        is_transcript_mode: true,
                                    )
                                }
                            }))
                            Message(
                                message: message,
                                add_margin: add_margin,
                                can_animate: should_animate,
                                verbose: props.verbose,
                                is_transcript_mode: props.is_transcript_mode,
                                expand_thinking: props.expand_thinking,
                                expand_collapsed_read_search: props.expand_collapsed_read_search,
                                in_progress_tool_use_ids: Arc::clone(&props.in_progress_tool_use_ids),
                                lookups: props.lookups.clone(),
                                // CC `MessageRow.tsx:201` `tools={tools}`.
                                tools: Arc::clone(&props.tools),
                                is_active_collapsed_group: is_active_collapsed_group,
                                // CC `MessageRow.tsx:212`.
                                is_user_continuation: props.is_user_continuation,
                                last_thinking_block_id: props.last_thinking_block_id.clone(),
                                // CC `MessageRow.tsx:214`.
                                latest_bash_output_uuid: props.latest_bash_output_uuid.clone(),
                            )
                        }
                    }
                }
            }),
            None,
        );
    }
}

fn message_row_cache_key(key: &MessageRowRenderKey) -> String {
    let mut hasher = DefaultHasher::new();
    format!("{key:?}").hash(&mut hasher);
    // `${msg.uuid}-${conversationId}` (CC Messages.tsx:793) plus the content
    // hash: a compact reset's generation bump invalidates cached subtrees even
    // for a row whose uuid and content survive the reset.
    format!(
        "message-row-{}-{}-{:x}",
        key.message.uuid,
        key.conversation_id,
        hasher.finish()
    )
}

fn message_row_static_key(
    message: &RenderableMessage,
    props: &MessageRowProps,
    theme: ThemeName,
) -> Option<MessageRowRenderKey> {
    message_row_static_key_from_parts(
        message,
        props.conversation_id,
        props.add_margin,
        props.is_user_continuation,
        props.has_content_after,
        props.lookups.as_deref(),
        props.verbose,
        props.is_transcript_mode,
        props.expand_thinking,
        props.expand_collapsed_read_search,
        props.columns,
        &props.in_progress_tool_use_ids,
        &props.streaming_tool_use_ids,
        props.last_thinking_block_id.as_deref(),
        props.latest_bash_output_uuid.as_deref(),
        theme,
    )
}

#[allow(clippy::too_many_arguments)]
fn message_row_static_key_from_parts(
    message: &RenderableMessage,
    conversation_id: u64,
    add_margin: bool,
    is_user_continuation: bool,
    has_content_after: bool,
    lookups: Option<&MessageLookups>,
    verbose: bool,
    is_transcript_mode: bool,
    expand_thinking: bool,
    expand_collapsed_read_search: bool,
    columns: u16,
    in_progress_tool_use_ids: &HashSet<String>,
    streaming_tool_use_ids: &HashSet<String>,
    last_thinking_block_id: Option<&str>,
    latest_bash_output_uuid: Option<&str>,
    theme: ThemeName,
) -> Option<MessageRowRenderKey> {
    // CC memoizes a row at two levels, and either one skips its re-render:
    // `MessageRow`'s comparator once the row is neither streaming nor waiting
    // on a tool (`if (isStreaming || !isResolved) return false`,
    // `MessageRow.tsx:340-351`), and `Message`'s once the row renders
    // statically (`prev.isStatic && next.isStatic`, `Message.tsx:522`). This
    // one key stands for both. Transcript mode renders every row statically
    // (`Messages.tsx:1101`), so an unresolved row there stops taking updates
    // from its props, as in CC ("messages never re-render",
    // `HookProgressMessage.tsx:30-31`); a child's own state still updates it,
    // as `Memo` honors. `lookups: None` mounts keep `should_render_statically`'s
    // existing treat-as-resolved extension.
    // collapsed_read_search is never static in prompt mode (matches
    // shouldRenderStatically) — `MessageRow.tsx:317-323`.
    let memo_may_bail = !(matches!(message.kind, RenderableMessageKind::CollapsedReadSearch(_))
        && !is_transcript_mode)
        && !is_message_streaming(message, streaming_tool_use_ids)
        && lookups
            .is_none_or(|lookups| all_tools_resolved(message, &lookups.resolved_tool_use_ids));
    (memo_may_bail
        || should_render_statically(
            message,
            lookups,
            is_transcript_mode,
            in_progress_tool_use_ids,
            streaming_tool_use_ids,
        ))
    .then(|| MessageRowRenderKey {
        message: message.clone(),
        conversation_id,
        add_margin,
        is_user_continuation,
        has_content_after,
        verbose,
        is_transcript_mode,
        expand_thinking,
        expand_collapsed_read_search,
        columns,
        last_thinking_block_id: crate::components::message::has_thinking_content(message)
            .then(|| last_thinking_block_id.map(str::to_string))
            .flatten(),
        is_latest_bash_output: latest_bash_output_uuid == Some(message.uuid.as_str()),
        theme,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn message_row_static_memo_key(
    message: &RenderableMessage,
    conversation_id: u64,
    add_margin: bool,
    is_user_continuation: bool,
    has_content_after: bool,
    lookups: Option<&MessageLookups>,
    verbose: bool,
    is_transcript_mode: bool,
    expand_thinking: bool,
    expand_collapsed_read_search: bool,
    columns: u16,
    in_progress_tool_use_ids: &HashSet<String>,
    streaming_tool_use_ids: &HashSet<String>,
    last_thinking_block_id: Option<&str>,
    latest_bash_output_uuid: Option<&str>,
    theme: ThemeName,
) -> Option<String> {
    message_row_static_key_from_parts(
        message,
        conversation_id,
        add_margin,
        is_user_continuation,
        has_content_after,
        lookups,
        verbose,
        is_transcript_mode,
        expand_thinking,
        expand_collapsed_read_search,
        columns,
        in_progress_tool_use_ids,
        streaming_tool_use_ids,
        last_thinking_block_id,
        latest_bash_output_uuid,
        theme,
    )
    .as_ref()
    .map(message_row_cache_key)
}

/// Maps to: CC `utils/messages.ts:2765-2793` `getToolUseID`, over the kinds a
/// render row carries. A user message's `sourceToolUseID` has no field on the
/// Rust carrier yet, so such a row answers as CC does when the field is
/// absent (seam).
fn get_tool_use_id(message: &RenderableMessage) -> Option<&str> {
    match &message.kind {
        RenderableMessageKind::Attachment(_) => {
            crate::components::messages_list::hook_attachment_parts(message)
                .map(|(tool_use_id, _, _)| tool_use_id)
        }
        RenderableMessageKind::Assistant { .. } => assistant_tool_use_id(message),
        RenderableMessageKind::User { message } => match message.first_content_block() {
            Some(crate::types::message::UserContent::ToolResult(tool_result))
                if !tool_result.tool_use_id.0.is_empty() =>
            {
                Some(tool_result.tool_use_id.0.as_str())
            }
            _ => None,
        },
        RenderableMessageKind::Progress { tool_use_id, .. } => Some(tool_use_id.as_str()),
        RenderableMessageKind::System(SystemMessage::Informational { tool_use_id, .. }) => {
            tool_use_id.as_deref()
        }
        _ => None,
    }
}

/// Maps to: CC `MessageRow.tsx:255-271` `isMessageStreaming`.
fn is_message_streaming(
    message: &RenderableMessage,
    streaming_tool_use_ids: &HashSet<String>,
) -> bool {
    match &message.kind {
        RenderableMessageKind::GroupedToolUse(group) => group.messages.iter().any(|member| {
            assistant_tool_use_id(member).is_some_and(|id| streaming_tool_use_ids.contains(id))
        }),
        RenderableMessageKind::CollapsedReadSearch(group) => {
            crate::utils::collapse_read_search::tool_use_ids_from_collapsed_group(group)
                .any(|id| streaming_tool_use_ids.contains(id))
        }
        _ => get_tool_use_id(message).is_some_and(|id| streaming_tool_use_ids.contains(id)),
    }
}

/// Maps to: CC `MessageRow.tsx:277-298` `allToolsResolved`.
fn all_tools_resolved(
    message: &RenderableMessage,
    resolved_tool_use_ids: &BTreeSet<String>,
) -> bool {
    match &message.kind {
        RenderableMessageKind::GroupedToolUse(group) => group.messages.iter().all(|member| {
            assistant_tool_use_id(member).is_some_and(|id| resolved_tool_use_ids.contains(id))
        }),
        RenderableMessageKind::CollapsedReadSearch(group) => {
            crate::utils::collapse_read_search::tool_use_ids_from_collapsed_group(group)
                .all(|id| resolved_tool_use_ids.contains(id))
        }
        RenderableMessageKind::Assistant { message: assistant } => {
            if let Some(crate::types::message::AssistantContent::ServerToolUse(block)) =
                assistant.first_content_block()
            {
                return resolved_tool_use_ids.contains(block.id.0.as_str());
            }
            get_tool_use_id(message).is_none_or(|id| resolved_tool_use_ids.contains(id))
        }
        _ => get_tool_use_id(message).is_none_or(|id| resolved_tool_use_ids.contains(id)),
    }
}

/// The row's block is the first non-identity block — normalize
/// guarantees one real block per row.
fn assistant_tool_use_id(message: &RenderableMessage) -> Option<&str> {
    match &message.kind {
        RenderableMessageKind::Assistant { message } => match message.first_content_block() {
            Some(crate::types::message::AssistantContent::ToolUse(tool_use))
                if !tool_use.id.0.is_empty() =>
            {
                Some(tool_use.id.0.as_str())
            }
            _ => None,
        },
        _ => None,
    }
}

/// CC `useGetToolFromMessages` (UserToolResultMessage.tsx:43) resolves
/// the source tool through lookups — the result row does not store the tool
/// name. This reads it from the tool_use block on the looked-up row.
pub(crate) fn assistant_tool_use_name(message: &RenderableMessage) -> Option<String> {
    match &message.kind {
        RenderableMessageKind::Assistant { message } => match message.first_content_block() {
            Some(crate::types::message::AssistantContent::ToolUse(tool_use)) => {
                Some(tool_use.name.clone())
            }
            _ => None,
        },
        _ => None,
    }
}

/// The lookup companion to [`assistant_tool_use_name`]: CC's reject leaf
/// renders from the paired tool_use INPUT (`UserToolRejectMessage.tsx:14`).
pub(crate) fn assistant_tool_use_input(message: &RenderableMessage) -> Option<serde_json::Value> {
    match &message.kind {
        RenderableMessageKind::Assistant { message } => match message.first_content_block() {
            Some(crate::types::message::AssistantContent::ToolUse(tool_use)) => {
                Some(tool_use.input.clone())
            }
            _ => None,
        },
        _ => None,
    }
}

/// The ids covered by a group's `results` rows. CC's grouped renderer
/// pairs members with results the same way (`GroupedToolUseContent.tsx:39-48`);
/// here the presence of a member's result row stands in for
/// `resolvedToolUseIDs` on `lookups: None` mounts.
fn grouped_result_ids(group: &crate::types::message::GroupedToolUseMessage) -> HashSet<&str> {
    group
        .results
        .iter()
        .filter_map(|row| match &row.kind {
            RenderableMessageKind::User { message } => match message.first_content_block() {
                Some(crate::types::message::UserContent::ToolResult(tool_result))
                    if !tool_result.tool_use_id.0.is_empty() =>
                {
                    Some(tool_result.tool_use_id.0.as_str())
                }
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn is_assistant_tool_use(message: &RenderableMessage) -> bool {
    matches!(
        &message.kind,
        RenderableMessageKind::Assistant { message } if matches!(
            message.first_content_block(),
            Some(crate::types::message::AssistantContent::ToolUse(_))
        )
    )
}

/// Maps to: CC `Messages.tsx:1101-1140` `shouldRenderStatically`.
pub(crate) fn should_render_statically(
    message: &RenderableMessage,
    lookups: Option<&MessageLookups>,
    is_transcript_mode: bool,
    in_progress_tool_use_ids: &HashSet<String>,
    streaming_tool_use_ids: &HashSet<String>,
) -> bool {
    if is_transcript_mode {
        return true;
    }

    match &message.kind {
        // Progress never reaches the render list (`Messages.tsx:590` filters
        // it before this decision in CC); totality arm only.
        RenderableMessageKind::Progress { .. } => true,
        // CC `Messages.tsx:1109-1135`: attachment, user and assistant rows
        // answer to the tool use `getToolUseID` finds for them.
        RenderableMessageKind::Attachment(_)
        | RenderableMessageKind::User { .. }
        | RenderableMessageKind::Assistant { .. } => {
            if let RenderableMessageKind::Assistant { message: assistant } = &message.kind
                && let Some(crate::types::message::AssistantContent::ServerToolUse(block)) =
                    assistant.first_content_block()
            {
                return lookups.is_none_or(|lookups| {
                    lookups.resolved_tool_use_ids.contains(block.id.0.as_str())
                });
            }
            let Some(tool_use_id) = get_tool_use_id(message) else {
                return true;
            };
            // CC `Messages.tsx:1122-1127`, in CC's order: streaming first,
            // then in-progress. Both sets are REPL-owned state
            // (`REPL.tsx:1255,1897`), not re-derived from this row — a row
            // that carried its own status made the transcript the authority
            // and inverted CC's direction.
            if streaming_tool_use_ids.contains(tool_use_id)
                || in_progress_tool_use_ids.contains(tool_use_id)
            {
                return false;
            }
            // Check if there are any unresolved PostToolUse hooks for this tool use
            // If so, keep the message transient so the HookProgressMessage can update
            if lookups.is_some_and(|lookups| {
                crate::components::messages_list::has_unresolved_hooks_from_lookup(
                    tool_use_id,
                    "PostToolUse",
                    lookups,
                )
            }) {
                return false;
            }
            sibling_tools_resolved(tool_use_id, lookups)
        }
        RenderableMessageKind::System(SystemMessage::ApiError { .. }) => false,
        RenderableMessageKind::System(_) => true,
        // CC `Messages.tsx:1142-1151`: a group is static when every member
        // row's tool_use id is in `lookups.resolvedToolUseIDs` (a member
        // without a tool_use block fails the `every`). The Rust arm keeps its
        // two existing extensions — the live-set guard and, for
        // `lookups: None` mounts, treating a present result row in
        // `group.results` as resolved — but sources both from the rows now
        // that the group carries no derived state (types/message.ts:140-144).
        RenderableMessageKind::GroupedToolUse(group) => {
            let result_ids = grouped_result_ids(group);
            group.messages.iter().all(|member| {
                assistant_tool_use_id(member).is_some_and(|tool_use_id| {
                    !in_progress_tool_use_ids.contains(tool_use_id)
                        && (result_ids.contains(tool_use_id)
                            || lookups
                                .map(|lookups| lookups.resolved_tool_use_ids.contains(tool_use_id))
                                .unwrap_or(false))
                })
            })
        }
        RenderableMessageKind::CollapsedReadSearch(_) => false,
    }
}

/// Maps to: CC `MessageRow.tsx:172-186`.
///
/// ```ts
/// let shouldAnimate = false
/// if (canAnimate) {
///   if (isGrouped) {
///     shouldAnimate = msg.messages.some(m => {
///       const content = m.message.content[0]
///       return content?.type === 'tool_use' && inProgressToolUseIDs.has(content.id)
///     })
///   } else if (isCollapsed) {
///     shouldAnimate = hasAnyToolInProgress(msg, inProgressToolUseIDs)
///   } else {
///     const toolUseID = getToolUseID(msg)
///     shouldAnimate = !toolUseID || inProgressToolUseIDs.has(toolUseID)
///   }
/// }
/// ```
///
/// `canAnimate` is the outer gate (no permission dialog, message selector or
/// local command UI holds animation, `Messages.tsx:764-767`); which rows
/// actually animate is a per-row question answered by the live set. Cometix passed the
/// gate straight through, so every row spun for the duration of a turn instead
/// of only the row whose tool was executing.
///
/// The non-tool branch keeps CC's `!toolUseID ||`: a row with no tool use at
/// all — the streaming assistant text — animates whenever the gate is open.
fn should_animate_row(
    message: &RenderableMessage,
    can_animate: bool,
    in_progress_tool_use_ids: &HashSet<String>,
) -> bool {
    if !can_animate {
        return false;
    }
    match &message.kind {
        RenderableMessageKind::GroupedToolUse(group) => group.messages.iter().any(|member| {
            assistant_tool_use_id(member)
                .is_some_and(|tool_use_id| in_progress_tool_use_ids.contains(tool_use_id))
        }),
        RenderableMessageKind::CollapsedReadSearch(group) => {
            crate::utils::collapse_read_search::has_any_tool_in_progress(
                group,
                in_progress_tool_use_ids,
            )
        }
        RenderableMessageKind::Assistant { .. } if is_assistant_tool_use(message) => {
            match assistant_tool_use_id(message) {
                Some(tool_use_id) => in_progress_tool_use_ids.contains(tool_use_id),
                None => true,
            }
        }
        _ => true,
    }
}

/// Maps to: CC `MessageRow.tsx:142-147` —
///
///   const isActiveCollapsedGroup =
///     isCollapsed &&
///     (hasAnyToolInProgress(msg, inProgressToolUseIDs) ||
///       (isLoading && !hasContentAfter))
///
/// with CC's own note that `hasAnyToolInProgress` takes priority: "if tools
/// are running, always show active regardless of what else is in the message
/// list (avoids false finalization during parallel execution)". Handed to
/// `Message` as a prop (`:211`), not written into the row.
fn is_active_collapsed_group(message: &RenderableMessage, props: &MessageRowProps) -> bool {
    let RenderableMessageKind::CollapsedReadSearch(group) = &message.kind else {
        return false;
    };
    crate::utils::collapse_read_search::has_any_tool_in_progress(
        group,
        &props.in_progress_tool_use_ids,
    ) || (props.is_loading && !props.has_content_after)
}

/// Maps to: CC `Messages.tsx:1135` `every(siblingToolUseIDs,
/// lookups.resolvedToolUseIDs)` over `getSiblingToolUseIDsFromLookup`
/// (`utils/messages.ts:1421-1430`): a tool use the lookups hold no siblings
/// for is the empty set, which `every` passes — a non-tool hook's random
/// `toolUseID` among them.
fn sibling_tools_resolved(tool_use_id: &str, lookups: Option<&MessageLookups>) -> bool {
    let Some(lookups) = lookups else {
        return true;
    };

    lookups
        .sibling_tool_use_ids
        .get(tool_use_id)
        .is_none_or(|sibling_ids| {
            sibling_ids
                .iter()
                .all(|id| lookups.resolved_tool_use_ids.contains(id))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::message::SystemMessageLevel;
    use std::collections::BTreeSet;

    fn user_message(id: &str) -> RenderableMessage {
        RenderableMessage::user(id, "hello")
    }

    fn api_error(id: &str) -> RenderableMessage {
        RenderableMessage {
            uuid: id.to_string(),
            kind: RenderableMessageKind::System(SystemMessage::ApiError {
                base: crate::types::message::SystemBase::with_uuid(id),
                error: "rate limited".to_string(),
                retry_in_ms: 2000,
                retry_attempt: 1,
                max_retries: 3,
            }),
        }
    }

    fn system_text(id: &str) -> RenderableMessage {
        RenderableMessage::system_notice(id, "notice", SystemMessageLevel::Info)
    }

    fn tool_use(id: &str, tool_use_id: &str) -> RenderableMessage {
        RenderableMessage::assistant_block(
            id,
            crate::types::message::AssistantContent::ToolUse(crate::types::message::ToolUseBlock {
                id: crate::types::ids::ToolUseId(tool_use_id.to_string()),
                name: "Bash".to_string(),
                input: serde_json::json!({"command": "echo hi"}),
            }),
        )
    }

    fn tool_result(id: &str, tool_use_id: &str) -> RenderableMessage {
        RenderableMessage::user_tool_result(id, tool_use_id, "ok", false)
    }

    fn resolved_lookup(tool_use_id: &str) -> MessageLookups {
        let mut lookups = MessageLookups::default();
        lookups
            .resolved_tool_use_ids
            .insert(tool_use_id.to_string());
        lookups.sibling_tool_use_ids.insert(
            tool_use_id.to_string(),
            BTreeSet::from([tool_use_id.to_string()]),
        );
        lookups
    }

    /// CC `Message.tsx:326-334`, off `MessageRow.tsx:212`: a pasted image
    /// under the text it came with is joined to it; one that starts the turn
    /// has a margin instead.
    #[test]
    fn an_image_under_its_users_text_is_joined_to_it_like_official() {
        let messages = Arc::new(vec![
            user_message("text"),
            RenderableMessage::user_block(
                "image",
                crate::types::message::UserContent::Image {
                    media_type: "image/png".to_string(),
                    data: String::new(),
                },
            ),
        ]);
        let render = |is_user_continuation: bool| {
            element! {
                ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                    MessageRow(
                        messages: Arc::clone(&messages),
                        index: 1usize,
                        add_margin: true,
                        is_user_continuation: is_user_continuation,
                        columns: 40u16,
                    )
                }
            }
            .render(Some(40))
            .to_string()
        };
        assert_eq!(render(true).trim_end(), "  ⎿ \u{a0}[Image #1]");
        assert_eq!(render(false).trim_end(), "\n[Image #1]");
    }

    #[test]
    fn row_memo_skips_when_either_official_memo_layer_would() {
        // CC memoizes at two levels and either skips: `MessageRow`'s
        // comparator once nothing is streaming or unresolved
        // (MessageRow.tsx:340-351), `Message`'s once the row is static
        // (Message.tsx:522). Transcript mode is static throughout
        // (Messages.tsx:1101), so even an in-flight row skips there.
        let key = |lookups: &MessageLookups, streaming: &HashSet<String>, transcript: bool| {
            message_row_static_memo_key(
                &tool_use("tool1", "toolu_1"),
                0,
                true,
                false,
                false,
                Some(lookups),
                false,
                transcript,
                true,
                true,
                100,
                &HashSet::new(),
                streaming,
                None,
                None,
                ThemeName::Dark,
            )
        };
        let mut unresolved = MessageLookups::default();
        unresolved.sibling_tool_use_ids.insert(
            "toolu_1".to_string(),
            BTreeSet::from(["toolu_1".to_string()]),
        );
        let resolved = resolved_lookup("toolu_1");
        let streaming: HashSet<String> = ["toolu_1".to_string()].into_iter().collect();

        assert!(key(&unresolved, &HashSet::new(), true).is_some());
        assert!(key(&resolved, &streaming, true).is_some());
        assert!(key(&resolved, &HashSet::new(), true).is_some());
        // Prompt mode: neither layer skips an unresolved or streaming row.
        assert!(key(&unresolved, &HashSet::new(), false).is_none());
        assert!(key(&resolved, &streaming, false).is_none());
        assert!(key(&resolved, &HashSet::new(), false).is_some());
    }

    #[test]
    fn should_render_statically_matches_official_prompt_mode_core_cases() {
        let lookups = resolved_lookup("toolu_1");
        let idle = HashSet::new();
        let live: HashSet<String> = ["toolu_1".to_string()].into_iter().collect();

        assert!(should_render_statically(
            &user_message("u1"),
            Some(&lookups),
            false,
            &idle,
            &idle
        ));
        assert!(should_render_statically(
            &system_text("s1"),
            Some(&lookups),
            false,
            &idle,
            &idle
        ));
        assert!(!should_render_statically(
            &api_error("api1"),
            Some(&lookups),
            false,
            &idle,
            &idle
        ));
        // CC `Messages.tsx:1122-1127`: liveness comes from the REPL-owned set,
        // not from anything stored on the row — the same row is dynamic while
        // its id is in the set and static once the actor removes it.
        let row = tool_use("tool1", "toolu_1");
        assert!(!should_render_statically(
            &row,
            Some(&lookups),
            false,
            &live,
            &idle
        ));
        assert!(should_render_statically(
            &row,
            Some(&lookups),
            false,
            &idle,
            &idle
        ));
        // CC `Messages.tsx:1122` checks the streaming set FIRST: a tool_use
        // block that has streamed in but not started executing is in neither
        // the live set nor the resolved set, and would otherwise go static.
        assert!(!should_render_statically(
            &row,
            Some(&lookups),
            false,
            &idle,
            &live
        ));
        assert!(should_render_statically(
            &tool_result("result1", "toolu_1"),
            Some(&lookups),
            false,
            &idle,
            &idle
        ));
    }

    // The row-hydration test that lived here is gone with the hydration
    // itself: the tool-use row no longer carries progress, and
    // `render_assistant` reads `lookups.progress_messages_by_tool_use_id`
    // directly (CC `MessageRow.tsx:154-155`). Collection is pinned by
    // `build_message_lookups_tracks_progress_messages_by_tool_use_id`.
}
