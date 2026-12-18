//! Maps to: CC `tools/BashTool/utils.ts`.
//!
//! Pure Bash output helpers, including image resizing/downsampling and
//! deterministic parsing/truncation/summary behavior.

use crate::utils::shell::output_limits::get_max_output_length;
use crate::utils::string_utils::{JsTrim as _, count_char_in_string, plural};
use std::sync::LazyLock;

pub use crate::utils::shell::output_limits::{
    BASH_MAX_OUTPUT_DEFAULT, BASH_MAX_OUTPUT_UPPER_LIMIT,
};

// Both are ECMAScript regexes (`regress`): `.` stops at every line
// terminator, and `/i` without `u` folds as `Canonicalize` does (no
// Kelvin sign for `k`, no long s for `s`).
static DATA_URI_RE: LazyLock<regress::Regex> = LazyLock::new(|| {
    regress::Regex::new(r"^data:([^;]+);base64,(.+)$").expect("valid utils.ts data-uri regex")
});
static IMAGE_OUTPUT_RE: LazyLock<regress::Regex> = LazyLock::new(|| {
    regress::Regex::with_flags(r"^data:image\/[a-z0-9.+_-]+;base64,", "i")
        .expect("valid utils.ts image output regex")
});

/// Maps to: CC `tools/BashTool/utils.ts:22-44` `stripEmptyLines(content)`.
/// The lines are `split('\n')`, so a kept line keeps its `\r`; a line is
/// empty when its ECMAScript `trim()` is.
pub fn strip_empty_lines(content: &str) -> String {
    let lines = content.split('\n').collect::<Vec<_>>();
    let mut start = 0usize;
    while start < lines.len() && lines[start].js_trim().is_empty() {
        start += 1;
    }
    let mut end = lines.len();
    while end > start && lines[end - 1].js_trim().is_empty() {
        end -= 1;
    }
    if start >= end {
        String::new()
    } else {
        lines[start..end].join("\n")
    }
}

/// Maps to CC `isImageOutput(content)`.
pub fn is_image_output(content: &str) -> bool {
    IMAGE_OUTPUT_RE.find(content).is_some()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataUriParts {
    pub media_type: String,
    pub data: String,
}

/// Maps to CC `parseDataUri(s)` (`utils.ts:59-65`): the input's ECMAScript
/// `trim()`, then `DATA_URI_RE`.
pub fn parse_data_uri(value: &str) -> Option<DataUriParts> {
    let value = value.js_trim();
    let found = DATA_URI_RE.find(value)?;
    Some(DataUriParts {
        media_type: value[found.group(1)?].to_string(),
        data: value[found.group(2)?].to_string(),
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageToolResultBlock {
    pub tool_use_id: String,
    pub media_type: String,
    pub data: String,
}

/// Maps to CC `buildImageToolResult(stdout, toolUseID)` as a Rust data shape.
pub fn build_image_tool_result(stdout: &str, tool_use_id: &str) -> Option<ImageToolResultBlock> {
    let parsed = parse_data_uri(stdout)?;
    Some(ImageToolResultBlock {
        tool_use_id: tool_use_id.to_string(),
        media_type: parsed.media_type,
        data: parsed.data,
    })
}

/// Maps to CC `resizeShellImageOutput(stdout, outputFilePath, outputFileSize)`.
pub fn resize_shell_image_output(
    stdout: &str,
    output_file_path: Option<&str>,
    output_file_size: Option<u64>,
) -> Option<String> {
    use base64::Engine as _;
    const MAX_IMAGE_FILE_SIZE: u64 = 20 * 1024 * 1024;

    let source = if let Some(path) = output_file_path {
        if output_file_size.is_some_and(|size| size > MAX_IMAGE_FILE_SIZE) {
            return None;
        }
        let result = futures::executor::block_on(crate::utils::fs_operations::read_file_range(
            std::path::Path::new(path),
            0,
            (MAX_IMAGE_FILE_SIZE + 1) as usize,
        ))
        .ok()??;
        if result.bytes_total > MAX_IMAGE_FILE_SIZE {
            return None;
        }
        result.content
    } else {
        stdout.to_string()
    };
    let parsed = parse_data_uri(&source)?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(parsed.data.as_bytes())
        .ok()?;
    let extension = parsed
        .media_type
        .split_once('/')
        .map(|(_, extension)| extension)
        .unwrap_or("png");
    let resized = crate::utils::image_resizer::maybe_resize_and_downsample_image_buffer(
        &bytes,
        bytes.len(),
        extension,
    )
    .ok()?;
    Some(format!(
        "data:{};base64,{}",
        resized.media_type,
        base64::engine::general_purpose::STANDARD.encode(resized.buffer)
    ))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormattedOutput {
    pub total_lines: usize,
    pub truncated_content: String,
    pub is_image: bool,
}

/// Maps to CC `formatOutput(content)`.
pub fn format_output(content: &str) -> FormattedOutput {
    let is_image = is_image_output(content);
    if is_image {
        return FormattedOutput {
            total_lines: 1,
            truncated_content: content.to_string(),
            is_image,
        };
    }

    let max_output_length = get_max_output_length();
    if content.encode_utf16().count() <= max_output_length {
        return FormattedOutput {
            total_lines: count_char_in_string(content, "\n", 0) + 1,
            truncated_content: content.to_string(),
            is_image,
        };
    }

    let (truncated_part, _) = split_at_utf16_units(content, max_output_length);
    let remaining_lines = count_char_in_string(content, "\n", max_output_length) + 1;
    FormattedOutput {
        total_lines: count_char_in_string(content, "\n", 0) + 1,
        truncated_content: format!(
            "{truncated_part}\n\n... [{remaining_lines} lines truncated] ..."
        ),
        is_image,
    }
}

/// Maps to: CC `tools/BashTool/utils.ts:170-191`
/// `resetCwdIfOutsideProject(toolPermissionContext)`.
///
/// Returns whether the cwd was reset for leaving the allowed working
/// directories (the caller appends the reset notice). `Err` is `setCwd`'s
/// throw, which escapes CC's `call` as the tool's error.
pub(crate) fn reset_cwd_if_outside_project(
    tool_permission_context: &crate::tool::ToolPermissionContext,
) -> Result<bool, String> {
    let cwd = crate::utils::cwd::get_cwd();
    let original_cwd = crate::bootstrap::state::get_original_cwd();
    let should_maintain = crate::utils::env_utils::should_maintain_project_working_dir();
    if should_maintain
        // Fast path: originalCwd is unconditionally in allWorkingDirectories
        // (filesystem.ts), so when cwd hasn't moved, pathInAllowedWorkingPath
        // is trivially true — skip its syscalls for the no-cd common case.
        || (cwd != original_cwd
            && !crate::utils::permissions::filesystem::path_in_allowed_working_path(
                &cwd.display().to_string(),
                tool_permission_context,
                None,
            ))
    {
        // Reset to original directory if maintaining project dir OR outside
        // allowed working directory
        crate::utils::shell::set_cwd(&original_cwd, None)?;
        if !should_maintain {
            crate::services::analytics::log_event(
                "tengu_bash_tool_reset_to_original_dir",
                serde_json::json!({}),
            );
            return Ok(true);
        }
    }
    Ok(false)
}

/// Maps to CC `stdErrAppendShellResetMessage(stderr)` (`utils.ts:167-168`),
/// the stderr's ECMAScript `trim()`.
pub fn stderr_append_shell_reset_message(stderr: &str) -> String {
    format!(
        "{}\nShell cwd was reset to {}",
        stderr.js_trim(),
        crate::bootstrap::state::get_original_cwd().display()
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContentSummaryBlock {
    Text(String),
    Image,
}

/// Maps to CC `createContentSummary(content)`.
pub fn create_content_summary(content: &[ContentSummaryBlock]) -> String {
    let mut parts = Vec::new();
    let mut text_count = 0usize;
    let mut image_count = 0usize;

    for block in content {
        match block {
            ContentSummaryBlock::Image => image_count += 1,
            ContentSummaryBlock::Text(text) => {
                text_count += 1;
                let preview = text.chars().take(200).collect::<String>();
                parts.push(if text.chars().count() > 200 {
                    format!("{preview}...")
                } else {
                    preview
                });
            }
        }
    }

    let mut summary = Vec::new();
    if image_count > 0 {
        summary.push(format!(
            "[{image_count} {}]",
            plural(image_count, "image", None)
        ));
    }
    if text_count > 0 {
        summary.push(format!(
            "[{text_count} text {}]",
            plural(text_count, "block", None)
        ));
    }

    format!(
        "MCP Result: {}{}",
        summary.join(", "),
        if parts.is_empty() {
            String::new()
        } else {
            format!("\n\n{}", parts.join("\n\n"))
        }
    )
}

fn split_at_utf16_units(value: &str, max_units: usize) -> (&str, &str) {
    let mut units = 0usize;
    for (index, character) in value.char_indices() {
        let next = units + character.len_utf16();
        if next > max_units {
            return value.split_at(index);
        }
        units = next;
    }
    (value, "")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CC `utils.ts:49-65`: the data URI is read after an ECMAScript `trim()`
    /// (U+FEFF goes), `(.+)$` stops at every line terminator (`\r`, U+2028),
    /// and `isImageOutput`'s `/i` has no Unicode folding (long s is not `s`).
    #[test]
    fn data_uris_are_read_like_official_regexes() {
        let parsed =
            parse_data_uri("\u{feff}data:image/png;base64,AA\n").expect("trimmed URI parses");
        assert_eq!(parsed.media_type, "image/png");
        assert_eq!(parsed.data, "AA");
        assert!(parse_data_uri("data:a;base64,A\rB").is_none());
        assert!(parse_data_uri("data:a;base64,A\u{2028}B").is_none());
        assert!(is_image_output("DATA:IMAGE/PNG;BASE64,AA"));
        assert!(!is_image_output("data:image/\u{17f}vg;base64,AA"));
    }

    /// CC `BashTool/utils.ts:22-44` splits on `\n` only, so CRLF output keeps
    /// the `\r` of every kept line (a `\r`-only line is empty to `trim()`),
    /// and emptiness is ECMAScript `trim()`: a BOM-only line is empty, a
    /// NEL-only line is not.
    #[test]
    fn strip_empty_lines_matches_official_split_and_trim() {
        assert_eq!(
            [
                strip_empty_lines("\r\na\r\n\r\nb\r\n\r\n"),
                strip_empty_lines("\u{feff}\nx\n\u{feff}"),
                strip_empty_lines("\u{85}\nx\n\u{85}"),
            ],
            [
                "a\r\n\r\nb\r".to_string(),
                "x".to_string(),
                "\u{85}\nx\n\u{85}".to_string(),
            ]
        );
    }

    #[test]
    fn resize_shell_image_output_reads_complete_artifact_and_reencodes_data_uri() {
        use base64::Engine as _;
        use image::ImageEncoder as _;

        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&[255, 0, 0, 255], 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        let uri = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&png)
        );
        let path = std::env::temp_dir().join(format!(
            "cometix-bash-image-output-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::write(&path, &uri).unwrap();
        let resized = resize_shell_image_output(
            &uri[..uri.len().min(24)],
            Some(&path.display().to_string()),
            Some(uri.len() as u64),
        )
        .expect("complete output artifact supplies valid image data");
        let parsed = parse_data_uri(&resized).unwrap();
        assert_eq!(parsed.media_type, "image/png");
        assert!(
            base64::engine::general_purpose::STANDARD
                .decode(parsed.data)
                .is_ok()
        );
        let _ = std::fs::remove_file(path);
    }
}
