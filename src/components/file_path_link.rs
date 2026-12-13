//! Maps to: CC `components/FilePathLink.tsx`.
//!
//! Renders an absolute file path as a `file://` OSC 8 hyperlink, preserving the
//! official component boundary that helps terminals recognize paths inside
//! punctuation.

use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct FilePathLinkProps {
    pub file_path: String,
    /// Optional display text; defaults to `file_path` like official `children`.
    pub label: Option<String>,
    /// Test/control seam for terminals without hyperlink support.
    pub enabled: Option<bool>,
}

/// Maps to: CC `pathToFileURL(filePath).href` used by `FilePathLink`.
pub fn file_path_to_file_url(file_path: &str) -> String {
    if file_path.starts_with("file://") {
        return file_path.to_string();
    }

    #[cfg(windows)]
    {
        let normalized = file_path.replace('\\', "/");
        if normalized.starts_with("//") {
            return format!("file:{}", percent_encode_file_url_path(&normalized));
        }
        return format!("file:///{}", percent_encode_file_url_path(&normalized));
    }

    #[cfg(not(windows))]
    {
        format!("file://{}", percent_encode_file_url_path(file_path))
    }
}

fn percent_encode_file_url_path(path: &str) -> String {
    let mut out = String::new();
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' | b':' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Internal representation adapter for the `Explicit structured Ink text-flow carrier` L1
/// mapping of CC `components/FilePathLink.tsx#FilePathLink:17-19`.
///
/// FilePathLink retains path-to-URL ownership and delegates Link's terminal
/// support/fallback branch to iocraft's source-shaped Link carrier.
pub(crate) fn file_path_link_segment(
    file_path: &str,
    label: Option<String>,
    enabled: Option<bool>,
) -> StyledSegment {
    let label = label.unwrap_or_else(|| file_path.to_string());
    link_segment(file_path_to_file_url(file_path), Some(label), None, enabled)
}

/// Maps to: CC `components/FilePathLink.tsx#FilePathLink`.
#[component]
pub fn FilePathLink(props: &FilePathLinkProps) -> impl Into<AnyElement<'static>> {
    let label = props
        .label
        .clone()
        .unwrap_or_else(|| props.file_path.clone());
    element! {
        Link(
            url: file_path_to_file_url(&props.file_path),
            label: Some(label),
            enabled: props.enabled,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_path_link_builds_file_url_like_path_to_file_url() {
        assert_eq!(
            file_path_to_file_url("/tmp/hello world#1.rs"),
            "file:///tmp/hello%20world%231.rs"
        );
    }
}
