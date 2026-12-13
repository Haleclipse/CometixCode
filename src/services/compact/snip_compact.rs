//! Snip compaction control-flow seam.
//! Maps to CC `services/compact/snipCompact.ts` `snipCompactIfNeeded(...)`.

#[derive(Debug, Clone, Default)]
pub struct SnipCompactResult {
    /// Maps to official `SnipCompactResult.messages`.
    pub messages: Vec<crate::types::message::Message>,
    /// Maps to official optional snip boundary message yielded by `query.ts`
    /// (`query.ts:406-407` `yield snipResult.boundaryMessage`) — a whole
    /// `Message`, like every other query yield.
    pub boundary_messages: Vec<crate::types::message::Message>,
    /// Maps to official `tokensFreed` threaded into autocompact.
    pub tokens_freed: i64,
}

/// Maps to: CC `services/compact/snipCompact.ts` `snipCompactIfNeeded(...)`.
///
/// The checked-in upstream source for `snipCompact.ts` is currently a
/// generated empty stub, while `query.ts` still has an explicit
/// `snipCompactIfNeeded(...)` control-flow slot and threads `tokensFreed` into
/// autocompact. Keep Cometix as a safe no-op seam at that official query-loop
/// position until a non-stub upstream implementation exists.
pub fn snip_compact_if_needed(
    messages_for_query: Vec<crate::types::message::Message>,
) -> SnipCompactResult {
    SnipCompactResult {
        messages: messages_for_query,
        boundary_messages: Vec::new(),
        tokens_freed: 0,
    }
}
