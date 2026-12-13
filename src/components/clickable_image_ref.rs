//! Maps to: CC `components/ClickableImageRef.tsx`.
//!
//! The component resolves stored image paths through the official
//! `utils/imageStore.ts#getStoredImagePath` boundary and emits an OSC-8 file
//! hyperlink only when a path is known and hyperlink support is enabled.

use crate::utils::image_store::{get_stored_image_path, image_path_to_file_url};
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct ClickableImageRefProps {
    pub image_id: u64,
    pub background_color: Option<Color>,
    pub is_selected: bool,
    /// Maps to CC `supportsHyperlinks()` result. `None` uses iocraft's terminal
    /// capability detection; tests can force either branch deterministically.
    pub supports_hyperlinks: Option<bool>,
}

pub fn clickable_image_ref_display_text(image_id: u64) -> String {
    format!("[Image #{image_id}]")
}

pub fn clickable_image_ref_file_url(image_id: u64, supports_hyperlinks: bool) -> Option<String> {
    if !supports_hyperlinks {
        return None;
    }
    get_stored_image_path(image_id).map(|path| image_path_to_file_url(&path))
}

/// Maps to: CC `components/ClickableImageRef.tsx#ClickableImageRef`.
#[component]
pub fn ClickableImageRef(props: &ClickableImageRefProps) -> impl Into<AnyElement<'static>> {
    let display_text = clickable_image_ref_display_text(props.image_id);
    let supports_hyperlinks = props
        .supports_hyperlinks
        .unwrap_or_else(iocraft::supports_hyperlinks);
    let href = clickable_image_ref_file_url(props.image_id, supports_hyperlinks);
    let is_link = href.is_some();

    element! {
        Text(
            content: display_text,
            background_color: props.background_color,
            inverse: props.is_selected,
            bold: props.is_selected && is_link,
            href: href,
            wrap: TextWrap::NoWrap,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image_store::{cache_stored_image_path, clear_stored_image_paths};
    use std::path::PathBuf;

    #[test]
    fn clickable_image_ref_returns_file_url_only_when_supported_and_cached() {
        clear_stored_image_paths();
        assert_eq!(clickable_image_ref_file_url(1, true), None);
        cache_stored_image_path(1, PathBuf::from("/tmp/Image #1.png"));
        assert_eq!(
            clickable_image_ref_file_url(1, true),
            Some("file:///tmp/Image%20%231.png".to_string())
        );
        assert_eq!(clickable_image_ref_file_url(1, false), None);
        clear_stored_image_paths();
    }
}
