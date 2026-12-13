//! Maps to: CC `keybindings/useShortcutDisplay.ts`.

use iocraft::prelude::*;

use super::keybinding_context::KeybindingRuntime;
use super::types::ContextName;

/// Maps to: CC `useShortcutDisplay(action, context, fallback)`: the display
/// text of the binding the keybinding context resolves for `action` in
/// `context`, or `fallback` when there is no context or no binding.
///
/// Falling back is logged as `tengu_keybinding_fallback_used` at most once per
/// mount, from an effect, as CC's `hasLoggedRef` + `useEffect` do.
pub fn use_shortcut_display(
    hooks: &mut Hooks,
    action: &str,
    context: ContextName,
    fallback: &str,
) -> String {
    let keybinding_context = hooks
        .try_use_context::<KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    let resolved = keybinding_context
        .as_ref()
        .and_then(|runtime| runtime.get_display_text(action, &context));
    let is_fallback = resolved.is_none();
    let reason = if keybinding_context.is_some() {
        "action_not_found"
    } else {
        "no_context"
    };

    let has_logged = hooks.use_ref(|| false);
    let effect_action = action.to_string();
    let effect_context = context.as_official_str().to_string();
    let effect_fallback = fallback.to_string();
    hooks.use_effect(
        move || {
            let mut has_logged = has_logged;
            if is_fallback && !has_logged.get() {
                has_logged.set(true);
                crate::services::analytics::log_event(
                    "tengu_keybinding_fallback_used",
                    serde_json::json!({
                        "action": effect_action,
                        "context": effect_context,
                        "fallback": effect_fallback,
                        "reason": reason,
                    }),
                );
            }
        },
        (
            is_fallback,
            action.to_string(),
            context.clone(),
            fallback.to_string(),
            reason,
        ),
    );

    resolved.unwrap_or_else(|| fallback.to_string())
}
