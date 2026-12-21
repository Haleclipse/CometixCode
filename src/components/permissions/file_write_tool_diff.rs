//! Maps to: CC
//! `components/permissions/FileWritePermissionRequest/FileWriteToolDiff.tsx`.
//!
//! Renders syntax-highlighted new-file content or the retained
//! `StructuredDiff` generated for an overwrite, inside the official dashed
//! horizontal frame.

use crate::components::highlighted_code::HighlightedCode;
use crate::components::structured_diff_list::StructuredDiffList;
use iocraft::prelude::*;
use similar::{ChangeTag, TextDiff};

#[derive(Default, Props)]
pub struct FileWriteToolDiffProps {
    pub file_path: String,
    pub content: String,
    pub file_exists: bool,
    pub old_content: String,
}

/// Maps to: CC `FileWriteToolDiff` render branch.
#[component]
pub fn FileWriteToolDiff(
    props: &FileWriteToolDiffProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<crate::utils::theme::Theme>();
    let (columns, _) = hooks.use_terminal_size();
    let width = (columns as usize).saturating_sub(2).max(1);
    let syntax_highlighting_disabled =
        crate::state::app_state::use_app_state(&mut hooks, |state| {
            state.settings.syntax_highlighting_disabled.unwrap_or(false)
        });
    let body: AnyElement<'static> = if props.file_exists {
        element! {
            StructuredDiffList(
                hunks: crate::utils::diff::structured_diff_hunks(&props.old_content, &props.content, 3),
                dim: false,
                width: width,
                file_path: props.file_path.clone(),
                first_line: props.content.lines().next().map(str::to_string),
                file_content: Some(props.old_content.clone()),
                skip_highlighting: syntax_highlighting_disabled,
            )
        }
        .into_any()
    } else {
        element! {
            HighlightedCode(
                code: if props.content.is_empty() { "(No content)".to_string() } else { props.content.clone() },
                file_path: props.file_path.clone(),
                width: Some(width),
                syntax_highlighting_disabled: syntax_highlighting_disabled,
            )
        }
        .into_any()
    };
    element! {
        View(flex_direction: FlexDirection::Column) {
            // CC `FileWriteToolDiff.tsx:46-53`.
            View(
                border_color: theme.subtle,
                border_style: BorderStyle::Dashed,
                border_left: false,
                border_right: false,
                padding_left: 1u32,
                padding_right: 1u32,
                flex_direction: FlexDirection::Column,
            ) {
                #(body)
            }
        }
    }
}

/// Maps to: CC `FileWriteToolDiff` `hunks ? <StructuredDiff/> : <HighlightedCode/>`.
pub fn file_write_tool_diff_text(
    _file_path: &str,
    content: &str,
    file_exists: bool,
    old_content: &str,
) -> String {
    if !file_exists {
        return if content.is_empty() {
            "(No content)".to_string()
        } else {
            content.to_string()
        };
    }

    let diff = TextDiff::from_lines(old_content, content);
    let mut lines = Vec::new();
    for change in diff.iter_all_changes() {
        let prefix = match change.tag() {
            ChangeTag::Delete => '-',
            ChangeTag::Insert => '+',
            ChangeTag::Equal => ' ',
        };
        let value = change.value().trim_end_matches('\n');
        if value.is_empty() && change.value().contains('\n') {
            lines.push(prefix.to_string());
        } else {
            lines.push(format!("{prefix}{value}"));
        }
    }

    if lines.is_empty() {
        "(No changes)".to_string()
    } else {
        lines.join("\n")
    }
}
