//! Maps to: CC `tools/BashTool/commentLabel.ts`.

/// Maps to CC `extractBashCommentLabel(command)`.
pub fn extract_bash_comment_label(command: &str) -> Option<String> {
    let first_line = command
        .split_once('\n')
        .map(|(first, _)| first)
        .unwrap_or(command)
        .trim();
    if !first_line.starts_with('#') || first_line.starts_with("#!") {
        return None;
    }
    let label = first_line.trim_start_matches('#').trim_start().to_string();
    (!label.is_empty()).then_some(label)
}
