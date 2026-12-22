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

/// Width-only box measurement: the iocraft form of Ink's `measureElement`
/// (`ink/measure-element.ts`, MODULE_MAP row `ink/measure-element.ts`). Local
/// rather than the fork's `use_component_rect`, which compares the whole rect
/// and so would wake on every scroll step.
trait UseComponentWidth {
    fn use_component_width(&mut self, enabled: bool) -> Option<usize>;
}

impl UseComponentWidth for Hooks<'_, '_> {
    fn use_component_width(&mut self, enabled: bool) -> Option<usize> {
        let hook = self.use_hook(WidthOnlyHook::new);
        hook.enabled = enabled;
        hook.width
    }
}

struct WidthOnlyHook {
    width: Option<usize>,
    enabled: bool,
    is_changed: bool,
    waker: Option<std::task::Waker>,
}

impl WidthOnlyHook {
    fn new() -> Self {
        Self {
            width: None,
            enabled: false,
            is_changed: false,
            waker: None,
        }
    }
}

impl Hook for WidthOnlyHook {
    fn poll_change(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<()> {
        // Keep the waker armed on the Ready path too: the change is detected
        // in the draw phase where no Context exists (as `use_component_rect`
        // does).
        self.waker = Some(cx.waker().clone());
        if self.is_changed {
            self.is_changed = false;
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    }

    fn pre_component_draw(&mut self, drawer: &mut ComponentDrawer) {
        if !self.enabled {
            return;
        }
        let width = usize::from(drawer.size().width);
        if self.width != Some(width) {
            self.width = Some(width);
            self.is_changed = true;
            if let Some(waker) = self.waker.take() {
                waker.wake();
            }
        }
    }
}

/// Maps to: CC `components/HighlightedCode.tsx#HighlightedCode` —
/// Ink `<Ansi>{line}</Ansi>` over ColorFile output; Cometix projects the
/// equivalent syntect segments onto one segmented `Text` per line (same as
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
    // CC `:35,52-59`: with no `width` prop the component measures its own box
    // after mount (`measureElement(ref.current)`) and renders at
    // `elementWidth - 2`; the effect depends on `[width]` only, so the
    // measurement runs once. The local width-only hook is that measure: it
    // reports the previous frame's box width and wakes only when the width
    // changes (not when the box scrolls), as Ink's `measureElement` does; the
    // fork's `use_component_rect` also tracks the position and would re-render
    // on every scroll step.
    let requested_width = props.width.filter(|width| *width > 0);
    let mut measured_once = hooks.use_state(|| false);
    let measure_enabled = requested_width.is_none() && !measured_once.get();
    let drawn_width = hooks.use_component_width(measure_enabled);
    let mut measured_width = hooks.use_state(|| requested_width.unwrap_or(DEFAULT_WIDTH));
    if measure_enabled {
        if let Some(element_width) = drawn_width {
            if element_width > 0 {
                measured_width.set(element_width.saturating_sub(2));
                measured_once.set(true);
            }
        }
    }
    let syntax_theme = props
        .syntax_theme
        .unwrap_or_else(|| SyntaxHighlightTheme::from_theme(*theme));
    // CC `:41-66`: `colorFile.render(theme, measuredWidth, dim)`, once per
    // input; no ColorFile, no lines.
    let lines = hooks.use_memo(
        || {
            (!syntax_highlighting_disabled).then(|| {
                highlighted_code_render_lines(
                    &props.code,
                    &props.file_path,
                    Some(measured_width.get()),
                    props.dim,
                    syntax_highlighting_disabled,
                    syntax_theme,
                    theme_name,
                )
            })
        },
        (
            &props.code,
            &props.file_path,
            syntax_highlighting_disabled,
            measured_width.get(),
            props.dim,
            syntax_theme,
            theme_name,
        ),
    );
    // CC `:94-101`: no ColorFile mounts `HighlightedCodeFallback`, which
    // skips colouring only when the setting turned highlighting off — under
    // the env var alone it still colours through cli-highlight.
    let Some(lines) = lines else {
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
    };
    // CC dims through `colorFile.render(theme, width, dim)`
    // (`HighlightedCode.tsx:65`); the rows carry it.
    let inactive = theme.inactive;

    element! {
        View(flex_direction: FlexDirection::Column) {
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
                    // One text per line, as CC's `<Ansi>`: a tab in the code
                    // reaches the next tab stop of the screen and pushes the
                    // rest of the line along.
                    let segments = line.segments.into_iter().map(|segment| {
                        let mut styled = StyledSegment::new(segment.text);
                        styled.styles.color = if segment.dim_color {
                            Some(inactive)
                        } else {
                            segment.foreground
                        };
                        styled.styles.dim = Some(line_dim || segment.dim);
                        styled
                    }).collect::<Vec<_>>();
                    element! {
                        Text(segments: Some(segments), wrap: TextWrap::NoWrap)
                    }
                    .into_any()
                }
            }).collect::<Vec<_>>())
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CC draws a line as one text and `ink/output.ts:663-676` takes a tab to
    /// the screen's next multiple of eight, so what follows the tab, however
    /// it is coloured, starts there. The gutter here is narrower than that.
    #[test]
    fn code_after_a_tab_starts_at_the_next_tab_stop_like_official() {
        let _guard = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        let _highlight = crate::utils::test_env::EnvVarGuard::unset("CLAUDE_CODE_SYNTAX_HIGHLIGHT");
        let canvas = element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                HighlightedCode(
                    code: "\tlet x = 1;\nx\t= \"y\";".to_string(),
                    file_path: "a.rs".to_string(),
                    width: Some(40usize),
                )
            }
        }
        .render(Some(60));
        let text = canvas.to_string();
        let columns = text
            .lines()
            .zip(["let x = 1;", "= \"y\";"])
            .map(|(line, code)| line.find(code))
            .collect::<Vec<_>>();
        assert_eq!(columns, [Some(8), Some(8)], "canvas=\n{text}");
    }
}
