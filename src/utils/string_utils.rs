//! Maps to: CC `utils/stringUtils.ts`.

/// Maps to: CC `utils/stringUtils.ts:9-11` `escapeRegExp`:
/// `str.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')`, for a pattern a JS-semantics
/// engine (regress) compiles.
pub fn escape_reg_exp(s: &str) -> String {
    let mut escaped = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(
            ch,
            '.' | '*' | '+' | '?' | '^' | '$' | '{' | '}' | '(' | ')' | '|' | '[' | ']' | '\\'
        ) {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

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

/// Maps to: CC `utils/stringUtils.ts:229-235` `truncateToLines`. A newline at
/// the end starts one more line, as `split('\n')` has it.
pub fn truncate_to_lines(text: &str, max_lines: usize) -> String {
    let lines = text.split('\n').collect::<Vec<_>>();
    if lines.len() <= max_lines {
        return text.to_string();
    }
    format!("{}…", lines[..max_lines].join("\n"))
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

/// L1 (`JS string trim`). Maps to: ECMAScript `String.prototype.trim`,
/// `String.prototype.trimStart` and `String.prototype.trimEnd`, language
/// built-ins with no CC file; this trait is their Rust representation.
///
/// They strip WhiteSpace and LineTerminator code points — the same set as
/// RegExp `\s` ([`is_js_whitespace`]). That set includes U+FEFF (a UTF-8 BOM
/// that Node keeps when it decodes a file) and excludes U+0085 (NEL); Rust's
/// `str::trim` uses Unicode White_Space, which does the reverse on both. CC's
/// `x.trim()` / `x.trimStart()` / `x.trimEnd()` on a string are
/// `x.js_trim()` / `x.js_trim_start()` / `x.js_trim_end()`.
pub trait JsTrim {
    fn js_trim(&self) -> &str;
    fn js_trim_start(&self) -> &str;
    fn js_trim_end(&self) -> &str;
}

impl JsTrim for str {
    fn js_trim(&self) -> &str {
        self.trim_matches(is_js_whitespace)
    }

    fn js_trim_start(&self) -> &str {
        self.trim_start_matches(is_js_whitespace)
    }

    fn js_trim_end(&self) -> &str {
        self.trim_end_matches(is_js_whitespace)
    }
}

/// L1 (`JS string trim`). Maps to: ECMAScript RegExp `\s` for one character
/// (WhiteSpace ∪ LineTerminator), the set `trim`, `parseInt`, `parseFloat`
/// and `Number` skip: U+0009–U+000D, U+0020, U+00A0, U+1680, U+2000–U+200A,
/// U+2028, U+2029, U+202F, U+205F, U+3000 and U+FEFF. Unicode White_Space
/// (`char::is_whitespace`) is the same set plus U+0085 and minus U+FEFF.
pub fn is_js_whitespace(ch: char) -> bool {
    (ch.is_whitespace() && ch != '\u{85}') || ch == '\u{feff}'
}

/// L1 (`JS string trim`). Maps to: ECMAScript RegExp `\s` written as the
/// inside of a Rust `regex` character class, so a pattern can say `[^…]` or
/// `[…"']` the way the JS source does. It is the set of [`is_js_whitespace`];
/// Rust's own `\s` is Unicode White_Space (NEL in, BOM out) and must not stand
/// in for JS `\s`.
pub const JS_WHITESPACE_CLASS: &str = r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// L1 (`JS string replace`). Maps to: ECMAScript GetSubstitution (ECMA-262
/// §22.1.3.19.1), the expansion of a string `replaceValue` in
/// `String.prototype.replace` / `replaceAll`, over UTF-16 code units. It is
/// the one implementation behind [`js_replace`], [`js_replace_all`],
/// [`js_regex_replace`] and [`js_regex_replace_all`]; a function
/// `replaceValue` skips it.
///
/// `$$` is `$`; `$&` the match; `` $` `` / `$'` the text before / after it in
/// the original `string`. `$n` / `$nn` is capture `n` (1-based) of `captures`:
/// a two-digit reference past the capture count reads as one digit and a
/// literal digit, an unmatched capture is empty, and an index outside the
/// captures stays as written (so with a string search, which has none, every
/// `$n` stays). `$<name>` is a named capture when `named_captures` is given,
/// that is when the regex has named groups (an absent or unmatched group is
/// empty); without a closing `>`, or without named groups, it stays as written.
/// Any other `$` stays.
fn get_substitution(
    string: &[u16],
    matched: std::ops::Range<usize>,
    captures: &[Option<std::ops::Range<usize>>],
    named_captures: Option<&dyn Fn(&str) -> Option<std::ops::Range<usize>>>,
    template: &[u16],
) -> Vec<u16> {
    let dollar = u16::from(b'$');
    let digit = |unit: u16| {
        (0x30..=0x39)
            .contains(&unit)
            .then(|| usize::from(unit - 0x30))
    };
    let mut output = Vec::new();
    let mut cursor = 0;
    while cursor < template.len() {
        if template[cursor] != dollar || cursor + 1 == template.len() {
            output.push(template[cursor]);
            cursor += 1;
            continue;
        }
        let next = template[cursor + 1];
        match next {
            0x24 => output.push(dollar),
            0x26 => output.extend_from_slice(&string[matched.clone()]),
            0x60 => output.extend_from_slice(&string[..matched.start]),
            0x27 => output.extend_from_slice(&string[matched.end..]),
            0x3c if named_captures.is_some() => {
                let Some(end) = template[cursor + 2..]
                    .iter()
                    .position(|unit| *unit == u16::from(b'>'))
                else {
                    output.push(dollar);
                    cursor += 1;
                    continue;
                };
                let end = cursor + 2 + end;
                let name = String::from_utf16_lossy(&template[cursor + 2..end]);
                if let Some(range) = named_captures.and_then(|named| named(&name)) {
                    output.extend_from_slice(&string[range]);
                }
                cursor = end + 1;
                continue;
            }
            _ if digit(next).is_some() => {
                let first = digit(next).unwrap_or_default();
                let (index, digits) = match template.get(cursor + 2).copied().and_then(digit) {
                    Some(second) if first * 10 + second <= captures.len() => {
                        (first * 10 + second, 2)
                    }
                    _ => (first, 1),
                };
                if (1..=captures.len()).contains(&index) {
                    if let Some(range) = captures[index - 1].clone() {
                        output.extend_from_slice(&string[range]);
                    }
                    cursor += 1 + digits;
                } else {
                    output.push(dollar);
                    cursor += 1;
                }
                continue;
            }
            _ => {
                output.push(dollar);
                cursor += 1;
                continue;
            }
        }
        cursor += 2;
    }
    output
}

/// StringIndexOf over UTF-16 code units: the first position at or after
/// `from` where `search` occurs (an empty `search` occurs at `from`).
pub(crate) fn utf16_index_of(string: &[u16], search: &[u16], from: usize) -> Option<usize> {
    if from > string.len() {
        return None;
    }
    if search.is_empty() {
        return Some(from);
    }
    string[from..]
        .windows(search.len())
        .position(|window| window == search)
        .map(|offset| from + offset)
}

/// L1 (`JS string replace`). Maps to: ECMAScript
/// `String.prototype.replace(searchValue, replaceValue)` with a string for
/// both, a language built-in with no CC file: the first occurrence, by UTF-16
/// code units, is replaced with `replace_value` expanded by
/// [`get_substitution`]; without one the string is returned unchanged. An
/// empty `search_value` inserts at the start, as in JS.
pub fn js_replace(s: &str, search_value: &str, replace_value: &str) -> String {
    let string = s.encode_utf16().collect::<Vec<_>>();
    let search = search_value.encode_utf16().collect::<Vec<_>>();
    let Some(position) = utf16_index_of(&string, &search, 0) else {
        return s.to_owned();
    };
    let template = replace_value.encode_utf16().collect::<Vec<_>>();
    let matched = position..position + search.len();
    let mut result = string[..position].to_vec();
    result.extend(get_substitution(
        &string,
        matched.clone(),
        &[],
        None,
        &template,
    ));
    result.extend_from_slice(&string[matched.end..]);
    String::from_utf16_lossy(&result)
}

/// L1 (`JS string replace`). Maps to: ECMAScript
/// `String.prototype.replaceAll(searchValue, replaceValue)` with a string for
/// both: every occurrence, found left to right without overlap by UTF-16 code
/// units, is replaced with `replace_value` expanded by [`get_substitution`]
/// against the original string. An empty `search_value` matches at every
/// code unit, as in JS; next to a character above U+FFFF that splits a
/// surrogate pair, which a Rust `String` cannot hold (U+FFFD instead). CC has
/// no empty search value.
pub fn js_replace_all(s: &str, search_value: &str, replace_value: &str) -> String {
    let string = s.encode_utf16().collect::<Vec<_>>();
    let search = search_value.encode_utf16().collect::<Vec<_>>();
    let advance_by = search.len().max(1);
    let mut positions = Vec::new();
    let mut position = utf16_index_of(&string, &search, 0);
    while let Some(found) = position {
        positions.push(found);
        position = utf16_index_of(&string, &search, found + advance_by);
    }
    if positions.is_empty() {
        return s.to_owned();
    }
    let template = replace_value.encode_utf16().collect::<Vec<_>>();
    let mut result = Vec::with_capacity(string.len());
    let mut end_of_last_match = 0;
    for position in positions {
        let matched = position..position + search.len();
        result.extend_from_slice(&string[end_of_last_match..position]);
        result.extend(get_substitution(
            &string,
            matched.clone(),
            &[],
            None,
            &template,
        ));
        end_of_last_match = matched.end;
    }
    result.extend_from_slice(&string[end_of_last_match..]);
    String::from_utf16_lossy(&result)
}

/// [`get_substitution`] for a regex match of `string`: its captures, and its
/// named groups when the regex has any.
pub(crate) fn regex_get_substitution(
    string: &[u16],
    matched: &regress::Match,
    template: &[u16],
) -> Vec<u16> {
    // A name can label several groups (`(?<n>a)|(?<n>b)`); `named_groups`
    // yields each name once with the group that took part, as JS's `groups`
    // holds, where `named_group` returns the first group of that name.
    let named = |name: &str| {
        matched
            .named_groups()
            .find(|(group, _)| *group == name)
            .and_then(|(_, range)| range)
    };
    let named_captures = matched
        .named_groups()
        .next()
        .is_some()
        .then_some(&named as &dyn Fn(&str) -> Option<std::ops::Range<usize>>);
    get_substitution(
        string,
        matched.range(),
        &matched.captures,
        named_captures,
        template,
    )
}

/// L1 (`JS string replace`). Maps to: `String.prototype.replace(regexp, fn)`
/// for a global regex without the `u` flag (or `replaceAll` with one), over
/// UTF-16 code units: the matches are taken left to right, and each is
/// replaced with what `replace` returns for it. A string `replaceValue` is
/// `|matched| regex_get_substitution(string, matched, template)`; see
/// [`js_regex_replace_all`] for `&str`.
pub(crate) fn js_regex_replace_all_with(
    string: &[u16],
    regex: &regress::Regex,
    mut replace: impl FnMut(&regress::Match) -> Vec<u16>,
) -> Vec<u16> {
    let mut output = Vec::with_capacity(string.len());
    let mut end_of_last_match = 0;
    for matched in regex.find_from_ucs2(string, 0) {
        output.extend_from_slice(&string[end_of_last_match..matched.start()]);
        output.extend(replace(&matched));
        end_of_last_match = matched.end();
    }
    output.extend_from_slice(&string[end_of_last_match..]);
    output
}

/// L1 (`JS string replace`). Maps to: `s.replace(regexp, replaceValue)` for a
/// regex without the `g` and `u` flags and a string `replaceValue`: the first
/// match is replaced with `replace_value` expanded by [`get_substitution`]
/// (captures and named groups included). The regex itself must be written in
/// `regress`, which matches ECMAScript; a Rust `regex` replacement string has
/// different `$` rules and must not stand in for this. Without `u` the regex
/// matches UTF-16 code units, so a pattern holding a character above U+FFFF
/// must be built from code units (`Regex::from_unicode(p.encode_utf16()
/// .map(u32::from), flags)`); `Regex::new` would keep it as one code point that
/// never matches. A match that splits a surrogate pair leaves U+FFFD.
pub fn js_regex_replace(s: &str, regex: &regress::Regex, replace_value: &str) -> String {
    let string = s.encode_utf16().collect::<Vec<_>>();
    let Some(matched) = regex.find_from_ucs2(&string, 0).next() else {
        return s.to_owned();
    };
    let template = replace_value.encode_utf16().collect::<Vec<_>>();
    let mut result = string[..matched.start()].to_vec();
    result.extend(regex_get_substitution(&string, &matched, &template));
    result.extend_from_slice(&string[matched.end()..]);
    String::from_utf16_lossy(&result)
}

/// L1 (`JS string replace`). Maps to: `s.replace(regexp, replaceValue)` (and
/// `replaceAll`) for a regex with the `g` flag and without `u`, and a string
/// `replaceValue`: every match is replaced with `replace_value` expanded by
/// [`get_substitution`]. The regex construction and U+FFFD notes of
/// [`js_regex_replace`] apply.
pub fn js_regex_replace_all(s: &str, regex: &regress::Regex, replace_value: &str) -> String {
    let string = s.encode_utf16().collect::<Vec<_>>();
    let template = replace_value.encode_utf16().collect::<Vec<_>>();
    String::from_utf16_lossy(&js_regex_replace_all_with(&string, regex, |matched| {
        regex_get_substitution(&string, matched, &template)
    }))
}

/// L1 (`JS number parsing`). Maps to: ECMAScript `parseInt(string, radix)`
/// (ECMA-262 §19.2.5), a language built-in with no CC file; this function is
/// its Rust representation. CC's `parseInt(x, r)` is `js_parse_int(x, Some(r))`
/// and `parseInt(x)` is `js_parse_int(x, None)`. The result is the JS Number:
/// NaN stays NaN, so the guards CC writes after the call (`isNaN`,
/// `|| default`, `> 0`) are written after this call too.
///
/// `radix` is the value after `ToInt32`; `Some(0)` behaves as `None`, the way
/// the specification treats `R = 0`. Leading JS whitespace is skipped, one
/// `+`/`-` is taken, and `0x`/`0X` is stripped when the radix is absent or 16
/// (`0b`/`0o` are not prefixes here). A radix outside 2..=36 gives NaN. The
/// longest run of radix digits is converted and the rest ignored; no digits
/// gives NaN. Radix 10 and the power-of-two radices round once to the nearest
/// Number (ties to even); any other radix accumulates digit by digit in
/// floating point, an approximation the specification permits. A negative
/// zero stays negative (`parseInt("-0")` is `-0`).
pub fn js_parse_int(s: &str, radix: Option<u32>) -> f64 {
    let s = s.js_trim_start();
    let (negative, s) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let mut radix = radix.unwrap_or(0);
    let strip_prefix = match radix {
        0 => {
            radix = 10;
            true
        }
        2..=36 => radix == 16,
        _ => return f64::NAN,
    };
    let mut s = s;
    if strip_prefix {
        if let Some(rest) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
            s = rest;
            radix = 16;
        }
    }
    let end = s
        .find(|ch: char| ch.to_digit(radix).is_none())
        .unwrap_or(s.len());
    let digits = &s[..end];
    if digits.is_empty() {
        return f64::NAN;
    }
    let magnitude = match radix {
        // The digits are ASCII decimal digits, which `f64::from_str` accepts
        // and rounds correctly.
        10 => digits.parse::<f64>().unwrap_or(f64::NAN),
        2 | 4 | 8 | 16 | 32 => number_value_for_binary_digits(digits, radix),
        _ => digits
            .chars()
            .filter_map(|ch| ch.to_digit(radix))
            .fold(0.0, |value, digit| {
                value * f64::from(radix) + f64::from(digit)
            }),
    };
    if negative { -magnitude } else { magnitude }
}

/// L1 (`JS number parsing`). Maps to: ECMAScript `Number(string)`, i.e.
/// ToNumber applied to a String (ECMA-262 §7.1.4.1.1 StringToNumber), a
/// language built-in with no CC file; this function is its Rust
/// representation. CC's `Number(x)` and unary `+x` on a string are
/// `js_string_to_number(x)`; NaN stays NaN.
///
/// The whole string must be a StringNumericLiteral once JS whitespace is
/// trimmed from both ends: empty gives 0; `0x`/`0o`/`0b` (either case, no
/// sign) take hex/octal/binary digits; `Infinity` with an optional sign; or
/// a decimal literal with an optional sign, fraction and exponent. Anything
/// else, numeric separators included, gives NaN. Every value is rounded once
/// to the nearest Number (ties to even), so `-0` stays negative.
pub fn js_string_to_number(s: &str) -> f64 {
    let s = s.js_trim();
    if s.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digits) = s.strip_prefix(prefix) {
            if digits.is_empty() || digits.chars().any(|ch| ch.to_digit(radix).is_none()) {
                return f64::NAN;
            }
            return number_value_for_binary_digits(digits, radix);
        }
    }
    match s {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }

    // StrDecimalLiteral: sign? (digits ('.' digits?)? | '.' digits) exponent?
    let bytes = s.as_bytes();
    let mut index = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let integer_start = index;
    while bytes.get(index).is_some_and(u8::is_ascii_digit) {
        index += 1;
    }
    let mut has_digit = index > integer_start;
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        let fraction_start = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        has_digit |= index > fraction_start;
    }
    if !has_digit {
        return f64::NAN;
    }
    if matches!(bytes.get(index), Some(b'e' | b'E')) {
        index += 1;
        if matches!(bytes.get(index), Some(b'+' | b'-')) {
            index += 1;
        }
        let exponent_start = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        if index == exponent_start {
            return f64::NAN;
        }
    }
    if index != bytes.len() {
        return f64::NAN;
    }
    // The literal was validated above and is within `f64::from_str`'s
    // grammar, which rounds correctly and overflows to infinity.
    s.parse::<f64>().unwrap_or(f64::NAN)
}

/// Maps to: ECMAScript `encodeURIComponent(string)` (ECMA-262 §19.2.6.5), a
/// language built-in with no CC file. Every UTF-8 byte outside
/// `A-Z a-z 0-9 - _ . ! ~ * ' ( )` is written as `%XX` (upper-case hex). A
/// Rust `str` holds no lone surrogate, so the `URIError` case never arises.
pub fn encode_uri_component(input: &str) -> String {
    let mut encoded = String::new();
    for byte in input.as_bytes() {
        match *byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => encoded.push(*byte as char),
            byte => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

/// Maps to: ECMAScript `decodeURIComponent(string)` (ECMA-262 §19.2.6.3), a
/// language built-in with no CC file: every `%XX` escape decoded; `None`
/// where it throws `URIError` (a malformed escape, or bytes that are not
/// UTF-8).
pub fn decode_uri_component(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = value
                .get(index + 1..index + 3)
                .filter(|hex| hex.bytes().all(|byte| byte.is_ascii_hexdigit()))?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

/// Maps to: ECMAScript `encodeURI(string)` (ECMA-262 §19.2.6.4), a language
/// built-in with no CC file: like [`encode_uri_component`], but the reserved
/// characters `; / ? : @ & = + $ ,` and `#` stay as they are.
pub fn encode_uri(input: &str) -> String {
    let mut encoded = String::new();
    for byte in input.as_bytes() {
        match *byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')'
            | b';'
            | b'/'
            | b'?'
            | b':'
            | b'@'
            | b'&'
            | b'='
            | b'+'
            | b'$'
            | b','
            | b'#' => encoded.push(*byte as char),
            byte => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

/// Maps to: ECMAScript Annex B `escape(string)` (§B.2.1.1), a language
/// built-in with no CC file: each UTF-16 code unit outside
/// `A-Z a-z 0-9 @ * _ + - . /` becomes `%XX` below 256 and `%uXXXX` above
/// (upper-case hex).
pub fn js_escape(input: &str) -> String {
    let mut escaped = String::new();
    for unit in input.encode_utf16() {
        match unit {
            0x41..=0x5A | 0x61..=0x7A | 0x30..=0x39 => escaped.push(unit as u8 as char),
            unit if b"@*_+-./".contains(&(unit as u8)) && unit < 0x80 => {
                escaped.push(unit as u8 as char)
            }
            unit if unit < 256 => escaped.push_str(&format!("%{unit:02X}")),
            unit => escaped.push_str(&format!("%u{unit:04X}")),
        }
    }
    escaped
}

/// Maps to: ECMAScript Annex B `unescape(string)` (§B.2.1.2), a language
/// built-in with no CC file: `%uXXXX` and `%XX` decode to the UTF-16 code
/// unit they name, any other `%` stays. A lone surrogate the result would
/// hold, which a Rust `String` cannot, becomes U+FFFD.
pub fn js_unescape(input: &str) -> String {
    let units: Vec<u16> = input.encode_utf16().collect();
    let hex = |unit: u16| (unit as u8 as char).to_digit(16).filter(|_| unit < 0x80);
    let mut unescaped = Vec::with_capacity(units.len());
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        if unit == u16::from(b'%') {
            if units.get(index + 1) == Some(&u16::from(b'u'))
                && let Some(code) = units.get(index + 2..index + 6).and_then(|digits| {
                    digits
                        .iter()
                        .try_fold(0u16, |acc, &d| Some(acc * 16 + hex(d)? as u16))
                })
            {
                unescaped.push(code);
                index += 6;
                continue;
            }
            if let Some(code) = units.get(index + 1..index + 3).and_then(|digits| {
                digits
                    .iter()
                    .try_fold(0u16, |acc, &d| Some(acc * 16 + hex(d)? as u16))
            }) {
                unescaped.push(code);
                index += 3;
                continue;
            }
        }
        unescaped.push(unit);
        index += 1;
    }
    String::from_utf16_lossy(&unescaped)
}

/// L1 (`JS number parsing`). Maps to: ECMAScript `parseFloat(string)`
/// (ECMA-262 §19.2.4), a language built-in with no CC file; this function is
/// its Rust representation. CC's `parseFloat(x)` is `js_parse_float(x)`; NaN
/// stays NaN.
///
/// Leading JS whitespace is skipped, then the longest prefix that is a
/// StrDecimalLiteral is taken and the rest ignored: an optional sign, then
/// `Infinity`, or digits with an optional fraction (`1.`, `.5`) and an
/// optional exponent that counts only with at least one digit (`1e` is 1).
/// There are no `0x`/`0o`/`0b` prefixes (`0x10` is 0) or numeric separators
/// (`1_000` is 1). No such prefix gives NaN. The value is rounded once to the
/// nearest Number, so `-0` stays negative.
pub fn js_parse_float(s: &str) -> f64 {
    let s = s.js_trim_start();
    let bytes = s.as_bytes();
    let mut index = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    if s[index..].starts_with("Infinity") {
        return if bytes.first() == Some(&b'-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    let integer_start = index;
    while bytes.get(index).is_some_and(u8::is_ascii_digit) {
        index += 1;
    }
    let mut has_digit = index > integer_start;
    if bytes.get(index) == Some(&b'.') {
        let fraction_start = index + 1;
        let mut end = fraction_start;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        if has_digit || end > fraction_start {
            has_digit = true;
            index = end;
        }
    }
    if !has_digit {
        return f64::NAN;
    }
    if matches!(bytes.get(index), Some(b'e' | b'E')) {
        let mut end = index + 1;
        if matches!(bytes.get(end), Some(b'+' | b'-')) {
            end += 1;
        }
        let exponent_start = end;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        if end > exponent_start {
            index = end;
        }
    }
    // The prefix is a decimal literal within `f64::from_str`'s grammar, which
    // rounds correctly and overflows to infinity.
    s[..index].parse::<f64>().unwrap_or(f64::NAN)
}

/// ECMA-262 "the Number value for x" (§6.1.6.1) when x is the integer that
/// `digits` denote in a power-of-two `radix`: the integer is taken exactly
/// and rounded once, ties to even. `digits` holds radix digits only.
fn number_value_for_binary_digits(digits: &str, radix: u32) -> f64 {
    const SIGNIFICAND_BITS: u32 = 53;
    let bits_per_digit = radix.trailing_zeros();
    // The leading significant bits, up to the significand plus one rounding
    // bit; every later bit only counts as a count and a sticky flag.
    let mut head = 0u64;
    let mut head_bits = 0u32;
    let mut dropped_bits = 0u64;
    let mut sticky = false;
    for digit in digits.chars().filter_map(|ch| ch.to_digit(radix)) {
        for shift in (0..bits_per_digit).rev() {
            let bit = u64::from((digit >> shift) & 1);
            if head_bits == 0 && bit == 0 {
                continue;
            }
            if head_bits <= SIGNIFICAND_BITS {
                head = (head << 1) | bit;
                head_bits += 1;
            } else {
                dropped_bits += 1;
                sticky |= bit == 1;
            }
        }
    }
    if head_bits <= SIGNIFICAND_BITS {
        // Fewer than 2^53: exact.
        return head as f64;
    }
    let round_bit = head & 1 == 1;
    let mut significand = head >> 1;
    if round_bit && (sticky || significand & 1 == 1) {
        significand += 1;
    }
    // `significand` is at most 2^53, so both factors are exact and the
    // product is the rounded value, or infinity past the largest Number.
    let exponent = dropped_bits + 1;
    let scale = if exponent > 1023 {
        f64::INFINITY
    } else {
        f64::from_bits((exponent + 1023) << 52)
    };
    significand as f64 * scale
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::zod::javascript_number_to_string;

    /// `tests/fixtures/oracles/js-replace/cases.jsonl`, written by
    /// `tests/fixtures/oracles/generators/j3_replace_oracle.mjs` under Node
    /// and Bun (identical): 11,884 `replace` / `replaceAll` / regex cases.
    #[test]
    fn js_replace_family_matches_the_node_and_bun_corpus() {
        let corpus = include_str!("../../tests/fixtures/oracles/js-replace/cases.jsonl");
        let mut count = 0;
        for line in corpus.lines() {
            let case: serde_json::Value = serde_json::from_str(line).expect("corpus line");
            let text = |key: &str| case[key].as_str().expect("corpus field");
            let actual = match text("op") {
                "replace" => js_replace(text("s"), text("search"), text("r")),
                "replaceAll" => js_replace_all(text("s"), text("search"), text("r")),
                "regex" => {
                    let regex = regress::Regex::new(text("pattern")).expect("corpus pattern");
                    if case["global"].as_bool().expect("corpus flag") {
                        js_regex_replace_all(text("s"), &regex, text("r"))
                    } else {
                        js_regex_replace(text("s"), &regex, text("r"))
                    }
                }
                op => panic!("unknown op {op}"),
            };
            assert_eq!(actual, text("out"), "{line}");
            count += 1;
        }
        assert_eq!(count, 11_884);
    }

    /// GetSubstitution's edges, with values from Node and Bun.
    #[test]
    fn get_substitution_matches_official_edges() {
        let re = |pattern: &str| regress::Regex::new(pattern).unwrap();
        assert_eq!(
            js_regex_replace_all(
                "abc",
                &re("(b)"),
                "[$00|$01|$1|$10|$2|$0|$&|$`|$'|$$|$<x>|$]"
            ),
            "a[$00|b|b|b0|$2|$0|b|a|c|$|$<x>|$]c"
        );
        assert_eq!(
            js_regex_replace_all("abc", &re("(?<x>b)"), "[$<x>|$<y>|$<x|$1]"),
            "a[b||$<x|b]c"
        );
        assert_eq!(js_regex_replace_all("a1b", &re(r"(\d)?b"), "[$1]"), "a[1]");
        // A repeated group name takes the group that took part.
        assert_eq!(
            js_regex_replace_all("ab", &re("(?<n>a)|(?<n>b)"), "[$<n>]"),
            "[a][b]"
        );
        assert_eq!(
            js_regex_replace("ba", &re("(?<n>a)|(?<n>b)"), "[$<n>]"),
            "[b]a"
        );
        assert_eq!(
            js_regex_replace_all("aaa", &re("a*?"), "<$&>"),
            "<>a<>a<>a<>"
        );
        assert_eq!(
            js_regex_replace_all("abcabc", &re("(a)(b)(c)"), "$3$2$1$11"),
            "cbaa1cbaa1"
        );
        assert_eq!(js_regex_replace_all("😀x😀", &re("x"), "[$`]"), "😀[😀]😀");
        // A string search has no captures: `$1` and `$<x>` stay.
        assert_eq!(
            js_replace("aXbXc", "X", "[$1|$<x>|$&|$`|$'|$$]"),
            "a[$1|$<x>|X|a|bXc|$]bXc"
        );
        assert_eq!(
            js_replace_all("aXbXc", "X", "[$1|$<x>|$&|$`|$'|$$]"),
            "a[$1|$<x>|X|a|bXc|$]b[$1|$<x>|X|aXb|c|$]c"
        );
        // No match: unchanged. An empty search inserts at the start, or
        // between every code unit for `replaceAll`.
        assert_eq!(js_replace("abc", "z", "$&$&"), "abc");
        assert_eq!(js_replace("abc", "", "-"), "-abc");
        assert_eq!(js_replace_all("abc", "", "-"), "-a-b-c-");
    }

    /// ECMAScript `trim` / `trimStart` / `trimEnd`: every WhiteSpace (TAB,
    /// VT, FF, ZWNBSP, the Zs category) and LineTerminator (LF, CR, LS, PS)
    /// code point goes; NEL and the zero-width space stay.
    #[test]
    fn js_trim_matches_official_whitespace_set() {
        let whitespace = "\t\u{b}\u{c} \u{a0}\u{1680}\u{2000}\u{200a}\u{202f}\u{205f}\u{3000}\u{feff}\n\r\u{2028}\u{2029}";
        let padded = format!("{whitespace}\u{85}x\u{200b}{whitespace}");

        assert_eq!(
            (
                padded.js_trim(),
                padded.js_trim_start(),
                padded.js_trim_end()
            ),
            (
                "\u{85}x\u{200b}",
                format!("\u{85}x\u{200b}{whitespace}").as_str(),
                format!("{whitespace}\u{85}x\u{200b}").as_str()
            )
        );
    }

    /// RegExp `\s` one character at a time: the WhiteSpace and
    /// LineTerminator code points match; NEL, the Mongolian vowel separator
    /// and the zero-width space do not.
    #[test]
    fn is_js_whitespace_matches_official_regexp_class() {
        let matched = "\t\n\u{b}\u{c}\r \u{a0}\u{1680}\u{2000}\u{2005}\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}";
        let unmatched = "\u{85}\u{180e}\u{200b}x0";

        assert_eq!(
            (
                matched.chars().filter(|ch| !is_js_whitespace(*ch)).count(),
                unmatched.chars().filter(|ch| is_js_whitespace(*ch)).count()
            ),
            (0, 0)
        );
    }

    /// Expected values are the ECMAScript results, checked as
    /// `String(parseInt(input, radix))` under Node. Covers the JS whitespace
    /// skip, the sign, the `0x` prefix (absent radix, 0 and 16 only), the
    /// radix bounds, the digit prefix, single rounding for radix 10 and the
    /// power-of-two radices (ties to even, overflow at 2^1024, and a scale past
    /// 2^1023 on its own), and digit-by-digit accumulation for the other
    /// radices. That last one is the approximation the specification permits;
    /// the base-36 value is the one Bun/JSC's accumulation gives.
    #[test]
    fn js_parse_int_matches_official_results() {
        let max_finite = format!("fffffffffffff8{}", "0".repeat(242));
        let halfway_past_max = format!("fffffffffffffc{}", "0".repeat(242));
        let just_below_halfway = format!("fffffffffffffbf{}", "0".repeat(241));
        let huge_decimal = format!("1{}", "0".repeat(400));
        let two_pow_1024 = format!("1{}", "0".repeat(1024));
        let two_pow_1100 = format!("1{}", "0".repeat(1100));
        let cases: Vec<(&str, Option<u32>, &str)> = vec![
            ("\u{feff}\u{a0}\t42", None, "42"),
            ("\u{85}42", None, "NaN"),
            ("\u{200b}42", None, "NaN"),
            ("+5", None, "5"),
            ("-5", None, "-5"),
            ("+-5", None, "NaN"),
            ("- 5", None, "NaN"),
            ("0x1F", None, "31"),
            ("0X1f", Some(16), "31"),
            ("0x1F", Some(10), "0"),
            ("-0x10", None, "-16"),
            ("0x", None, "NaN"),
            ("0x10", Some(0), "16"),
            ("0x10", Some(8), "0"),
            ("10", Some(1), "NaN"),
            ("10", Some(37), "NaN"),
            ("z", Some(36), "35"),
            ("Z", Some(36), "35"),
            ("101", Some(2), "5"),
            ("0b11", None, "0"),
            ("0o17", None, "0"),
            ("ab-cdef1", Some(16), "171"),
            ("32k", Some(10), "32"),
            ("1e3", None, "1"),
            ("12.9", None, "12"),
            ("abc", Some(10), "NaN"),
            ("", None, "NaN"),
            ("   ", None, "NaN"),
            ("9007199254740993", Some(10), "9007199254740992"),
            ("9007199254740995", Some(10), "9007199254740996"),
            (
                "123456789012345678901234567890",
                None,
                "1.2345678901234568e+29",
            ),
            (&huge_decimal, Some(10), "Infinity"),
            ("20000000000001", Some(16), "9007199254740992"),
            ("20000000000003", Some(16), "9007199254740996"),
            ("4824ba801eab023b", Some(16), "5198484929325499000"),
            (&two_pow_1024, Some(2), "Infinity"),
            (&two_pow_1100, Some(2), "Infinity"),
            (&max_finite, Some(16), "1.7976931348623157e+308"),
            (&halfway_past_max, Some(16), "Infinity"),
            (&just_below_halfway, Some(16), "1.7976931348623157e+308"),
            ("zzzzzzzzzzzzzzzz", Some(36), "7.958661109946401e+24"),
            ("777", Some(8), "511"),
            ("vv", Some(32), "1023"),
            ("33", Some(4), "15"),
            ("22", Some(3), "8"),
        ];
        let expected = cases
            .iter()
            .map(|(input, radix, output)| (*input, *radix, output.to_string()))
            .collect::<Vec<_>>();
        let actual = cases
            .iter()
            .map(|(input, radix, _)| {
                (
                    *input,
                    *radix,
                    javascript_number_to_string(js_parse_int(input, *radix)),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);

        assert_eq!(
            ["-0", "-0x0", "-00"].map(|input| {
                let value = js_parse_int(input, None);
                value == 0.0 && value.is_sign_negative()
            }),
            [true; 3]
        );
    }

    /// Expected values are Node's `String(Number(input))`: both ends trimmed
    /// of JS whitespace, empty is 0, unsigned `0x`/`0o`/`0b` rounded once,
    /// signed `Infinity`, and decimal literals with fraction and exponent;
    /// everything else is NaN.
    #[test]
    fn js_string_to_number_matches_official_results() {
        let cases = [
            ("", "0"),
            (" \n\t", "0"),
            ("\u{feff}\u{a0}42\u{3000}", "42"),
            ("\u{85}42", "NaN"),
            ("0x10", "16"),
            ("0X1f", "31"),
            ("0o17", "15"),
            ("0O17", "15"),
            ("0b101", "5"),
            ("0B11", "3"),
            ("0x", "NaN"),
            ("0xg", "NaN"),
            ("-0x10", "NaN"),
            ("+0x10", "NaN"),
            ("0x+5", "NaN"),
            ("0b2", "NaN"),
            ("0o8", "NaN"),
            ("0x20000000000001", "9007199254740992"),
            ("0x4824ba801eab023b", "5198484929325499000"),
            ("Infinity", "Infinity"),
            ("+Infinity", "Infinity"),
            ("-Infinity", "-Infinity"),
            ("infinity", "NaN"),
            ("Inf", "NaN"),
            ("1e3", "1000"),
            ("1E3", "1000"),
            ("1.5", "1.5"),
            ("1.", "1"),
            (".5", "0.5"),
            ("+.5", "0.5"),
            ("-.5", "-0.5"),
            (".", "NaN"),
            ("1e", "NaN"),
            ("1e+", "NaN"),
            ("e3", "NaN"),
            ("1.5e-3", "0.0015"),
            ("-1.5E+2", "-150"),
            ("00012", "12"),
            ("1e400", "Infinity"),
            ("-1e400", "-Infinity"),
            ("1e-400", "0"),
            ("1.e2", "100"),
            ("32k", "NaN"),
            ("1_000", "NaN"),
            ("5 5", "NaN"),
            ("+-1", "NaN"),
            ("nan", "NaN"),
            ("NaN", "NaN"),
            ("0x10 ", "16"),
            (" 0b11 ", "3"),
            ("--1", "NaN"),
            ("1e3.5", "NaN"),
            ("0.1", "0.1"),
            ("123456789012345678901234567890", "1.2345678901234568e+29"),
        ];
        assert_eq!(
            cases.map(|(input, _)| (
                input,
                javascript_number_to_string(js_string_to_number(input))
            )),
            cases.map(|(input, output)| (input, output.to_string()))
        );

        assert_eq!(
            ["-0", "-0.0e5", "-.0"].map(|input| {
                let value = js_string_to_number(input);
                value == 0.0 && value.is_sign_negative()
            }),
            [true; 3]
        );

        // 2^1080: the power-of-two scale alone is past the largest Number.
        assert_eq!(
            javascript_number_to_string(js_string_to_number(&format!("0x1{}", "0".repeat(270)))),
            "Infinity"
        );
    }

    /// Expected values from `parseFloat` under Node v24.12.0 and Bun 1.4.2,
    /// which agree on every case.
    #[test]
    fn js_parse_float_matches_official_results() {
        let cases = [
            ("", "NaN"),
            (" ", "NaN"),
            ("1", "1"),
            ("  1.5", "1.5"),
            ("\u{feff}\u{b}2.5", "2.5"),
            ("\u{85}2", "NaN"),
            ("\u{3000}1", "1"),
            ("+3", "3"),
            (".5", "0.5"),
            ("-.5", "-0.5"),
            ("+.5", "0.5"),
            (".", "NaN"),
            ("-.", "NaN"),
            ("1.", "1"),
            ("1.e2", "100"),
            ("1e", "1"),
            ("1e+", "1"),
            ("1e-3", "0.001"),
            ("1E3x", "1000"),
            ("1.5e+2.5", "150"),
            ("Infinity", "Infinity"),
            ("-Infinity", "-Infinity"),
            ("+Infinityx", "Infinity"),
            ("infinity", "NaN"),
            ("Inf", "NaN"),
            ("NaN", "NaN"),
            ("0x10", "0"),
            ("0b1", "0"),
            ("1_000", "1"),
            ("32k", "32"),
            ("12abc", "12"),
            ("--1", "NaN"),
            ("+-1", "NaN"),
            ("1e400", "Infinity"),
            ("-1e400", "-Infinity"),
            ("1e-400", "0"),
            ("00012.50", "12.5"),
            ("123456789012345678901234567890", "1.2345678901234568e+29"),
            ("5 5", "5"),
            ("1 ", "1"),
        ];
        assert_eq!(
            cases.map(|(input, _)| (input, javascript_number_to_string(js_parse_float(input)))),
            cases.map(|(input, output)| (input, output.to_string()))
        );
        assert_eq!(
            ["-0", "-0.0"].map(|input| {
                let value = js_parse_float(input);
                value == 0.0 && value.is_sign_negative()
            }),
            [true; 2]
        );
    }

    #[test]
    fn count_char_uses_utf16_start_offsets_and_overlaps() {
        assert_eq!(count_char_in_string("a\n😀\nb", "\n", 0), 2);
        assert_eq!(count_char_in_string("a\n😀\nb", "\n", 2), 1);
        assert_eq!(count_char_in_string("aaa", "aa", 0), 2);
    }
}

#[cfg(test)]
mod phase_rs_a_tests {
    use super::*;

    /// ECMAScript `encodeURI` (§19.2.6.4), as Node 24.12 answers: the
    /// reserved set and `#` stay, every other byte of the UTF-8 encoding
    /// outside the unreserved marks is `%XX`.
    #[test]
    fn encode_uri_matches_node_like_official() {
        for (input, expected) in [
            ("", ""),
            ("abc", "abc"),
            ("A-Z_a.z!~*'()", "A-Z_a.z!~*'()"),
            (";/?:@&=+$,#", ";/?:@&=+$,#"),
            ("a b", "a%20b"),
            ("café", "caf%C3%A9"),
            ("€", "%E2%82%AC"),
            ("😀", "%F0%9F%98%80"),
            ("100%", "100%25"),
            ("a\nb\tc", "a%0Ab%09c"),
            ("\u{0}", "%00"),
            ("<>\"`{}|\\^", "%3C%3E%22%60%7B%7D%7C%5C%5E"),
            ("[]", "%5B%5D"),
            ("ü/ö?x=ä#ß", "%C3%BC/%C3%B6?x=%C3%A4#%C3%9F"),
            ("\u{2028}", "%E2%80%A8"),
            ("\u{feff}", "%EF%BB%BF"),
            ("\u{ff41}", "%EF%BD%81"),
            ("x%y", "x%25y"),
        ] {
            assert_eq!(encode_uri(input), expected, "encodeURI({input:?})");
        }
    }

    /// Annex B `escape` (§B.2.1.1), as Node 24.12 answers: per UTF-16 code
    /// unit, `%XX` below 256 and `%uXXXX` above — a surrogate pair as two —
    /// with `@ * _ + - . /` and the alphanumerics kept.
    #[test]
    fn js_escape_matches_node_like_official() {
        for (input, expected) in [
            ("", ""),
            ("abc", "abc"),
            ("A-Z_a.z!~*'()", "A-Z_a.z%21%7E*%27%28%29"),
            (";/?:@&=+$,#", "%3B/%3F%3A@%26%3D+%24%2C%23"),
            ("a b", "a%20b"),
            ("café", "caf%E9"),
            ("€", "%u20AC"),
            ("😀", "%uD83D%uDE00"),
            ("100%", "100%25"),
            ("a\nb\tc", "a%0Ab%09c"),
            ("\u{0}", "%00"),
            ("<>\"`{}|\\^", "%3C%3E%22%60%7B%7D%7C%5C%5E"),
            ("[]", "%5B%5D"),
            ("ü/ö?x=ä#ß", "%FC/%F6%3Fx%3D%E4%23%DF"),
            ("\u{2028}", "%u2028"),
            ("\u{feff}", "%uFEFF"),
            ("\u{ff41}", "%uFF41"),
            ("x%y", "x%25y"),
        ] {
            assert_eq!(js_escape(input), expected, "escape({input:?})");
        }
    }

    /// Annex B `unescape` (§B.2.1.2), as Node 24.12 answers: `%uXXXX` and
    /// `%XX` in either case decode to the code unit, a surrogate pair joins,
    /// and any `%` not starting a whole escape stays.
    #[test]
    fn js_unescape_matches_node_like_official() {
        for (input, expected) in [
            ("", ""),
            ("abc", "abc"),
            ("%41%42", "AB"),
            ("%u0041", "A"),
            ("%u20AC", "€"),
            ("%e9", "é"),
            ("%E9", "é"),
            ("%", "%"),
            ("%4", "%4"),
            ("%G1", "%G1"),
            ("%u12", "%u12"),
            ("%u12G4", "%u12G4"),
            ("%uD83D%uDE00", "😀"),
            ("a%2Bb+c", "a+b+c"),
            ("%25", "%"),
            ("%u00e9x", "éx"),
            ("100%", "100%"),
            ("%%41", "%A"),
        ] {
            assert_eq!(js_unescape(input), expected, "unescape({input:?})");
        }
    }

    /// ECMAScript `decodeURIComponent` (§19.2.6.3), as Node 24.12 answers:
    /// `None` where it throws `URIError` — a malformed escape, a truncated
    /// or invalid UTF-8 sequence, an encoded surrogate, an overlong form.
    #[test]
    fn decode_uri_component_matches_node_like_official() {
        for (input, expected) in [
            ("", Some("")),
            ("abc", Some("abc")),
            ("%41", Some("A")),
            ("%c3%a9", Some("é")),
            ("%C3%A9", Some("é")),
            ("%E2%82%AC", Some("€")),
            ("%F0%9F%98%80", Some("😀")),
            ("%", None),
            ("%4", None),
            ("%G1", None),
            ("%C3", None),
            ("%C3%28", None),
            ("%ED%A0%80", None),
            ("%C0%80", None),
            ("%FF", None),
            ("a+b", Some("a+b")),
            ("%2B%23%3F", Some("+#?")),
            ("café%20x", Some("café x")),
            ("%25", Some("%")),
            ("%00", Some("\u{0}")),
        ] {
            assert_eq!(
                decode_uri_component(input).as_deref(),
                expected,
                "decodeURIComponent({input:?})"
            );
        }
    }
}
