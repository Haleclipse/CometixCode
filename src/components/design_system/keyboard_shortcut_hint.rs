//! Maps to: CC `components/design-system/KeyboardShortcutHint.tsx`.
//! Renders inline keyboard help such as `Enter to confirm`.

use iocraft::prelude::*;

/// iocraft projection of Ink parent `<Text>` style inheritance for rich hint
/// trees such as Dialog and wizard footers.
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyboardShortcutHintStyleContext {
    pub dim: bool,
    pub italic: bool,
    /// The parent's resolved foreground color, which the hint's own uncolored
    /// Ink `<Text>` inherits — e.g. `theme.inactive` under a `<Text dimColor>`
    /// parent (`TeammateViewHeader.tsx:30-33`).
    pub color: Option<Color>,
}

#[derive(Default, Props)]
pub struct KeyboardShortcutHintProps {
    pub shortcut: String,
    pub action: String,
    pub parens: bool,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
}

#[component]
pub fn KeyboardShortcutHint(
    props: &KeyboardShortcutHintProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let inherited = hooks
        .try_use_context::<KeyboardShortcutHintStyleContext>()
        .map(|context| *context)
        .unwrap_or_default();
    let dim = props.dim || inherited.dim;
    let italic = props.italic || inherited.italic;
    let color = inherited.color;
    element! {
        View(flex_direction: FlexDirection::Row, flex_shrink: 0.0f32) {
            #(if props.parens {
                Some(element! { Text(content: "(".to_string(), color: color, dim: dim, italic: italic, wrap: TextWrap::NoWrap) })
            } else {
                None
            })
            Text(
                content: props.shortcut.clone(),
                color: color,
                weight: if props.bold { Weight::Bold } else { Weight::Normal },
                dim: dim,
                italic: italic,
                wrap: TextWrap::NoWrap,
            )
            Text(content: format!(" to {}", props.action), color: color, dim: dim, italic: italic, wrap: TextWrap::NoWrap)
            #(if props.parens {
                Some(element! { Text(content: ")".to_string(), color: color, dim: dim, italic: italic, wrap: TextWrap::NoWrap) })
            } else {
                None
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_shortcut_hint_matches_official_text_shape() {
        let canvas = element! {
            KeyboardShortcutHint(
                shortcut: "Enter".to_string(),
                action: "confirm".to_string(),
                bold: true,
            )
        }
        .render(Some(40));

        assert_eq!(canvas.to_string().trim_end(), "Enter to confirm");
        assert_eq!(
            canvas
                .resolved_text_style(0, 0)
                .expect("shortcut style")
                .weight,
            Weight::Bold
        );
    }

    #[test]
    fn keyboard_shortcut_hint_inherits_parent_text_projection() {
        let canvas = element! {
            ContextProvider(value: Context::owned(KeyboardShortcutHintStyleContext {
                dim: true,
                italic: true,
                color: None,
            })) {
                KeyboardShortcutHint(
                    shortcut: "Esc".to_string(),
                    action: "back".to_string(),
                )
            }
        }
        .render(Some(40));
        let style = canvas.resolved_text_style(0, 0).expect("hint style");
        assert_eq!(style.weight, Weight::Light);
        assert!(style.italic);
        assert_eq!(style.color, None);
    }

    /// An uncolored Ink `<Text>` takes its parent's color: under `<Text
    /// dimColor>` every part of the hint, shortcut and action alike, is
    /// `theme.inactive`.
    #[test]
    fn keyboard_shortcut_hint_inherits_parent_text_color() {
        let canvas = element! {
            ContextProvider(value: Context::owned(KeyboardShortcutHintStyleContext {
                color: Some(Color::Rgb { r: 153, g: 153, b: 153 }),
                ..Default::default()
            })) {
                KeyboardShortcutHint(
                    shortcut: "esc".to_string(),
                    action: "return".to_string(),
                    parens: true,
                )
            }
        }
        .render(Some(40));
        assert_eq!(canvas.to_string().trim_end(), "(esc to return)");
        for x in [0, 1, "(esc".len(), "(esc to return".len()] {
            let style = canvas.resolved_text_style(x, 0).expect("hint style");
            assert_eq!(
                style.color,
                Some(Color::Rgb {
                    r: 153,
                    g: 153,
                    b: 153
                }),
                "x={x}"
            );
            assert_ne!(style.weight, Weight::Light, "x={x}");
        }
    }

    #[test]
    fn keyboard_shortcut_hint_supports_parentheses() {
        let canvas = element! {
            KeyboardShortcutHint(
                shortcut: "Esc".to_string(),
                action: "cancel".to_string(),
                parens: true,
            )
        }
        .render(Some(40));

        assert_eq!(canvas.to_string().trim_end(), "(Esc to cancel)");
    }
}
