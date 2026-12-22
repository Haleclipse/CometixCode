//! Session cache clearing utilities.
//!
//! Maps to: CC `commands/clear/caches.ts`.
//!
//! Keep this module light: it is imported from the `/clear` path (and later
//! `--resume` / `--continue`). Call only helpers that already exist; missing
//! CC clears are documented inline and landed with their owning modules.

use std::collections::HashSet;

/// Maps to: CC `clearSessionCaches(preservedAgentIds)`.
///
/// Clears session-scoped caches without touching messages/session ID/hooks.
/// When `preserved_agent_ids` is non-empty, requestId-keyed state (pending
/// permission callbacks, dump/cache-break tracking) is left intact because it
/// cannot be safely scoped to the main session (CC comment).
pub fn clear_session_caches(preserved_agent_ids: &HashSet<String>) {
    let has_preserved = !preserved_agent_ids.is_empty();

    // CC: getUserContext / getSystemContext memo caches.
    crate::context::clear_user_context_cache();
    crate::context::clear_system_context_cache();
    // getGitStatus / getSessionStartDate memo caches are not yet represented.

    // Maps to: CC `clearFileSuggestionCaches`.
    crate::hooks::file_suggestions::clear_file_suggestion_caches();
    crate::utils::suggestions::directory_completion::clear_path_cache();

    // CC: clearCommandsCache then clearDynamicSkills. A new conversation must
    // rediscover nested Read-triggered skills instead of inheriting them.
    crate::commands::clear_commands_cache();
    crate::skills::load_skills_dir::clear_dynamic_skills();

    // CC: resetPromptCacheBreakDetection — not ported.

    // Clear system prompt injection (cache breaker).
    crate::context::set_system_prompt_injection(None);

    // Clear last emitted date so it's re-detected on next turn.
    crate::bootstrap::state::set_last_emitted_date(None);

    crate::services::compact::post_compact_cleanup::run_post_compact_cleanup(None);

    // `/clear` uses the stronger session-start reason after compact cleanup;
    // the current cache owner treats both reasons identically while the future
    // InstructionsLoaded hook owner may distinguish them.
    crate::utils::claudemd::reset_get_memory_files_cache("session_start");

    crate::utils::attachments::reset_sent_skill_names();
    crate::bootstrap::state::clear_invoked_skills(Some(preserved_agent_ids));

    crate::utils::image_store::clear_stored_image_paths();

    // CC: clearAllSessions (sessionIngress) — not ported.

    // Clear swarm permission pending callbacks (Batch 5d residual).
    if !has_preserved {
        crate::hooks::use_swarm_permission_poller::clear_all_pending_callbacks();
        // Maps to CC `clearAllDumpState()` from dumpPrompts.ts.
        crate::services::api::dump_prompts::clear_all_dump_state();
        crate::services::api::dump_prompts::clear_api_request_cache();
    }

    // CC: Tungsten / COMMIT_ATTRIBUTION / repository / bash prefix / dump /
    // invoked skills / git dir / magic docs /
    // ToolSearch / agent definitions / SkillTool prompt — land with owners.

    crate::services::lsp::diagnostic_registry::reset_all_lsp_diagnostic_state();
    // CC `caches.ts:127` `clearSessionEnvVars()`: `/env` values end with the
    // conversation.
    crate::utils::session_env_vars::clear_session_env_vars();
    crate::tools::web_fetch_tool::utils::clear_web_fetch_cache();
}
