//! Maps to: CC `components/KeybindingWarnings.tsx`.
//!
//! Safety/runtime boundary: official `KeybindingWarnings` reads
//! `isKeybindingCustomizationEnabled()`, `getCachedKeybindingWarnings()`, and
//! `getKeybindingsPath()` from `keybindings/loadUserBindings.js`. Cometix does
//! not yet have the custom keybinding loader/runtime state, so this component
//! preserves the official render boundary from explicit snapshot props only. No
//! settings reads, filesystem reads, or keybinding validation side effects occur
//! here; the future keybinding-loader slice should pass the real snapshot.

pub use crate::keybindings::types::KeybindingWarningSeverity;
pub use crate::keybindings::validate::KeybindingWarning as KeybindingWarningItem;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct KeybindingWarningsProps {
    /// Maps to CC `isKeybindingCustomizationEnabled()`.
    pub enabled: bool,
    /// Maps to CC `getKeybindingsPath()`.
    pub keybindings_path: String,
    /// Maps to CC `getCachedKeybindingWarnings()`.
    pub warnings: Vec<KeybindingWarningItem>,
}

pub fn keybinding_warnings_should_render(enabled: bool, warnings_len: usize) -> bool {
    enabled && warnings_len > 0
}

/// Maps to: CC `components/KeybindingWarnings.tsx` `KeybindingWarnings`.
#[component]
pub fn KeybindingWarnings(
    props: &KeybindingWarningsProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();

    if !keybinding_warnings_should_render(props.enabled, props.warnings.len()) {
        return element! { View {} };
    }

    let errors = props
        .warnings
        .iter()
        .filter(|warning| warning.severity == KeybindingWarningSeverity::Error)
        .cloned()
        .collect::<Vec<_>>();
    let warns = props
        .warnings
        .iter()
        .filter(|warning| warning.severity == KeybindingWarningSeverity::Warning)
        .cloned()
        .collect::<Vec<_>>();
    let title_color = if errors.is_empty() {
        theme.warning
    } else {
        theme.error
    };

    // CC `:33-39`: every Text takes Ink's default `wrap`. In the location row
    // only the path shrinks (PORTING `Ink row box holding wrapping text`);
    // the label keeps its width.
    element! {
        View(flex_direction: FlexDirection::Column, margin_top: 1u32, margin_bottom: 1u32) {
            Text(content: "Keybinding Configuration Issues".to_string(), bold: true, color: title_color, wrap: TextWrap::Wrap)
            View(flex_direction: FlexDirection::Row) {
                View(flex_shrink: 0.0f32) {
                    Text(content: "Location: ".to_string(), color: theme.inactive)
                }
                Text(content: props.keybindings_path.clone(), color: theme.inactive, wrap: TextWrap::Wrap)
            }
            View(margin_left: 1u32, margin_top: 1u32, flex_direction: FlexDirection::Column) {
                #(errors.into_iter().map(|warning| element! {
                    KeybindingWarningRow(warning: warning)
                }))
                #(warns.into_iter().map(|warning| element! {
                    KeybindingWarningRow(warning: warning)
                }))
            }
        }
    }
}

#[derive(Default, Props)]
struct KeybindingWarningRowProps {
    warning: KeybindingWarningItem,
}

#[component]
fn KeybindingWarningRow(
    props: &KeybindingWarningRowProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let (label, color) = match props.warning.severity {
        KeybindingWarningSeverity::Error => ("[Error]", theme.error),
        KeybindingWarningSeverity::Warning => ("[Warning]", theme.warning),
    };
    let suggestion = props.warning.suggestion.clone();

    // CC `:41-66`: three default-`wrap` Texts in a row. Only the message
    // shrinks (PORTING `Ink row box holding wrapping text`); `└ ` and the tag
    // keep their width.
    element! {
        View(flex_direction: FlexDirection::Column) {
            View(flex_direction: FlexDirection::Row) {
                View(flex_shrink: 0.0f32) {
                    Text(content: "└ ".to_string(), color: theme.inactive)
                }
                View(flex_shrink: 0.0f32) {
                    Text(content: label.to_string(), color: color)
                }
                Text(content: format!(" {}", props.warning.message), color: theme.inactive, wrap: TextWrap::Wrap)
            }
            #(suggestion.map(|suggestion| element! {
                View(margin_left: 3u32) {
                    Text(content: format!("→ {suggestion}"), color: theme.inactive, wrap: TextWrap::Wrap)
                }
            }))
        }
    }
}
