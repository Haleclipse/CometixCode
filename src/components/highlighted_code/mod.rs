//! Maps to: CC `components/HighlightedCode.tsx`.
//!
//! Official `HighlightedCode` attempts native `ColorFile` highlighting and
//! falls back to `HighlightedCode/Fallback.tsx` when disabled/unavailable.
//! ColorFile returns ANSI / styled lines; Ink renders them via `<Ansi>`.
//! Cometix's `ColorFile` returns `ToolRenderLine` segments with syntect
//! foregrounds — same projection as `StructuredDiff`.

pub mod fallback;

use crate::components::highlighted_code::fallback::highlighted_code_fallback_text;
use crate::components::messages::user_tool_result_message::utils::{
    ToolRenderLine, ToolRenderSegment, ToolRenderTone,
};
use crate::components::structured_diff::{ColorFile, color_diff::SyntaxHighlightTheme};
use crate::utils::theme::ThemeName;
use iocraft::prelude::*;

const DEFAULT_WIDTH: usize = 80;

#[derive(Default, Props)]
pub struct HighlightedCodeProps {
    pub code: String,
    pub file_path: String,
    pub width: Option<usize>,
    pub dim: bool,
    /// Mirrors `settings.syntaxHighlightingDisabled ?? false`.
    pub syntax_highlighting_disabled: bool,
    pub syntax_theme: Option<SyntaxHighlightTheme>,
}

/// Maps to: CC `HighlightedCode` `colorFile.render(...)` / fallback selection.
/// Returns styled lines (gutter + syntax segments) for iocraft projection.
pub fn highlighted_code_render_lines(
    code: &str,
    file_path: &str,
    width: Option<usize>,
    dim: bool,
    syntax_highlighting_disabled: bool,
    syntax_theme: SyntaxHighlightTheme,
    theme_name: ThemeName,
) -> Vec<ToolRenderLine> {
    if syntax_highlighting_disabled {
        return fallback_render_lines(code, dim);
    }

    let rendered = ColorFile::new(code.to_string(), file_path.to_string()).render(
        syntax_theme,
        theme_name,
        width.unwrap_or(DEFAULT_WIDTH).max(1),
        dim,
    );
    if rendered.is_empty() {
        return fallback_render_lines(code, dim);
    }
    rendered
}

/// Plain-text lines for tests / string consumers (colors stripped).
pub fn highlighted_code_lines(
    code: &str,
    file_path: &str,
    width: Option<usize>,
    dim: bool,
    syntax_highlighting_disabled: bool,
    syntax_theme: SyntaxHighlightTheme,
    theme_name: ThemeName,
) -> Vec<String> {
    highlighted_code_render_lines(
        code,
        file_path,
        width,
        dim,
        syntax_highlighting_disabled,
        syntax_theme,
        theme_name,
    )
    .iter()
    .map(tool_render_line_text)
    .collect()
}

/// Line form of the fallback for `highlighted_code_lines`' string consumers
/// and an empty ColorFile render; the component mounts
/// `HighlightedCodeFallback` itself. Dims as `<Text dimColor={dim}>` does
/// (`HighlightedCode/Fallback.tsx:50-62`): the inactive colour, not SGR dim.
fn fallback_render_lines(code: &str, dim: bool) -> Vec<ToolRenderLine> {
    highlighted_code_fallback_text(code)
        .lines()
        .map(|line| {
            ToolRenderLine::new(line.to_string(), ToolRenderTone::Normal).with_segments(vec![
                ToolRenderSegment::new(line.to_string()).with_dim_color(dim),
            ])
        })
        .collect()
}

fn tool_render_line_text(line: &ToolRenderLine) -> String {
    if line.segments.is_empty() {
        line.text.clone()
    } else {
        line.segments
            .iter()
            .map(|segment| segment.text.as_str())
            .collect::<String>()
    }
}

/// Maps to: CC `components/HighlightedCode.tsx#HighlightedCode` —
/// Ink `<Ansi>{line}</Ansi>` over ColorFile output; Cometix projects the
/// equivalent syntect segments onto colored `Text` nodes (same as
/// `StructuredDiff`).
#[component]
pub fn HighlightedCode(
    props: &HighlightedCodeProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    // CC `HighlightedCode.tsx` `const [theme] = useTheme()` → `render(theme, …)`.
    let (theme_name, _) = crate::components::design_system::theme_provider::use_theme(&hooks);
    // CC `:37-52`: the component reads `settings.syntaxHighlightingDisabled`
    // itself, and `expectColorFile()` is null under a falsy
    // `CLAUDE_CODE_SYNTAX_HIGHLIGHT`; either mounts the fallback.
    let settings_disabled =
        crate::state::app_state::use_app_state_maybe_outside_of_provider(&mut hooks, |state| {
            state.settings.syntax_highlighting_disabled.unwrap_or(false)
        })
        .unwrap_or(false);
    let syntax_highlighting_disabled = props.syntax_highlighting_disabled
        || settings_disabled
        || crate::components::structured_diff::color_diff::syntax_highlighting_disabled_by_env()
            .is_some();
    // CC `:94-101`: no ColorFile mounts `HighlightedCodeFallback`, which
    // skips colouring only when the setting turned highlighting off — under
    // the env var alone it still colours through cli-highlight.
    if syntax_highlighting_disabled {
        return element! {
            View {
                fallback::HighlightedCodeFallback(
                    code: props.code.clone(),
                    file_path: props.file_path.clone(),
                    dim: props.dim,
                    skip_coloring: props.syntax_highlighting_disabled || settings_disabled,
                )
            }
        }
        .into_any();
    }
    let syntax_theme = props
        .syntax_theme
        .unwrap_or_else(|| SyntaxHighlightTheme::from_theme(*theme));
    let lines = highlighted_code_render_lines(
        &props.code,
        &props.file_path,
        props.width,
        props.dim,
        syntax_highlighting_disabled,
        syntax_theme,
        theme_name,
    );
    // CC dims through `colorFile.render(theme, width, dim)`
    // (`HighlightedCode.tsx:65`); the rows carry it.
    let inactive = theme.inactive;

    element! {
        View(flex_direction: FlexDirection::Column, width: 100pct) {
            #(lines.into_iter().map(|line| {
                let line_dim = line.dim;
                if line.segments.is_empty() {
                    element! {
                        Text(
                            content: line.text,
                            dim: line_dim,
                            wrap: TextWrap::NoWrap,
                        )
                    }
                    .into_any()
                } else {
                    element! {
                        View(flex_direction: FlexDirection::Row) {
                            #(line.segments.into_iter().map(|segment| {
                                element! {
                                    Text(
                                        content: segment.text,
                                        color: if segment.dim_color {
                                            Some(inactive)
                                        } else {
                                            segment.foreground
                                        },
                                        dim: line_dim || segment.dim,
                                        wrap: TextWrap::NoWrap,
                                    )
                                }
                            }))
                        }
                    }
                    .into_any()
                }
            }).collect::<Vec<_>>())
        }
    }
    .into_any()
}
