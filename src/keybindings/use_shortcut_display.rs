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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keybindings::parser::parse_chord;
    use crate::keybindings::types::ParsedBinding;

    #[derive(Default, Props)]
    struct ProbeProps {
        action: String,
        fallback: String,
    }

    #[component]
    fn Probe(props: &ProbeProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let shown = use_shortcut_display(
            &mut hooks,
            &props.action,
            ContextName::Global,
            &props.fallback,
        );
        element! { Text(content: shown) }
    }

    fn fallback_events() -> Vec<serde_json::Value> {
        crate::services::analytics::queued_events_for_test()
            .into_iter()
            .filter(|(name, _)| name == "tengu_keybinding_fallback_used")
            .map(|(_, metadata)| metadata)
            .collect()
    }

    /// CC `useShortcutDisplay.ts`: the context's binding wins; a remapped
    /// action shows its configured keys.
    #[test]
    fn shows_the_configured_binding_like_official() {
        let runtime = KeybindingRuntime::new(vec![ParsedBinding {
            chord: parse_chord("ctrl+y"),
            action: Some("app:toggleTranscript".to_string()),
            context: ContextName::Global,
        }]);
        let mut element = element! {
            ContextProvider(value: Context::owned(runtime)) {
                Probe(action: "app:toggleTranscript", fallback: "ctrl+o")
            }
        };
        assert_eq!(element.render(Some(40)).to_string().trim_end(), "ctrl+y");
        assert!(fallback_events().is_empty());
    }

    /// CC: no binding for the action, or no keybinding context at all, shows
    /// the fallback and logs it once with the reason.
    #[test]
    fn falls_back_and_logs_the_reason_like_official() {
        let mut unbound = element! {
            ContextProvider(value: Context::owned(KeybindingRuntime::new(Vec::new()))) {
                Probe(action: "chat:stash", fallback: "ctrl+s")
            }
        };
        assert_eq!(unbound.render(Some(40)).to_string().trim_end(), "ctrl+s");
        let mut no_context = element! {
            Probe(action: "help:dismiss", fallback: "esc")
        };
        assert_eq!(no_context.render(Some(40)).to_string().trim_end(), "esc");
        assert_eq!(
            fallback_events(),
            [
                serde_json::json!({
                    "action": "chat:stash",
                    "context": "Global",
                    "fallback": "ctrl+s",
                    "reason": "action_not_found",
                }),
                serde_json::json!({
                    "action": "help:dismiss",
                    "context": "Global",
                    "fallback": "esc",
                    "reason": "no_context",
                }),
            ]
        );
    }
}
