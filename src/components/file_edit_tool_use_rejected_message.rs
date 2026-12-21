//! Maps to: CC `components/FileEditToolUseRejectedMessage.tsx`.
//!
//! Renders rejected file write/update tool uses. Official branches are:
//! condensed text-only, new-file content preview, update diff preview, and
//! text-only fallback when no patch is available.

use crate::components::highlighted_code::HighlightedCode;
use crate::components::message_response::MessageResponse;
use crate::components::structured_diff_list::StructuredDiffList;
use crate::types::message::StructuredDiffHunk;
use iocraft::prelude::*;
use std::path::Path;

const MAX_LINES_TO_RENDER: usize = 10;

#[derive(Default, Props)]
pub struct FileEditToolUseRejectedMessageProps {
    pub file_path: String,
    /// Official `operation: 'write' | 'update'`.
    pub operation: String,
    pub patch: Option<Vec<StructuredDiffHunk>>,
    pub first_line: Option<String>,
    pub file_content: Option<String>,
    pub content: Option<String>,
    pub style: Option<String>,
    pub verbose: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileEditRejectedContentPreview {
    pub truncated_content: String,
    pub hidden_lines: usize,
}

/// Maps to: CC `FileEditToolUseRejectedMessage`
/// `relative(getCwd(), file_path)`.
pub fn file_edit_rejected_display_path(file_path: &str, verbose: bool) -> String {
    if verbose {
        return file_path.to_string();
    }
    // CC `:41` `relative(getCwd(), file_path)`: Node's `path.relative` from
    // the current cwd.
    crate::utils::path::node_path_relative(&crate::utils::cwd::get_cwd(), Path::new(file_path))
}

/// Maps to: CC new-file preview truncation branch.
pub fn file_edit_rejected_content_preview(
    content: &str,
    verbose: bool,
) -> FileEditRejectedContentPreview {
    let lines = content.split('\n').collect::<Vec<_>>();
    let hidden_lines = lines.len().saturating_sub(MAX_LINES_TO_RENDER);
    let truncated_content = if verbose {
        content.to_string()
    } else {
        lines
            .iter()
            .take(MAX_LINES_TO_RENDER)
            .copied()
            .collect::<Vec<_>>()
            .join("\n")
    };
    FileEditRejectedContentPreview {
        truncated_content: if truncated_content.is_empty() {
            "(No content)".to_string()
        } else {
            truncated_content
        },
        hidden_lines: if verbose { 0 } else { hidden_lines },
    }
}

fn is_condensed(style: Option<&str>) -> bool {
    style == Some("condensed")
}

/// Maps to: CC `:37-44` — a row of `<Text color="subtle">User rejected
/// {operation} to </Text>` and the path in `<Text bold color="subtle">`.
/// Both shrink in CC, so a long path folds the prefix too; here only the
/// path shrinks and wraps (PORTING `Ink row box holding wrapping text`).
fn rejected_heading(
    file_path: &str,
    operation: &str,
    verbose: bool,
    theme: crate::utils::theme::Theme,
) -> AnyElement<'static> {
    element! {
        View(flex_direction: FlexDirection::Row) {
            View(flex_shrink: 0.0) {
                Text(
                    content: format!("User rejected {operation} to "),
                    color: theme.subtle,
                    wrap: TextWrap::NoWrap,
                )
            }
            Text(
                content: file_edit_rejected_display_path(file_path, verbose),
                color: theme.subtle,
                weight: Weight::Bold,
                wrap: TextWrap::Wrap,
            )
        }
    }
    .into_any()
}

/// Maps to: CC `components/FileEditToolUseRejectedMessage.tsx#FileEditToolUseRejectedMessage`.
#[component]
pub fn FileEditToolUseRejectedMessage(
    props: &FileEditToolUseRejectedMessageProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let (columns, _) = hooks.use_terminal_size();
    let width = columns.saturating_sub(12).max(1) as usize;
    let heading = rejected_heading(&props.file_path, &props.operation, props.verbose, *theme);

    if is_condensed(props.style.as_deref()) && !props.verbose {
        return element! {
            MessageResponse {
                #(Some(heading))
            }
        };
    }

    if props.operation == "write" {
        if let Some(content) = props.content.as_ref() {
            let preview = file_edit_rejected_content_preview(content, props.verbose);
            return element! {
                MessageResponse {
                    View(flex_direction: FlexDirection::Column) {
                        #(Some(heading))
                        HighlightedCode(
                            code: preview.truncated_content,
                            file_path: props.file_path.clone(),
                            width: Some(width),
                            dim: true,
                        )
                        // CC `:70-72`: `<Text dimColor>`, default `wrap`.
                        #(if preview.hidden_lines > 0 {
                            Some(element! {
                                Text(
                                    content: format!("… +{} lines", preview.hidden_lines),
                                    color: theme.inactive,
                                    wrap: TextWrap::Wrap,
                                )
                            })
                        } else {
                            None
                        })
                    }
                }
            };
        }
    }

    let patch = props.patch.clone().unwrap_or_default();
    if patch.is_empty() {
        return element! {
            MessageResponse {
                #(Some(heading))
            }
        };
    }

    element! {
        MessageResponse {
            View(flex_direction: FlexDirection::Column) {
                #(Some(heading))
                StructuredDiffList(
                    hunks: patch,
                    dim: true,
                    width: width,
                    file_path: props.file_path.clone(),
                    first_line: props.first_line.clone(),
                    file_content: props.file_content.clone(),
                )
            }
        }
    }
}
