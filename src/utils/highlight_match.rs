//! Maps to: CC `utils/highlightMatch.tsx`.

use iocraft::prelude::StyledSegment;

/// Maps to: CC `utils/highlightMatch.tsx:9-29` `highlightMatch`: inverse every
/// occurrence of `query` in `text`, case-insensitively.
///
/// CC returns the bare string when nothing is marked and otherwise a fragment
/// of strings and `<Text inverse>` children; either lands inside the caller's
/// `<Text>`, so the result here is that text flow as segments (PORTING
/// `Explicit structured Ink text-flow carrier`), which a caller splices into
/// its own `Text(segments)`.
///
/// Offsets are UTF-16 units, as JS strings are: each match is found in the
/// lowered text and the slice taken from the ORIGINAL text at the same offset
/// for `query.length` units, so a case mapping that changes a string's length
/// (`İ` lowers to two units) shifts the slice exactly as CC's does.
/// `str::to_lowercase` is the full Unicode default mapping with the
/// final-sigma rule, as `String.prototype.toLowerCase`.
pub fn highlight_match(text: &str, query: &str) -> Vec<StyledSegment> {
    // CC `:10`: `if (!query) return text`.
    if query.is_empty() {
        return vec![StyledSegment::new(text)];
    }
    let text_units = text.encode_utf16().collect::<Vec<_>>();
    let text_lower = text.to_lowercase().encode_utf16().collect::<Vec<_>>();
    let query_lower = query.to_lowercase().encode_utf16().collect::<Vec<_>>();
    let query_len = query.encode_utf16().count();
    // CC `:14-16`.
    let mut offset = 0;
    let Some(mut idx) = index_of(&text_lower, &query_lower, offset) else {
        return vec![StyledSegment::new(text)];
    };
    let mut parts = Vec::new();
    // CC `:17-26`.
    loop {
        if idx > offset {
            parts.push(StyledSegment::new(js_slice(&text_units, offset, idx)));
        }
        let mut matched = StyledSegment::new(js_slice(&text_units, idx, idx + query_len));
        matched.styles.inverse = Some(true);
        parts.push(matched);
        offset = idx + query_len;
        match index_of(&text_lower, &query_lower, offset) {
            Some(next) => idx = next,
            None => break,
        }
    }
    // CC `:27`.
    if offset < text_units.len() {
        parts.push(StyledSegment::new(js_slice(
            &text_units,
            offset,
            text_units.len(),
        )));
    }
    parts
}

/// `String.prototype.indexOf(search, from)` over UTF-16 units, for a
/// non-empty `needle`: no match at or after `from` is `None`.
fn index_of(haystack: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if needle.len() > haystack.len() {
        return None;
    }
    (from..=haystack.len() - needle.len()).find(|&start| haystack[start..].starts_with(needle))
}

/// `String.prototype.slice(start, end)` over UTF-16 units for non-negative
/// bounds: both clamp to the length and a reversed range is empty. A split
/// surrogate pair decodes lossily, where the terminal would show a lone
/// surrogate as a replacement glyph anyway.
fn js_slice(units: &[u16], start: usize, end: usize) -> String {
    let end = end.min(units.len());
    let start = start.min(end);
    String::from_utf16_lossy(&units[start..end])
}
