//! Maps to: CC `keybindings/shortcutFormat.ts` — the display text of a
//! configured shortcut outside a component (commands, services, hooks that are
//! not React). Components use [`super::use_shortcut_display`], which reads the
//! keybinding context instead of loading the bindings.

use super::resolver::get_binding_display_text;
use super::types::ContextName;

/// Maps to: CC `shortcutFormat.ts:38-63` `getShortcutDisplay`: the bindings
/// `loadKeybindingsSync()` gives, or `fallback` — logged as
/// `tengu_keybinding_fallback_used` once per `action:context` for the process
/// (`LOGGED_FALLBACKS`, `:19`).
pub fn get_shortcut_display(action: &str, context: &ContextName, fallback: &str) -> String {
    static LOGGED_FALLBACKS: std::sync::LazyLock<
        std::sync::Mutex<std::collections::HashSet<String>>,
    > = std::sync::LazyLock::new(Default::default);
    let bindings = crate::keybindings::load_user_bindings::load_keybindings_sync();
    let Some(resolved) = get_binding_display_text(action, context, &bindings) else {
        let key = format!("{action}:{}", context.as_official_str());
        let first = LOGGED_FALLBACKS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key);
        if first {
            crate::services::analytics::log_event(
                "tengu_keybinding_fallback_used",
                serde_json::json!({
                    "action": action,
                    "context": context.as_official_str(),
                    "fallback": fallback,
                    "reason": "action_not_found",
                }),
            );
        }
        return fallback.to_string();
    };
    resolved
}
