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
                    let heading = diagnostics_display_file_heading(&file.uri, &cwd);
                    element! {
                        View(flex_direction: FlexDirection::Column) {
                            MessageResponse(content: heading, color: Some(theme.inactive))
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

    let summary = diagnostics_display_summary(&props.files);
    element! {
        MessageResponse(
            content: format!("{} {}", summary, ctrl_o_to_expand.unwrap_or_default()),
            color: Some(theme.inactive),
        )
    }
    .into_any()
}

/// Maps to: CC `DiagnosticsDisplay.tsx` normal-mode summary branch.
pub fn diagnostics_display_summary(files: &[DiagnosticFile]) -> String {
    crate::services::diagnostic_tracking::format_diagnostics_display_summary(files)
}

/// Maps to: CC `DiagnosticsDisplay.tsx` verbose file header formatting.
pub fn diagnostics_display_file_heading(uri: &str, cwd: &Path) -> String {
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
    format!("{relative_path} {uri_label}:")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::lsp::types::{Diagnostic, DiagnosticPosition, DiagnosticRange};
    use std::path::PathBuf;

    fn diagnostic(message: &str) -> Diagnostic {
        Diagnostic {
            message: message.to_string(),
            severity: "Error".to_string(),
            range: DiagnosticRange {
                start: DiagnosticPosition {
                    line: 4,
                    character: 2,
                },
                end: DiagnosticPosition {
                    line: 4,
                    character: 5,
                },
            },
            source: Some("rust".to_string()),
            code: Some("E0425".to_string()),
        }
    }

    #[test]
    fn diagnostics_display_summary_matches_official_pluralization() {
        let files = vec![
            DiagnosticFile {
                uri: "file:///repo/src/main.rs".to_string(),
                diagnostics: vec![diagnostic("a"), diagnostic("b")],
            },
            DiagnosticFile {
                uri: "file:///repo/src/lib.rs".to_string(),
                diagnostics: vec![diagnostic("c")],
            },
        ];

        assert_eq!(
            diagnostics_display_summary(&files),
            "Found 3 new diagnostic issues in 2 files"
        );
    }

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
