//! Maps to: CC `utils/logoV2Utils.ts`.
//!
//! This module contains LogoV2 runtime-data helpers, not UI rendering. Official
//! code preloads recent activity asynchronously into a module cache and render
//! code reads `getRecentActivitySync()`. Cometix reads the same lite logs
//! synchronously when the logo data is built: no transcript writes, resume
//! mutation, title generation, or session-file cleanup occurs.

use crate::types::logs::LogOption;
use crate::utils::process_env::JsTruthy;
use crate::utils::session_storage;
use std::sync::OnceLock;

/// CC `cachePromise` / `cachedActivity` (`logoV2Utils.ts:184-187`): filled
/// once, by the first `getRecentActivity` call.
static CACHED_ACTIVITY: OnceLock<Vec<LogOption>> = OnceLock::new();

/// Maps to: CC `utils/logoV2Utils.ts:189-219` `getRecentActivity`: the ten
/// newest lite logs of this project (`loadMessageLogs(10)`), filtered, the
/// first three kept, computed once per process.
pub fn get_recent_activity() -> Vec<LogOption> {
    CACHED_ACTIVITY
        .get_or_init(|| {
            recent_activity_from_logs(
                session_storage::load_message_logs(Some(10)),
                &crate::bootstrap::state::get_session_id(),
            )
        })
        .clone()
}

/// Maps to: CC `utils/logoV2Utils.ts:224-226` `getRecentActivitySync`: what
/// `getRecentActivity` cached, empty when setup did not preload it.
pub fn get_recent_activity_sync() -> Vec<LogOption> {
    CACHED_ACTIVITY.get().cloned().unwrap_or_default()
}

/// The filter and slice of `getRecentActivity` (`:197-211`).
fn recent_activity_from_logs(logs: Vec<LogOption>, current_session_id: &str) -> Vec<LogOption> {
    let is_prompt = |text: Option<&str>| text.truthy().is_some_and(|text| text != "No prompt");
    logs.into_iter()
        .filter(|log| {
            !log.is_sidechain
                && log.session_id.as_deref() != Some(current_session_id)
                && !log
                    .summary
                    .as_deref()
                    .is_some_and(|summary| summary.contains("I apologize"))
                && (is_prompt(log.summary.as_deref()) || is_prompt(Some(&log.first_prompt)))
        })
        .take(3)
        .collect()
}
