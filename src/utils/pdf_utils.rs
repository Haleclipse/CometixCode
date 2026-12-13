//! PDF page-range helpers for the Read tool.
//!
//! Maps to: CC `utils/pdfUtils.ts:1-70`.

use crate::utils::string_utils::{JsTrim, js_parse_int};
use std::collections::HashSet;
use std::sync::LazyLock;

/// Maps to: CC `utils/pdfUtils.ts:4` `DOCUMENT_EXTENSIONS`.
static DOCUMENT_EXTENSIONS: LazyLock<HashSet<&'static str>> =
    LazyLock::new(|| HashSet::from(["pdf"]));

/// Maps to: CC `utils/pdfUtils.ts:16-50` `parsePDFPageRange` result. Pages are 1-indexed; `None` preserves
/// JavaScript `Infinity` for an open-ended `N-` range.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PdfPageRange {
    pub first_page: f64,
    /// `None` represents JavaScript `Infinity` for an open-ended `N-` range.
    pub last_page: Option<f64>,
}

/// Maps to: CC `utils/pdfUtils.ts:16-50` `parsePDFPageRange(pages)`.
pub fn parse_pdf_page_range(pages: &str) -> Option<PdfPageRange> {
    let trimmed = pages.js_trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some(first_str) = trimmed.strip_suffix('-') {
        let first = js_parse_int(first_str, Some(10));
        if first.is_nan() || first < 1.0 {
            return None;
        }
        return Some(PdfPageRange {
            first_page: first,
            last_page: None,
        });
    }

    if let Some(dash_index) = trimmed.find('-') {
        let first = js_parse_int(&trimmed[..dash_index], Some(10));
        let last = js_parse_int(&trimmed[dash_index + 1..], Some(10));
        if first.is_nan() || last.is_nan() || first < 1.0 || last < 1.0 || last < first {
            return None;
        }
        return Some(PdfPageRange {
            first_page: first,
            last_page: Some(last),
        });
    }

    let page = js_parse_int(trimmed, Some(10));
    if page.is_nan() || page < 1.0 {
        return None;
    }
    Some(PdfPageRange {
        first_page: page,
        last_page: Some(page),
    })
}

/// Maps to: CC `utils/pdfUtils.ts:59-61` `isPDFSupported`.
pub fn is_pdf_supported() -> bool {
    !crate::utils::model::model::get_main_loop_model()
        .to_ascii_lowercase()
        .contains("claude-3-haiku")
}

/// Maps to: CC `utils/pdfUtils.ts:67-70` `isPDFExtension(ext)` — with or without leading dot.
pub fn is_pdf_extension(ext: &str) -> bool {
    let normalized = ext.strip_prefix('.').unwrap_or(ext).to_ascii_lowercase();
    DOCUMENT_EXTENSIONS.contains(normalized.as_str())
}
