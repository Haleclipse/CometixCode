//! Context-collapse service seam.
//! Maps to CC `services/contextCollapse/index.ts`.
//!
//! The checked-in upstream `services/contextCollapse/index.ts` is currently a
//! generated empty stub, while `query.ts` still contains the optional
//! `contextCollapse.applyCollapsesIfNeeded(...)` control-flow slot before
//! autocompact. Cometix keeps this as a safe no-op seam at that official query
//! position until a non-stub upstream implementation exists.

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContextCollapseResult {
    /// Maps to official `applyCollapsesIfNeeded(...).messages`.
    pub messages: Vec<crate::types::message::Message>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContextCollapseOverflowRecovery {
    /// Maps to official `recoverFromOverflow(...).messages`.
    pub messages: Vec<crate::types::message::Message>,
    /// Maps to official `recoverFromOverflow(...).committed`.
    pub committed: usize,
}

/// Maps to: CC `services/contextCollapse/index.ts` `isContextCollapseEnabled()`.
///
/// The module exists only under `feature('CONTEXT_COLLAPSE')`, off in the
/// production build, and its readers check the feature first (`query.ts:616`,
/// `:800`, `autoCompact.ts:215`); the check lives here once for them. The
/// call sites that use the module without asking whether it is enabled
/// (`query.ts:440`, `:1090`, `autoCompact.ts:179`, `postCompactCleanup.ts:42`)
/// check the feature where they are.
pub fn is_context_collapse_enabled() -> bool {
    crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::ContextCollapse,
    ) && (crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("COMETIX_CONTEXT_COLLAPSE").as_deref(),
    ) || crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_CONTEXT_COLLAPSE").as_deref(),
    ) || crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CONTEXT_COLLAPSE").as_deref(),
    ))
}

/// Maps to the `resetContextCollapse()` call made by CC
/// `services/compact/postCompactCleanup.ts:42-48`.
///
/// The checked-in `services/contextCollapse/index.ts` is a generated empty
/// stub and Cometix therefore has no process-wide collapse store to mutate.
/// Keep the reset boundary explicit so the real store has one owner when a
/// source-backed implementation becomes available.
pub fn reset_context_collapse() {}

/// Maps to: CC `services/contextCollapse/index.ts` `applyCollapsesIfNeeded(...)`.
pub fn apply_collapses_if_needed(
    messages_for_query: Vec<crate::types::message::Message>,
    _tool_use_context: &crate::tool::ToolUseContext,
    _query_source: &crate::constants::query_source::QuerySource,
) -> ContextCollapseResult {
    // Store-backed context collapse is not ported yet. Keep this as an
    // explicit no-op at the official control-flow point so autocompact receives
    // the projected view once the service is implemented.
    ContextCollapseResult {
        messages: messages_for_query,
    }
}

/// Maps to: CC `query.ts` optional
/// `contextCollapse.isWithheldPromptTooLong(...)` check.
pub fn is_withheld_prompt_too_long(
    error: &crate::types::message::SystemApiErrorMessage,
    _query_source: &crate::constants::query_source::QuerySource,
) -> bool {
    is_context_collapse_enabled()
        && (error
            .content
            .starts_with(crate::services::api::errors::PROMPT_TOO_LONG_ERROR_MESSAGE)
            || error
                .error_details
                .as_deref()
                .is_some_and(|details| details.to_ascii_lowercase().contains("prompt is too long")))
}

/// Maps to: CC `query.ts` optional `contextCollapse.recoverFromOverflow(...)`.
pub fn recover_from_overflow(
    messages_for_query: Vec<crate::types::message::Message>,
    _query_source: &crate::constants::query_source::QuerySource,
) -> ContextCollapseOverflowRecovery {
    // Store-backed staged collapse draining is not ported yet. Returning
    // `committed = 0` mirrors the official no-recovery path while preserving
    // the query-loop branch that must run before reactive compact/stop hooks.
    ContextCollapseOverflowRecovery {
        messages: messages_for_query,
        committed: 0,
    }
}
