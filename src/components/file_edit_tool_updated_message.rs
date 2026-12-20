//! Maps to: CC `components/FileEditToolUpdatedMessage.tsx`.
//!
//! Official success renderer for FileEdit/MultiEdit results. It summarizes the
//! structured patch and delegates detailed display to `StructuredDiffList`,
//! with a special preview-hint branch for plan files.

use crate::components::message_response::MessageResponse;
use crate::components::structured_diff_list::StructuredDiffList;
use crate::types::message::StructuredDiffHunk;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct FileEditToolUpdatedMessageProps {
    pub file_path: String,
    pub structured_patch: Vec<StructuredDiffHunk>,
    pub first_line: Option<String>,
    pub file_content: Option<String>,
    /// Official `style?: 'condensed'`; any value other than `condensed` is
    /// treated as the regular branch.
    pub style: Option<String>,
    pub verbose: bool,
    pub preview_hint: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileEditUpdatedSummary {
    pub additions: usize,
    pub removals: usize,
    pub text: String,
}

/// Maps to: CC `structuredPatch.reduce(... startsWith('+/-'))` and summary JSX.
pub fn file_edit_updated_summary(
    structured_patch: &[StructuredDiffHunk],
) -> FileEditUpdatedSummary {
    let additions = structured_patch
        .iter()
        .flat_map(|hunk| hunk.lines.iter())
        .filter(|line| line.starts_with('+'))
        .count();
    let removals = structured_patch
        .iter()
        .flat_map(|hunk| hunk.lines.iter())
        .filter(|line| line.starts_with('-'))
        .count();

    let mut text = String::new();
    if additions > 0 {
        text.push_str(&format!(
            "Added {additions} {}",
            if additions > 1 { "lines" } else { "line" }
        ));
    }
    if additions > 0 && removals > 0 {
        text.push_str(", ");
    }
    if removals > 0 {
        if additions == 0 {
            text.push_str("Removed");
        } else {
            text.push_str("removed");
        }
        text.push_str(&format!(
            " {removals} {}",
            if removals > 1 { "lines" } else { "line" }
        ));
    }

    FileEditUpdatedSummary {
        additions,
        removals,
        text,
    }
}

/// Maps to: CC `FileEditToolUpdatedMessage.tsx:38-53` — the summary `<Text>`
/// with each count in a bold `<Text>`.
pub fn file_edit_updated_summary_segments(summary: &FileEditUpdatedSummary) -> Vec<StyledSegment> {
    let bold = |count: usize| {
        let mut segment = StyledSegment::new(count.to_string());
        segment.styles.bold = Some(true);
        segment
    };
    let mut segments = Vec::new();
    if summary.additions > 0 {
        segments.push(StyledSegment::new("Added "));
        segments.push(bold(summary.additions));
        segments.push(StyledSegment::new(if summary.additions > 1 {
            " lines"
        } else {
            " line"
        }));
    }
    if summary.additions > 0 && summary.removals > 0 {
        segments.push(StyledSegment::new(", "));
    }
    if summary.removals > 0 {
        segments.push(StyledSegment::new(if summary.additions == 0 {
            "Removed "
        } else {
            "removed "
        }));
        segments.push(bold(summary.removals));
        segments.push(StyledSegment::new(if summary.removals > 1 {
            " lines"
        } else {
            " line"
        }));
    }
    segments
}

fn is_condensed(style: Option<&str>) -> bool {
    style == Some("condensed")
}

/// Maps to: CC `components/FileEditToolUpdatedMessage.tsx#FileEditToolUpdatedMessage`.
#[component]
pub fn FileEditToolUpdatedMessage(
    props: &FileEditToolUpdatedMessageProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let (columns, _) = hooks.use_terminal_size();
    let diff_width = columns.saturating_sub(12).max(1) as usize;
    let summary =
        file_edit_updated_summary_segments(&file_edit_updated_summary(&props.structured_patch));

    let body = if let Some(preview_hint) = props.preview_hint.as_ref() {
        if !is_condensed(props.style.as_deref()) && !props.verbose {
            element! {
                MessageResponse {
                    Text(content: preview_hint.clone(), color: theme.inactive, wrap: TextWrap::Wrap)
                }
            }
            .into_any()
        } else {
            element! {
                MessageResponse {
                    View(flex_direction: FlexDirection::Column) {
                        Text(segments: Some(summary))
                        StructuredDiffList(
                            hunks: props.structured_patch.clone(),
                            dim: false,
                            width: diff_width,
                            file_path: props.file_path.clone(),
                            first_line: props.first_line.clone(),
                            file_content: props.file_content.clone(),
                        )
                    }
                }
            }
            .into_any()
        }
    } else if is_condensed(props.style.as_deref()) && !props.verbose {
        element! {
            Text(segments: Some(summary))
        }
        .into_any()
    } else {
        element! {
            MessageResponse {
                View(flex_direction: FlexDirection::Column) {
                    Text(segments: Some(summary))
                    StructuredDiffList(
                        hunks: props.structured_patch.clone(),
                        dim: false,
                        width: diff_width,
                        file_path: props.file_path.clone(),
                        first_line: props.first_line.clone(),
                        file_content: props.file_content.clone(),
                    )
                }
            }
        }
        .into_any()
    };
    let children = vec![body];

    element! {
        Fragment { #(children) }
    }
}
