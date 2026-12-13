//! Snip projection seam.
//! Maps to CC `services/compact/snipProjection.ts` `projectSnippedView(...)`.
//!
//! The checked-in upstream file is currently a generated empty stub, but
//! `utils/messages.ts#getMessagesAfterCompactBoundary(...)` still imports and
//! calls `projectSnippedView(...)` when HISTORY_SNIP is enabled. Keep this
//! no-op projection at the same responsibility boundary so `messagesForQuery`
//! construction has the official control-flow slot without inventing snip
//! semantics from missing source.

/// Maps to: CC `services/compact/snipProjection.ts` `projectSnippedView(...)`.
///
/// TODO: Port the real projection once upstream source is available. The safe
/// behavior for the current generated-stub source is identity projection.
pub fn project_snipped_view(
    messages: Vec<crate::types::message::Message>,
) -> Vec<crate::types::message::Message> {
    messages
}
