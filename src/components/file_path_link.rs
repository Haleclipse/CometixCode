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

/// Maps to: CC `pathToFileURL(filePath).href` used by `FilePathLink`
/// (`FilePathLink.tsx:18`). Node resolves the path against the process cwd
/// (`path.resolve`), puts back a trailing separator `path.resolve` drops, and
/// percent-encodes the result; the encoded set below is what Node 24.12 and
/// Bun 1.4.2 both produce, checked over every printable ASCII character.
/// A `file://` input is passed through (Rust-only; CC's callers pass paths).
pub fn file_path_to_file_url(file_path: &str) -> String {
    use crate::utils::fs_operations::path::SugarPath;
    if file_path.starts_with("file://") {
        return file_path.to_string();
    }

    // `path.resolve` against `process.cwd()`. Should that be unreadable (Node
    // would throw), the session cwd stands in rather than failing the render:
    // linking a relative path as is would read its first segment as a host.
    let mut resolved = std::path::Path::new(file_path)
        .try_absolutize()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|_| {
            let session_cwd = crate::utils::cwd::get_cwd();
            if session_cwd.is_absolute() {
                std::path::Path::new(file_path)
                    .absolutize_with(session_cwd)
                    .to_string_lossy()
                    .into_owned()
            } else {
                file_path.to_string()
            }
        });
    let ends_with_separator =
        file_path.ends_with('/') || (cfg!(windows) && file_path.ends_with('\\'));
    if ends_with_separator && !resolved.ends_with(std::path::MAIN_SEPARATOR) {
        resolved.push('/');
    }

    #[cfg(windows)]
    {
        let normalized = resolved.replace('\\', "/");
        if normalized.starts_with("//") {
            return format!("file:{}", percent_encode_file_url_path(&normalized));
        }
        return format!("file:///{}", percent_encode_file_url_path(&normalized));
    }

    #[cfg(not(windows))]
    {
        format!("file://{}", percent_encode_file_url_path(&resolved))
    }
}

/// Every byte outside ASCII letters, digits and `!$&'()*+,-./:;=@_` is
/// percent-encoded (non-ASCII as its UTF-8 bytes), as Node and Bun encode a
/// file URL's path.
fn percent_encode_file_url_path(path: &str) -> String {
    let mut out = String::new();
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"!$&'()*+,-./:;=@_".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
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
