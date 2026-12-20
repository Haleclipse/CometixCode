//! Diagnostics attachment display.
//!
//! Maps to: CC `components/DiagnosticsDisplay.tsx`.

use crate::components::ctrl_o_to_expand::use_ctrl_o_to_expand;
use crate::components::message_response::MessageResponse;
use crate::services::lsp::types::DiagnosticFile;
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use std::path::Path;

#[derive(Default, Props)]
pub struct DiagnosticsDisplayProps {
    pub files: Vec<DiagnosticFile>,
    pub verbose: bool,
}

#[component]
pub fn DiagnosticsDisplay(
    props: &DiagnosticsDisplayProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    // The summary's `<CtrlOToExpand />` (CC `:84-86`), read before any return;
    // it joins the summary's one `<Text>` so it wraps with it.
    let ctrl_o_to_expand = use_ctrl_o_to_expand(&mut hooks);
    if props.files.is_empty() {
        return element! { Fragment }.into_any();
    }

    if props.verbose {
        let cwd = crate::utils::cwd::get_cwd();
        return element! {
            View(flex_direction: FlexDirection::Column) {
                #(props.files.iter().map(|file| {
                    let (relative_path, uri_label) =
                        diagnostics_display_file_heading_parts(&file.uri, &cwd);
                    element! {
                        View(flex_direction: FlexDirection::Column) {
                            // CC `:38-57`: one dim wrapping `<Text>` with the
                            // path bold.
                            MessageResponse {
                                MixedText(
                                    wrap: TextWrap::Wrap,
                                    contents: vec![
                                        MixedTextContent::new(relative_path)
                                            .color(theme.inactive)
                                            .weight(Weight::Bold),
                                        MixedTextContent::new(format!(" {uri_label}:"))
                                            .color(theme.inactive),
                                    ],
                                )
                            }
                            #(file.diagnostics.iter().map(|diagnostic| {
                                element! {
                                    MessageResponse(
                                        content: format!("  {}", crate::services::diagnostic_tracking::format_single_diagnostic(diagnostic)),
                                        color: Some(theme.inactive),
                                    )
                                }
                            }))
                        }
                    }
                }))
            }
        }
        .into_any();
    }

    // CC `:25-30`, `:80-88`: one dim wrapping `<Text>` with the issue count
    // bold.
    let total_issues = props
        .files
        .iter()
        .map(|file| file.diagnostics.len())
        .sum::<usize>();
    let file_count = props.files.len();
    let issue_word = if total_issues == 1 { "issue" } else { "issues" };
    let file_word = if file_count == 1 { "file" } else { "files" };
    element! {
        MessageResponse {
            MixedText(
                wrap: TextWrap::Wrap,
                contents: vec![
                    MixedTextContent::new("Found ").color(theme.inactive),
                    MixedTextContent::new(total_issues.to_string())
                        .color(theme.inactive)
                        .weight(Weight::Bold),
                    MixedTextContent::new(format!(
                        " new diagnostic {issue_word} in {file_count} {file_word} {}",
                        ctrl_o_to_expand.unwrap_or_default()
                    ))
                    .color(theme.inactive),
                ],
            )
        }
    }
    .into_any()
}

/// Maps to: CC `DiagnosticsDisplay.tsx` verbose file header formatting.
pub fn diagnostics_display_file_heading(uri: &str, cwd: &Path) -> String {
    let (relative_path, uri_label) = diagnostics_display_file_heading_parts(uri, cwd);
    format!("{relative_path} {uri_label}:")
}

/// The heading's two parts — the path CC sets bold and the URI-kind label
/// (`DiagnosticsDisplay.tsx:40-54`).
fn diagnostics_display_file_heading_parts(uri: &str, cwd: &Path) -> (String, String) {
    // CC `DiagnosticsDisplay.tsx:41-46`: string `.replace` swaps the first
    // occurrence only, then Node `relative(getCwd(), …)`.
    let display_path = uri
        .replacen("file://", "", 1)
        .replacen("_claude_fs_right:", "", 1);
    let relative_path = crate::utils::path::node_path_relative(cwd, Path::new(&display_path));
    let uri_label = if uri.starts_with("file://") {
        "(file://)".to_string()
    } else if uri.starts_with("_claude_fs_right:") {
        "(claude_fs_right)".to_string()
    } else {
        format!("({})", uri.split(':').next().unwrap_or(uri))
    };
    (relative_path, uri_label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn diagnostics_display_file_heading_matches_official_uri_labels() {
        let cwd = PathBuf::from("/repo");
        assert_eq!(
            diagnostics_display_file_heading("file:///repo/src/main.rs", &cwd),
            "src/main.rs (file://):"
        );
        assert_eq!(
            diagnostics_display_file_heading("_claude_fs_right:/repo/src/main.rs", &cwd),
            "src/main.rs (claude_fs_right):"
        );
        // Node `relative` resolves a relative operand against the process cwd.
        assert_eq!(
            diagnostics_display_file_heading("untitled:buffer", &std::env::current_dir().unwrap()),
            "untitled:buffer (untitled):"
        );
    }

    #[test]
    fn diagnostics_display_file_heading_uses_node_relative() {
        let cwd = PathBuf::from("/repo");
        assert_eq!(
            diagnostics_display_file_heading("file:///other/x.rs", &cwd),
            "../other/x.rs (file://):"
        );
        assert_eq!(
            diagnostics_display_file_heading("file:///repo", &cwd),
            " (file://):"
        );
    }
}
