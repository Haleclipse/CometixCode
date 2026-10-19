//! Maps to: CC `utils/stringUtils.ts`.

/// Maps to: CC `utils/stringUtils.ts#capitalize` —
/// `str.charAt(0).toUpperCase() + str.slice(1)`.
pub fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// Maps to: CC `utils/stringUtils.ts#plural`.
pub fn plural(n: usize, word: &str, plural_word: Option<&str>) -> String {
    if n == 1 {
        word.to_string()
    } else {
        plural_word.unwrap_or(&format!("{word}s")).to_string()
    }
}

/// Maps to CC `utils/stringUtils.ts#countCharInString` using JS UTF-16
/// code-unit offsets and `indexOf(..., previous + 1)` overlap semantics.
pub fn count_char_in_string(value: &str, needle: &str, start: usize) -> usize {
    let value = value.encode_utf16().collect::<Vec<_>>();
    let needle = needle.encode_utf16().collect::<Vec<_>>();
    if needle.is_empty() {
        return value.len().saturating_sub(start.min(value.len())) + 1;
    }
    let mut count = 0usize;
    let mut index = start.min(value.len());
    while index + needle.len() <= value.len() {
        if value[index..].starts_with(&needle) {
            count += 1;
            index += 1;
        } else {
            index += 1;
        }
    }
    count
}

/// Maps to: CC `utils/stringUtils.ts#normalizeFullWidthDigits`.
pub fn normalize_full_width_digits(input: &str) -> String {
    input
        .chars()
        .map(|ch| match ch {
            '０'..='９' => char::from_u32(ch as u32 - 0xfee0).unwrap_or(ch),
            _ => ch,
        })
        .collect()
}

/// Maps to: CC `utils/stringUtils.ts:86-88` `MAX_STRING_LENGTH`. Keep
/// in-memory accumulation modest; overflow beyond this limit is spilled to
/// disk by ShellCommand.
const MAX_STRING_LENGTH: usize = 1 << 25;

/// A string accumulator that truncates from the end once a size limit is
/// exceeded, preserving the beginning of the output.
///
/// Maps to: CC `utils/stringUtils.ts:140-189` `EndTruncatingAccumulator`
/// (`append` and `toString`). Sizes are JS string lengths, UTF-16 code units;
/// a cut that would split a surrogate pair stops before it.
pub struct EndTruncatingAccumulator {
    content: String,
    content_length: usize,
    is_truncated: bool,
    total_bytes_received: usize,
    max_size: usize,
}

impl Default for EndTruncatingAccumulator {
    fn default() -> Self {
        Self::new(MAX_STRING_LENGTH)
    }
}

impl EndTruncatingAccumulator {
    /// `maxSize`: maximum size in characters before truncation occurs.
    pub fn new(max_size: usize) -> Self {
        Self {
            content: String::new(),
            content_length: 0,
            is_truncated: false,
            total_bytes_received: 0,
            max_size,
        }
    }

    /// Appends data. If the total size exceeds `max_size`, the end is
    /// truncated to maintain the size limit.
    pub fn append(&mut self, data: &str) {
        let length = data.encode_utf16().count();
        self.total_bytes_received += length;

        // If already at capacity and truncated, don't modify content
        if self.is_truncated && self.content_length >= self.max_size {
            return;
        }

        // Check if adding the string would exceed the limit
        if self.content_length + length > self.max_size {
            // Only append what we can fit
            let mut remaining_space = self.max_size.saturating_sub(self.content_length);
            for ch in data.chars() {
                let units = ch.len_utf16();
                if units > remaining_space {
                    break;
                }
                self.content.push(ch);
                self.content_length += units;
                remaining_space -= units;
            }
            self.is_truncated = true;
        } else {
            self.content.push_str(data);
            self.content_length += length;
        }
    }
}

/// `toString()`: the accumulated string, with a truncation marker if
/// truncated.
impl std::fmt::Display for EndTruncatingAccumulator {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.content)?;
        if self.is_truncated {
            let truncated_bytes = self.total_bytes_received as f64 - self.max_size as f64;
            // JS `Math.round`: halves round up.
            let truncated_kb = (truncated_bytes / 1024.0 + 0.5).floor();
            write!(
                formatter,
                "\n... [output truncated - {truncated_kb}KB removed]"
            )?;
        }
        Ok(())
    }
}

/// L1 (`JS string trim`): ECMAScript `String.prototype.trim` and `trimEnd`
/// strip WhiteSpace and LineTerminator code points — the same set as RegExp
/// `\s`. That set includes U+FEFF (a UTF-8 BOM that Node keeps when it
/// decodes a file) and excludes U+0085 (NEL); Rust's `str::trim` uses Unicode
/// White_Space, which does the reverse on both. CC's `x.trim()` /
/// `x.trimEnd()` on a string are `x.js_trim()` / `x.js_trim_end()`.
pub trait JsTrim {
    fn js_trim(&self) -> &str;
    fn js_trim_end(&self) -> &str;
}

impl JsTrim for str {
    fn js_trim(&self) -> &str {
        self.trim_matches(is_js_whitespace)
    }

    fn js_trim_end(&self) -> &str {
        self.trim_end_matches(is_js_whitespace)
    }
}

fn is_js_whitespace(ch: char) -> bool {
    (ch.is_whitespace() && ch != '\u{85}') || ch == '\u{feff}'
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ECMAScript `trim` / `trimEnd`: every WhiteSpace (TAB, VT, FF, ZWNBSP,
    /// the Zs category) and LineTerminator (LF, CR, LS, PS) code point goes;
    /// NEL and the zero-width space stay.
    #[test]
    fn js_trim_matches_official_whitespace_set() {
        let whitespace = "\t\u{b}\u{c} \u{a0}\u{1680}\u{2000}\u{200a}\u{202f}\u{205f}\u{3000}\u{feff}\n\r\u{2028}\u{2029}";
        let padded = format!("{whitespace}\u{85}x\u{200b}{whitespace}");

        assert_eq!(
            (padded.js_trim(), padded.js_trim_end()),
            (
                "\u{85}x\u{200b}",
                format!("{whitespace}\u{85}x\u{200b}").as_str()
            )
        );
    }

    /// CC `stringUtils.ts:156-189`: what fits is kept, a later append past
    /// the cap is dropped, and the marker reports the overflow in rounded KB
    /// (here 2054 - 1000 = 1054 bytes, 1.03 KB).
    #[test]
    fn end_truncating_accumulator_matches_official_cap_and_marker() {
        let mut accumulator = EndTruncatingAccumulator::new(1000);
        accumulator.append(&"a".repeat(998));
        accumulator.append("bcd");
        accumulator.append(&"e".repeat(1053));
        let mut untouched = EndTruncatingAccumulator::default();
        untouched.append("out\n");

        assert_eq!(
            (accumulator.to_string(), untouched.to_string()),
            (
                format!(
                    "{}bc\n... [output truncated - 1KB removed]",
                    "a".repeat(998)
                ),
                "out\n".to_string()
            )
        );
    }

    #[test]
    fn plural_matches_official_default_and_custom_plural() {
        assert_eq!(plural(1, "file", None), "file");
        assert_eq!(plural(2, "file", None), "files");
        assert_eq!(plural(2, "entry", Some("entries")), "entries");
    }

    #[test]
    fn count_char_uses_utf16_start_offsets_and_overlaps() {
        assert_eq!(count_char_in_string("a\n😀\nb", "\n", 0), 2);
        assert_eq!(count_char_in_string("a\n😀\nb", "\n", 2), 1);
        assert_eq!(count_char_in_string("aaa", "aa", 0), 2);
    }

    #[test]
    fn normalize_full_width_digits_matches_official_mapping() {
        assert_eq!(
            normalize_full_width_digits("０１２３４５６７８９"),
            "0123456789"
        );
        assert_eq!(normalize_full_width_digits("a１b２"), "a1b2");
    }
}
