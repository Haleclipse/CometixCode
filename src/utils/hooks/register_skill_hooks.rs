//! Register skill frontmatter hooks as session hooks.
//! Maps to: CC `utils/hooks/registerSkillHooks.ts`.
//!
//! Official receives `setAppState` and mutates `AppState.sessionHooks`. Cometix
//! stores session hooks in `session_hooks.rs` until full AppState session hook
//! parity lands, but preserves the official event/matcher/skillRoot boundary.

use super::session_hooks::{add_session_hook_with_skill_root, remove_session_hook};
use crate::services::hooks::{HOOK_EVENTS, HookCommand, HookEvent, HooksConfig};

/// Result summary for `register_skill_hooks(...)`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RegisterSkillHooksResult {
    pub registered_count: usize,
    /// Hooks with `once: true` are registered and retain their flag. CC removes
    /// them via an `onHookSuccess` callback after execution; Cometix exposes the
    /// same removal helper below until the shared hook orchestrator wires
    /// success callbacks.
    pub one_shot_count: usize,
}

/// Maps to: CC `registerSkillHooks(...)`.
pub fn register_skill_hooks(
    session_id: &str,
    hooks: &HooksConfig,
    _skill_name: &str,
    skill_root: Option<String>,
) -> RegisterSkillHooksResult {
    let mut result = RegisterSkillHooksResult::default();

    for event in HOOK_EVENTS {
        let Some(matchers) = hooks.get(event.as_str()) else {
            continue;
        };
        for matcher in matchers {
            let matcher_value = matcher.matcher.clone().unwrap_or_default();
            for hook in &matcher.hooks {
                if hook.once() == Some(true) {
                    result.one_shot_count += 1;
                }
                add_session_hook_with_skill_root(
                    session_id,
                    *event,
                    matcher_value.clone(),
                    hook.clone(),
                    skill_root.clone(),
                );
                result.registered_count += 1;
            }
        }
    }

    result
}

/// Maps to the `once: true` `onHookSuccess` callback inside CC
/// `registerSkillHooks(...)`.
pub fn remove_skill_session_hook_after_success(
    session_id: &str,
    event: HookEvent,
    hook: &HookCommand,
) {
    remove_session_hook(session_id, event, hook);
}
