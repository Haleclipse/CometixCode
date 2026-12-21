//! Maps to: CC `components/wizard/WizardNavigationFooter.tsx:1-37`.

use crate::components::configurable_shortcut_hint::ConfigurableShortcutHint;
use crate::components::design_system::byline::Byline;
use crate::components::design_system::keyboard_shortcut_hint::{
    KeyboardShortcutHint, KeyboardShortcutHintStyleContext,
};
use crate::hooks::use_exit_on_ctrl_cd_with_keybindings::use_exit_on_ctrl_cd_with_keybindings;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct WizardNavigationFooterProps {
    /// iocraft equivalent of official optional ReactNode instructions.
    pub instructions: Vec<AnyElement<'static>>,
    /// Convenient styled text projection for wizard step implementations.
    pub instruction_text: Option<String>,
}

/// Maps to: CC `WizardNavigationFooter`.
#[component]
pub fn WizardNavigationFooter(
    props: &mut WizardNavigationFooterProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let exit_state = use_exit_on_ctrl_cd_with_keybindings(&mut hooks, None, true);
    let custom = props.instructions.drain(..).collect::<Vec<_>>();
    let instruction_text = props.instruction_text.clone();
    // CC `:30` `<Text dimColor>`: ThemedText's `inactive` foreground (no SGR
    // dim), which the instructions' uncolored hint text inherits.
    let inactive = hooks
        .try_use_context::<crate::utils::theme::Theme>()
        .map(|theme| theme.inactive)
        .unwrap_or_else(|| crate::utils::theme::current().inactive);

    // CC `:30-34`: the `<Text dimColor>` takes Ink's default `wrap`, so the
    // exit hint and string instructions fold at the footer's width.
    let body: AnyElement<'static> = if let Some(hint) = exit_state.hint() {
        element! { Text(content: hint.to_string(), color: inactive, wrap: TextWrap::Wrap) }
            .into_any()
    } else if !custom.is_empty() {
        element! { View(flex_direction: FlexDirection::Row) { #(custom) } }.into_any()
    } else if let Some(text) = instruction_text {
        element! { Text(content: text, color: inactive, wrap: TextWrap::Wrap) }.into_any()
    } else {
        element! {
            Byline {
                KeyboardShortcutHint(
                    shortcut: "↑↓".to_string(), action: "navigate".to_string(),
                )
                KeyboardShortcutHint(
                    shortcut: "Enter".to_string(), action: "select".to_string(),
                )
                ConfigurableShortcutHint(
                    action: "confirm:no".to_string(), context: "Confirmation".to_string(),
                    fallback: "Esc".to_string(), description: "go back".to_string(),
                )
            }
        }
        .into_any()
    };

    element! {
        View(margin_left: 3u32, margin_top: 1u32) {
            ContextProvider(value: Context::owned(KeyboardShortcutHintStyleContext {
                dim: false,
                italic: false,
                color: Some(inactive),
            })) { #(vec![body]) }
        }
    }
}
