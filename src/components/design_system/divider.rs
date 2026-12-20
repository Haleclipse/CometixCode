//! Maps to: CC components/design-system/Divider.tsx
//! CC Divider (line 66-97):
//!   - Takes optional width (defaults to terminal width), color, char, padding,
//!     and title.
//!   - effectiveWidth = max(0, (width ?? terminalWidth) - padding)
//!   - Renders: <Text color={color} dimColor={!color}>{char.repeat(effectiveWidth)}</Text>
//!   - `Text` is ThemedText: `dimColor` is the theme's `inactive` foreground,
//!     not SGR dim; the title's nested `<Text dimColor><Ansi>` is `inactive`
//!     whatever the outer color.

use crate::utils::theme::Theme;
use iocraft::prelude::*;
use regex::Regex;
use std::sync::LazyLock;
use unicode_width::UnicodeWidthStr;

static ANSI_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07]*(?:\x07|\x1b\\)").expect("valid ANSI regex")
});

fn visible_width(text: &str) -> usize {
    let stripped = ANSI_PATTERN.replace_all(text, "");
    UnicodeWidthStr::width(stripped.as_ref())
}

#[derive(Default, Props)]
pub struct DividerProps {
    pub color: Option<Color>,
    pub width: Option<u32>,
    /// Maps to CC's `char` prop.
    pub character: Option<String>,
    pub padding: u32,
    pub title: Option<String>,
}

#[component]
pub fn Divider(props: &DividerProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let (term_width, _) = hooks.use_terminal_size();
    let inactive = hooks
        .try_use_context::<Theme>()
        .map(|theme| theme.inactive)
        .unwrap_or_else(|| crate::utils::theme::current().inactive);
    // CC `color={color} dimColor={!color}`.
    let color = props.color.or(Some(inactive));
    let character = props.character.as_deref().unwrap_or("─");
    let effective_width = props
        .width
        .unwrap_or(term_width as u32)
        .saturating_sub(props.padding) as usize;

    let rendered: AnyElement<'static> = if let Some(title) = props.title.as_deref() {
        let title_width = visible_width(title) + 2;
        let side_width = effective_width.saturating_sub(title_width);
        let left_width = side_width / 2;
        let right_width = side_width - left_width;
        element! {
            View(flex_direction: FlexDirection::Row, flex_shrink: 0.0f32) {
                Text(content: format!("{} ", character.repeat(left_width)), color: color, wrap: TextWrap::NoWrap)
                // CC nests Ansi inside a `<Text dimColor>`: its uncolored
                // spans inherit `inactive`, and an explicit ANSI bold span
                // stays bold (no direct `Ansi dimColor`).
                Ansi(content: title.to_string(), color: Some(inactive), wrap: TextWrap::NoWrap)
                Text(content: format!(" {}", character.repeat(right_width)), color: color, wrap: TextWrap::NoWrap)
            }
        }
        .into_any()
    } else {
        element! {
            Text(content: character.repeat(effective_width), color: color, wrap: TextWrap::NoWrap)
        }
        .into_any()
    };

    rendered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn divider_inactive_title_keeps_ansi_bold_like_official() {
        let canvas = element! {
            Divider(width: 8u32, title: "\u{1b}[1m10\u{1b}[22m".to_string())
        }
        .render(Some(20));

        assert_eq!(canvas.get_text(0, 0, 8, 1), "── 10 ──");
        let count = canvas.resolved_text_style(3, 0).expect("count style");
        assert_eq!(count.weight, Weight::Bold);
        assert_eq!(count.color, Some(crate::utils::theme::current().inactive));
        assert!(!count.is_dim());
    }
}
