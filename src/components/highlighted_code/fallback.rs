//! Maps to: CC `components/HighlightedCode/Fallback.tsx`.
//!
//! What `HighlightedCode` mounts when ColorFile does not render: the code
//! with its leading tabs as spaces, in one wrapping text, coloured through
//! cli-highlight unless the setting turned highlighting off.

use iocraft::prelude::*;

/// CC colours the fallback through cli-highlight when only
/// `CLAUDE_CODE_SYNTAX_HIGHLIGHT` turned ColorFile off (`:56-63`). The
/// `utils::cli_highlight` seam is syntect's Monokai, which writes the theme's
/// default foreground on every token where highlight.js leaves plain text
/// unstyled: a dimmed fallback would not dim and a light terminal would get
/// near-white text. Held off until the highlighter question (UI-005, UI-124)
/// is settled; the branch and its call stay as CC writes them.
const COLOUR_THROUGH_CLI_HIGHLIGHT: bool = false;

#[derive(Default, Props)]
pub struct HighlightedCodeFallbackProps {
    pub code: String,
    pub file_path: String,
    pub dim: bool,
    pub skip_coloring: bool,
}

/// Maps to: CC `utils/file.ts:137-142` `convertLeadingTabsToSpaces`, used by
/// the fallback and the display patches. Its `/^\t+/gm` starts a line after
/// each of JS's four line terminators.
pub fn convert_leading_tabs_to_spaces(content: &str) -> String {
    if !content.contains('\t') {
        return content.to_string();
    }
    content
        .split_inclusive(['\n', '\r', '\u{2028}', '\u{2029}'])
        .map(|line| {
            let leading_tabs = line.chars().take_while(|ch| *ch == '\t').count();
            format!("{}{}", "  ".repeat(leading_tabs), &line[leading_tabs..])
        })
        .collect::<String>()
}

/// Maps to: CC `HighlightedCodeFallback` render branch.
pub fn highlighted_code_fallback_text(code: &str) -> String {
    convert_leading_tabs_to_spaces(code)
}

/// Maps to: CC `HighlightedCode/Fallback.tsx:66-99` `Highlighted`: cli-highlight
/// in the file's language, or markdown when it has none or it is not
/// supported. Without CC's `cachedHighlight` LRU and `useMemo` (`:16-40`,
/// `:74-97`) it reruns per render, and its "Unknown language" retry has no
/// counterpart: the seam checks support first and never throws.
fn highlighted(code_with_spaces: &str, file_path: &str) -> String {
    let Some(hl) = crate::utils::cli_highlight::get_cli_highlight() else {
        return code_with_spaces.to_string();
    };
    // CC `:56` `extname(filePath).slice(1)`.
    let language = crate::utils::fs_operations::native::extname(std::path::Path::new(file_path))
        .to_string_lossy()
        .get(1..)
        .unwrap_or_default()
        .to_string();
    let mut highlight_lang = "markdown";
    if !language.is_empty() {
        if hl.supports_language(&language) {
            highlight_lang = &language;
        } else {
            crate::utils::debug::log_for_debugging(&format!(
                "Language not supported while highlighting code, falling back to markdown: {language}"
            ));
        }
    }
    hl.highlight(
        code_with_spaces,
        crate::utils::cli_highlight::HighlightOptions {
            language: highlight_lang,
        },
    )
}

/// Maps to: CC `HighlightedCodeFallback` (`:42-64`): one default-wrapping
/// `<Text dimColor={dim}>` around `<Ansi>` — the inactive colour for spans
/// without their own, not SGR dim — holding the code as it is when colouring
/// is skipped, else highlighted.
#[component]
pub fn HighlightedCodeFallback(
    props: &HighlightedCodeFallbackProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<crate::utils::theme::Theme>();
    let code_with_spaces = highlighted_code_fallback_text(&props.code);
    let content = if props.skip_coloring || !COLOUR_THROUGH_CLI_HIGHLIGHT {
        code_with_spaces
    } else {
        highlighted(&code_with_spaces, &props.file_path)
    };
    element! {
        Ansi(
            content: content,
            color: props.dim.then_some(theme.inactive),
            wrap: TextWrap::Wrap,
        )
    }
}
