//! Maps to: CC `components/ConfigurableShortcutHint.tsx`: the shortcut comes
//! from `useShortcutDisplay(action, context, fallback)`.

use crate::components::design_system::keyboard_shortcut_hint::KeyboardShortcutHint;
use crate::keybindings::types::ContextName;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct ConfigurableShortcutHintProps {
    /// Maps to official `action: KeybindingAction`.
    pub action: String,
    /// Maps to official `context: KeybindingContextName`.
    pub context: String,
    /// Maps to official `fallback`.
    pub fallback: String,
    /// Maps to official `description`; passed as `KeyboardShortcutHint.action`.
    pub description: String,
    pub parens: bool,
    pub bold: bool,
    /// Explicit style projection for parents that wrap the official component
    /// in a styled Ink `<Text>` node.
    pub dim: bool,
    pub italic: bool,
}

#[component]
pub fn ConfigurableShortcutHint(
    props: &ConfigurableShortcutHintProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        &mut hooks,
        &props.action,
        ContextName::from_official_str(&props.context),
        &props.fallback,
    );

    element! {
        KeyboardShortcutHint(
            shortcut: shortcut,
            action: props.description.clone(),
            parens: props.parens,
            bold: props.bold,
            dim: props.dim,
            italic: props.italic,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configurable_shortcut_hint_reads_live_injected_runtime() {
        let mut bindings = crate::keybindings::default_bindings::default_bindings();
        bindings.push(crate::keybindings::types::ParsedBinding {
            chord: crate::keybindings::parser::parse_chord("right"),
            action: None,
            context: ContextName::Attachments,
        });
        bindings.push(crate::keybindings::types::ParsedBinding {
            chord: crate::keybindings::parser::parse_chord("f4"),
            action: Some("attachments:next".to_string()),
            context: ContextName::Attachments,
        });
        let runtime = crate::keybindings::keybinding_context::KeybindingRuntime::new(bindings);
        let text = element! {
            ContextProvider(value: Context::owned(runtime)) {
                ConfigurableShortcutHint(
                    action: "attachments:next".to_string(),
                    context: "Attachments".to_string(),
                    fallback: "→".to_string(),
                    description: "next".to_string(),
                )
            }
        }
        .render(Some(80))
        .to_string();

        assert_eq!(text.trim_end(), "f4 to next");
    }
}
