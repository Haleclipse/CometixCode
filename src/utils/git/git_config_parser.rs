//! Maps to: CC `utils/git/gitConfigParser.ts`: a lightweight parser for
//! `.git/config` files, verified (by CC) against git's `config.c`.
//!
//! - Section names: case-insensitive, alphanumeric + hyphen.
//! - Subsection names (quoted): case-sensitive, backslash escapes.
//! - Key names: case-insensitive, alphanumeric + hyphen.
//! - Values: optional quoting, inline comments (`#` or `;`), escapes.
//!
//! Synchronous where CC's reader is `async`, as the other `.git` readers in
//! [`super::git_filesystem`] are: it reads one small file.

use crate::utils::string_utils::JsTrim as _;
use std::path::Path;

/// Maps to: CC `:18-30` `parseGitConfigValue`: the first value of `key`
/// under `[section "subsection"]` in `<git_dir>/config`; `None` when the file
/// cannot be read or holds none.
pub fn parse_git_config_value(
    git_dir: &Path,
    section: &str,
    subsection: Option<&str>,
    key: &str,
) -> Option<String> {
    let bytes = std::fs::read(git_dir.join("config")).ok()?;
    parse_config_string(&String::from_utf8_lossy(&bytes), section, subsection, key)
}

/// Maps to: CC `:36-73` `parseConfigString`.
pub fn parse_config_string(
    config: &str,
    section: &str,
    subsection: Option<&str>,
    key: &str,
) -> Option<String> {
    let section_lower = section.to_lowercase();
    let key_lower = key.to_lowercase();

    let mut in_section = false;
    for line in config.split('\n') {
        let trimmed = line.js_trim();

        // Skip empty lines and comment-only lines.
        if trimmed.is_empty() || trimmed.starts_with(['#', ';']) {
            continue;
        }

        // Section header.
        if trimmed.starts_with('[') {
            in_section = matches_section_header(trimmed, &section_lower, subsection);
            continue;
        }

        if !in_section {
            continue;
        }

        // Key-value line: find the key name.
        if let Some((found_key, value)) = parse_key_value(trimmed)
            && found_key.to_lowercase() == key_lower
        {
            return Some(value);
        }
    }

    None
}

/// Maps to: CC `:78-108` `parseKeyValue`: `None` when the line holds no
/// `key = value` (a boolean key with no value included).
fn parse_key_value(line: &str) -> Option<(String, String)> {
    let chars = line.chars().collect::<Vec<_>>();
    // Read key: alphanumeric + hyphen.
    let mut i = 0;
    while i < chars.len() && is_key_char(chars[i]) {
        i += 1;
    }
    if i == 0 {
        return None;
    }
    let key = chars[..i].iter().collect::<String>();

    // Skip whitespace.
    while i < chars.len() && matches!(chars[i], ' ' | '\t') {
        i += 1;
    }

    // Must have '='.
    if i >= chars.len() || chars[i] != '=' {
        return None;
    }
    i += 1;

    // Skip whitespace after '='.
    while i < chars.len() && matches!(chars[i], ' ' | '\t') {
        i += 1;
    }

    Some((key, parse_value(&chars, i)))
}

/// Maps to: CC `:114-184` `parseValue` and `:186-192`
/// `trimTrailingWhitespace`: quoted strings, escape sequences and inline
/// comments.
fn parse_value(chars: &[char], start: usize) -> String {
    let mut result = String::new();
    let mut in_quote = false;
    let mut i = start;

    while i < chars.len() {
        let ch = chars[i];

        // Inline comments outside quotes end the value.
        if !in_quote && matches!(ch, '#' | ';') {
            break;
        }

        if ch == '"' {
            in_quote = !in_quote;
            i += 1;
            continue;
        }

        if ch == '\\' && i + 1 < chars.len() {
            let next = chars[i + 1];
            if in_quote {
                // Inside quotes: recognize escape sequences; git silently
                // drops the backslash for unknown ones.
                result.push(match next {
                    'n' => '\n',
                    't' => '\t',
                    'b' => '\u{8}',
                    other => other,
                });
                i += 2;
                continue;
            }
            // Outside quotes only `\\` is an escape; any other backslash is
            // literal.
            if next == '\\' {
                result.push('\\');
                i += 2;
                continue;
            }
        }

        result.push(ch);
        i += 1;
    }

    // Trailing whitespace of an unquoted ending is trimmed.
    if !in_quote {
        result.truncate(result.trim_end_matches([' ', '\t']).len());
    }

    result
}

/// Maps to: CC `:198-268` `matchesSectionHeader`: whether `[section]` or
/// `[section "subsection"]` matches — the section case-insensitively, the
/// subsection exactly.
fn matches_section_header(line: &str, section_lower: &str, subsection: Option<&str>) -> bool {
    let chars = line.chars().collect::<Vec<_>>();
    // `line` starts with '['.
    let mut i = 1;

    // Read section name.
    while i < chars.len() && !matches!(chars[i], ']' | ' ' | '\t' | '"') {
        i += 1;
    }
    let found_section = chars[1..i].iter().collect::<String>().to_lowercase();

    if found_section != section_lower {
        return false;
    }

    let Some(subsection) = subsection else {
        // Simple section: must end with ']'.
        return i < chars.len() && chars[i] == ']';
    };

    // Skip whitespace before the subsection quote.
    while i < chars.len() && matches!(chars[i], ' ' | '\t') {
        i += 1;
    }

    // Must have an opening quote.
    if i >= chars.len() || chars[i] != '"' {
        return false;
    }
    i += 1;

    // Read the subsection; git drops the backslash of any escape in it.
    let mut found_subsection = String::new();
    while i < chars.len() && chars[i] != '"' {
        if chars[i] == '\\' && i + 1 < chars.len() {
            found_subsection.push(chars[i + 1]);
            i += 2;
            continue;
        }
        found_subsection.push(chars[i]);
        i += 1;
    }

    // Must have a closing quote followed by ']'.
    if i >= chars.len() || chars[i] != '"' {
        return false;
    }
    i += 1;

    if i >= chars.len() || chars[i] != ']' {
        return false;
    }

    found_subsection == subsection
}

/// Maps to: CC `:270-277` `isKeyChar`.
fn is_key_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '-'
}
