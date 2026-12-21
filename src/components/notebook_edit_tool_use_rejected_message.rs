//! Maps to: CC `components/NotebookEditToolUseRejectedMessage.tsx`.

use crate::components::highlighted_code::HighlightedCode;
use crate::components::message_response::MessageResponse;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct NotebookEditToolUseRejectedMessageProps {
    pub notebook_path: String,
    pub cell_id: Option<String>,
    pub new_source: String,
    pub cell_type: Option<String>,
    pub edit_mode: Option<String>,
    pub verbose: bool,
}

/// Maps to: CC `edit_mode === 'delete' ? 'delete' : `${edit_mode} cell in``.
pub fn notebook_rejected_operation(edit_mode: Option<&str>) -> String {
    let edit_mode = edit_mode.unwrap_or("replace");
    if edit_mode == "delete" {
        "delete".to_string()
    } else {
        format!("{edit_mode} cell in")
    }
}

/// Maps to: CC `cell_type === 'markdown' ? 'file.md' : 'file.py'`.
pub fn notebook_rejected_preview_file_path(cell_type: Option<&str>) -> &'static str {
    if cell_type == Some("markdown") {
        "file.md"
    } else {
        "file.py"
    }
}

/// Maps to: CC `relative(getCwd(), notebook_path)` for in-workspace notebooks.
pub fn notebook_rejected_display_path(notebook_path: &str, verbose: bool) -> String {
    if verbose {
        notebook_path.to_string()
    } else {
        crate::components::permissions::file_permission_dialog::file_permission_relative_to_cwd(
            notebook_path,
        )
    }
}

/// Maps to: CC `components/NotebookEditToolUseRejectedMessage.tsx#NotebookEditToolUseRejectedMessage`.
#[component]
pub fn NotebookEditToolUseRejectedMessage(
    props: &NotebookEditToolUseRejectedMessageProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let operation = notebook_rejected_operation(props.edit_mode.as_deref());
    let path = notebook_rejected_display_path(&props.notebook_path, props.verbose);
    // CC `NotebookEditToolUseRejectedMessage.tsx:35` interpolates `{cell_id}`
    // as a JSX hole: an absent id renders as nothing, not the literal
    // "undefined". (The tool-use header at `UI.tsx:51` is a template string,
    // where "@undefined" IS correct — do not unify the two.)
    let cell_id = props.cell_id.as_deref().unwrap_or("");
    let show_preview = props.edit_mode.as_deref().unwrap_or("replace") != "delete";

    // CC `:30-36`: three default-`wrap` Texts in a row. Only the path shrinks
    // (PORTING `Ink row box holding wrapping text`); the prefix and the cell
    // suffix keep their width.
    element! {
        MessageResponse {
            View(flex_direction: FlexDirection::Column) {
                View(flex_direction: FlexDirection::Row) {
                    View(flex_shrink: 0.0f32) {
                        Text(content: format!("User rejected {operation} "), color: theme.subtle)
                    }
                    Text(content: path, color: theme.subtle, weight: Weight::Bold, wrap: TextWrap::Wrap)
                    View(flex_shrink: 0.0f32) {
                        Text(content: format!(" at cell {cell_id}"), color: theme.subtle)
                    }
                }
                #(if show_preview {
                    Some(element! {
                        View(margin_top: 1u32, flex_direction: FlexDirection::Column) {
                            HighlightedCode(
                                code: props.new_source.clone(),
                                file_path: notebook_rejected_preview_file_path(props.cell_type.as_deref()).to_string(),
                                dim: true,
                            )
                        }
                    })
                } else {
                    None
                })
            }
        }
    }
}
