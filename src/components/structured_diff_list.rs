//! Maps to: CC `components/StructuredDiffList.tsx`.
//!
//! Official `StructuredDiffList` maps each hunk to `StructuredDiff` and
//! intersperses dim `...` separators. The retained component preserves those
//! child boundaries and their per-segment styles.

use crate::components::messages::user_tool_result_message::utils::ToolRenderLine;
use crate::components::structured_diff::{self, StructuredDiff, color_diff::SyntaxHighlightTheme};
use crate::types::message::StructuredDiffHunk;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct StructuredDiffListProps {
    pub hunks: Vec<StructuredDiffHunk>,
    pub dim: bool,
    pub width: usize,
    pub file_path: String,
    pub first_line: Option<String>,
    pub file_content: Option<String>,
    /// Mirrors `StructuredDiff.skipHighlighting`/settings suppression as an
    /// explicit pure prop; official `StructuredDiffList` itself has no logic.
    pub skip_highlighting: bool,
}

/// Maps to: CC `StructuredDiffList` render mapping.
pub fn structured_diff_list_lines(
    hunks: &[StructuredDiffHunk],
    dim: bool,
    width: usize,
    file_path: &str,
    first_line: Option<&str>,
    file_content: Option<&str>,
    skip_highlighting: bool,
    syntax_theme: SyntaxHighlightTheme,
    theme_name: crate::utils::theme::ThemeName,
) -> Vec<ToolRenderLine> {
    // CC `StructuredDiff.tsx:142-163`: skipped, or a falsy
    // `CLAUDE_CODE_SYNTAX_HIGHLIGHT`, mounts the fallback.
    if skip_highlighting
        || structured_diff::color_diff::syntax_highlighting_disabled_by_env().is_some()
    {
        return structured_diff::render_hunks(hunks, dim, width.max(1));
    }
    // CC `StructuredDiff.tsx:142-153`: color-diff renders whatever the path;
    // an empty one only finds no language.
    structured_diff::render_hunks_with_syntax(
        hunks,
        dim,
        width.max(1),
        structured_diff::SyntaxHighlightOptions {
            file_path: (!file_path.is_empty()).then(|| file_path.to_string()),
            first_line: first_line.map(ToString::to_string),
            theme: syntax_theme,
            theme_name,
            prefix_content: file_content.map(ToString::to_string),
        },
    )
}

/// Maps to: CC `components/StructuredDiffList.tsx#StructuredDiffList`.
#[component]
pub fn StructuredDiffList(
    props: &StructuredDiffListProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let syntax_highlighting_disabled =
        crate::state::app_state::use_app_state(&mut hooks, |state| {
            state.settings.syntax_highlighting_disabled.unwrap_or(false)
        });
    let skip_highlighting = props.skip_highlighting || syntax_highlighting_disabled;
    // CC `<Text dimColor>...</Text>` separator is ThemedText: the `inactive`
    // foreground, not SGR dim.
    let inactive = hooks
        .try_use_context::<crate::utils::theme::Theme>()
        .map(|theme| theme.inactive)
        .unwrap_or_else(|| crate::utils::theme::current().inactive);
    let children = props
        .hunks
        .iter()
        .enumerate()
        .flat_map(|(index, hunk)| {
            let mut children = Vec::<AnyElement<'static>>::new();
            if index > 0 {
                children.push(
                    element! { Text(content: "...".to_string(), color: inactive, wrap: TextWrap::NoWrap) }
                        .into_any(),
                );
            }
            children.push(
                element! {
                    StructuredDiff(
                        patch: hunk.clone(),
                        dim: props.dim,
                        width: props.width,
                        file_path: props.file_path.clone(),
                        first_line: props.first_line.clone(),
                        file_content: props.file_content.clone(),
                        skip_highlighting: skip_highlighting,
                    )
                }
                .into_any(),
            );
            children
        })
        .collect::<Vec<_>>();

    element! {
        View(flex_direction: FlexDirection::Column) { #(children) }
    }
}
