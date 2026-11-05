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

/// Convenience adapter for UI props that carry official context strings.
pub fn get_shortcut_display_for_context_name(
    action: &str,
    context: &str,
    fallback: &str,
) -> String {
    let context = ContextName::from_official_str(context);
    get_shortcut_display(action, &context, fallback)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keybindings::parser::parse_chord;
    use crate::keybindings::types::ParsedBinding;

    fn binding(keys: &str, action: Option<&str>, context: ContextName) -> ParsedBinding {
        ParsedBinding {
            chord: parse_chord(keys),
            action: action.map(str::to_string),
            context,
        }
    }

    /// CC `shortcutFormat.ts:38-63`: the loaded bindings' display text, or the
    /// fallback — logged once per `action:context` for the process.
    #[test]
    fn shortcut_display_returns_configured_binding_or_fallback_like_official() {
        crate::keybindings::load_user_bindings::set_cached_keybindings_for_testing(vec![binding(
            "ctrl+y",
            Some("app:toggleTranscript"),
            ContextName::Global,
        )]);
        assert_eq!(
            get_shortcut_display("app:toggleTranscript", &ContextName::Global, "ctrl+o"),
            "ctrl+y"
        );
        for _ in 0..2 {
            assert_eq!(
                get_shortcut_display("missing", &ContextName::Chat, "fallback"),
                "fallback"
            );
        }
        let logged = crate::services::analytics::queued_events_for_test()
            .into_iter()
            .filter(|(name, _)| name == "tengu_keybinding_fallback_used")
            .map(|(_, metadata)| metadata)
            .collect::<Vec<_>>();
        assert_eq!(
            logged,
            [serde_json::json!({
                "action": "missing",
                "context": "Chat",
                "fallback": "fallback",
                "reason": "action_not_found",
            })]
        );
    }

    #[test]
    fn shortcut_display_uses_default_bindings_for_official_context_names() {
        assert_eq!(
            get_shortcut_display_for_context_name("confirm:no", "Confirmation", "Esc"),
            "Esc"
        );
        assert_eq!(
            get_shortcut_display_for_context_name("app:toggleTranscript", "Global", "ctrl+o"),
            "ctrl+o"
        );
    }
}
