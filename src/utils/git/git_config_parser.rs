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

#[cfg(test)]
mod phase_tp_f_tests {
    use super::*;

    /// CC `utils/git/gitConfigParser.ts` `parseConfigString`: each expected
    /// value is what CC's function returns for the input, run under Node and
    /// Bun (identical output) — quoting and escapes, inline comments, section
    /// case, subsection escapes and case, boolean keys, the first match.
    #[test]
    fn config_values_parse_as_cc_parses_them_like_official() {
        let quoted_escapes = format!("[core]\n\thooksPath = {}\n", r#""a\"b\\c\nd\te\qf""#);
        let bare_backslashes = format!("[core]\n\thooksPath = {} ; comment\n", r"a\b\\c");
        let escaped_subsection = format!("{}\n\turl = esc\n", r#"[remote "a\"b"]"#);
        let dropped_escape = format!("{}\n\turl = dropped\n", r#"[remote "a\qb"]"#);
        let cases: Vec<(&str, &str, Option<&str>, &str, Option<&str>)> = vec![
            (
                "[core]\n\thooksPath = \"/a b/c\"  # tail\n",
                "core",
                None,
                "hooksPath",
                Some("/a b/c"),
            ),
            (
                quoted_escapes.as_str(),
                "core",
                None,
                "hookspath",
                Some("a\"b\\c\nd\teqf"),
            ),
            (
                bare_backslashes.as_str(),
                "core",
                None,
                "hooksPath",
                Some(r"a\b\c"),
            ),
            (
                "[core]\n\thooksPath = plain value   \n",
                "core",
                None,
                "hooksPath",
                Some("plain value"),
            ),
            (
                "[core]\n\thooksPath = \"  spaced  \"\n",
                "core",
                None,
                "hooksPath",
                Some("  spaced"),
            ),
            (
                "[core]\n\thooksPath = \"unterminated  \n",
                "core",
                None,
                "hooksPath",
                Some("unterminated"),
            ),
            (
                "[CORE]\n\tHooksPath = upper\n",
                "core",
                None,
                "hooksPath",
                Some("upper"),
            ),
            (
                "[remote \"Origin\"]\n\turl = cased\n[remote \"origin\"]\n\turl = lower\n",
                "remote",
                Some("origin"),
                "url",
                Some("lower"),
            ),
            (
                escaped_subsection.as_str(),
                "remote",
                Some("a\"b"),
                "url",
                Some("esc"),
            ),
            (
                dropped_escape.as_str(),
                "remote",
                Some("aqb"),
                "url",
                Some("dropped"),
            ),
            (
                "[remote \"origin\"] \n\turl = trailing-after-bracket\n",
                "remote",
                Some("origin"),
                "url",
                Some("trailing-after-bracket"),
            ),
            (
                "[core]\n\tbare\n\tbare = false\n",
                "core",
                None,
                "bare",
                Some("false"),
            ),
            ("[core]\n\tfilemode\n", "core", None, "filemode", None),
            (
                "[core]\n\thooksPath = first\n\thooksPath = second\n",
                "core",
                None,
                "hooksPath",
                Some("first"),
            ),
            (
                "[core]\n\thooksPath = first\n[core]\n\thooksPath = second\n",
                "core",
                None,
                "hooksPath",
                Some("first"),
            ),
            (
                "# [core]\n; hooksPath = x\n[core]\n  # c\n\thooksPath=y\n",
                "core",
                None,
                "hooksPath",
                Some("y"),
            ),
            (
                "[core \"sub\"]\n\thooksPath = sub\n[core]\n\thooksPath = main\n",
                "core",
                None,
                "hooksPath",
                Some("main"),
            ),
            (
                "[core]\n\thooksPath = \"a\"b\"c\"\n",
                "core",
                None,
                "hooksPath",
                Some("abc"),
            ),
            (
                "[core]\n\thooksPath =\n",
                "core",
                None,
                "hooksPath",
                Some(""),
            ),
            (
                "[core]\r\n\thooksPath = crlf\r\n",
                "core",
                None,
                "hooksPath",
                Some("crlf"),
            ),
            (
                "[core]\n\thooks_path = underscore\n",
                "core",
                None,
                "hooks_path",
                None,
            ),
        ];
        let mismatches = cases
            .iter()
            .filter_map(|(config, section, subsection, key, expected)| {
                let got = parse_config_string(config, section, *subsection, key);
                (got.as_deref() != *expected)
                    .then(|| format!("{config:?}: {got:?} != {expected:?}"))
            })
            .collect::<Vec<_>>();
        assert!(mismatches.is_empty(), "{mismatches:#?}");
    }

    /// CC `:18-30`: the file is `<gitDir>/config`; an unreadable one is
    /// `null`.
    #[test]
    fn the_value_comes_from_the_git_dirs_config_file_like_official() {
        let dir = std::env::temp_dir().join(format!(
            "cometix-tp-f-git-config-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(
            parse_git_config_value(&dir, "core", None, "hooksPath"),
            None
        );
        std::fs::write(dir.join("config"), "[core]\n\thooksPath = /h\n").unwrap();
        let value = parse_git_config_value(&dir, "core", None, "hooksPath");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(value.as_deref(), Some("/h"));
    }
}
