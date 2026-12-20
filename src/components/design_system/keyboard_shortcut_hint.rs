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
    /// parent, as Dialog's footer (`Dialog.tsx:87-88`), `CtrlOToExpand`, the
    /// Agent rows and the other `<Text dimColor>` footers set it. `dim` is for
    /// a parent that really is SGR dim (`chalk.dim`).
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

/// Maps to: CC `KeyboardShortcutHint.tsx:38-58` as the segments of its
/// `<Text>`, for a call site that nests the hint inside its own `<Text>` so
/// the hint wraps with the surrounding text (PORTING `Explicit structured Ink
/// text-flow carrier`). Uncolored segments take the outer `Text`'s color, as
/// the nested Ink `<Text>` inherits it.
pub fn keyboard_shortcut_hint_segments(
    shortcut: &str,
    action: &str,
    parens: bool,
    bold: bool,
) -> Vec<StyledSegment> {
    let mut shortcut = StyledSegment::new(shortcut);
    shortcut.styles.bold = bold.then_some(true);
    let mut segments = Vec::with_capacity(4);
    if parens {
        segments.push(StyledSegment::new("("));
    }
    segments.push(shortcut);
    segments.push(StyledSegment::new(format!(" to {action}")));
    if parens {
        segments.push(StyledSegment::new(")"));
    }
    segments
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
}
