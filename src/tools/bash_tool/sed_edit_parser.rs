//! Parser for simple `sed -i` edit commands.
//!
//! Maps to: CC `tools/BashTool/sedEditParser.ts`.
//! This module recognizes the same simple in-place substitution shape used by
//! Claude Code's permission UI and can apply the previewed substitution without
//! shelling out when `_simulatedSedEdit` is approved.

use crate::utils::bash::shell_quote::{ParseEntry, try_parse_shell_command};
use crate::utils::string_utils::{JsTrim, is_js_whitespace};

const BACKSLASH_PLACEHOLDER: &str = "\0BACKSLASH\0";
const PLUS_PLACEHOLDER: &str = "\0PLUS\0";
const QUESTION_PLACEHOLDER: &str = "\0QUESTION\0";
const PIPE_PLACEHOLDER: &str = "\0PIPE\0";
const LPAREN_PLACEHOLDER: &str = "\0LPAREN\0";
const RPAREN_PLACEHOLDER: &str = "\0RPAREN\0";

/// Maps to: CC `SedEditInfo`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SedEditInfo {
    pub file_path: String,
    pub pattern: String,
    pub replacement: String,
    pub flags: String,
    pub extended_regex: bool,
}

/// Maps to: CC `isSedInPlaceEdit`.
pub fn is_sed_in_place_edit(command: &str) -> bool {
    parse_sed_edit_command(command).is_some()
}

/// Maps to: CC `parseSedEditCommand` (`sedEditParser.ts:49-238`).
pub fn parse_sed_edit_command(command: &str) -> Option<SedEditInfo> {
    let trimmed = command.js_trim();

    // Must start with sed: `/^\s*sed\s+/`, JS `\s`.
    let without_sed = trimmed.strip_prefix("sed")?;
    if !without_sed.starts_with(is_js_whitespace) {
        return None;
    }
    let without_sed = without_sed.js_trim_start();
    let tokens = try_parse_shell_command(without_sed, None).ok()?;

    // Extract string tokens only; glob patterns are too complex for this
    // simple parser.
    let mut args = Vec::new();
    for token in tokens {
        match token {
            ParseEntry::String(token) => args.push(token),
            ParseEntry::Glob(_) => return None,
            ParseEntry::Operator(_) | ParseEntry::Comment(_) => {}
        }
    }

    let mut has_in_place_flag = false;
    let mut extended_regex = false;
    let mut expression: Option<String> = None;
    let mut file_path: Option<String> = None;
    let mut index = 0usize;

    while index < args.len() {
        let arg = &args[index];
        if arg == "-i" || arg == "--in-place" {
            has_in_place_flag = true;
            index += 1;
            if index < args.len() {
                let next = &args[index];
                if !next.starts_with('-') && (next.is_empty() || next.starts_with('.')) {
                    index += 1;
                }
            }
            continue;
        }
        if arg.starts_with("-i") {
            has_in_place_flag = true;
            index += 1;
            continue;
        }
        if arg == "-E" || arg == "-r" || arg == "--regexp-extended" {
            extended_regex = true;
            index += 1;
            continue;
        }
        if arg == "-e" || arg == "--expression" {
            if expression.is_some() || index + 1 >= args.len() {
                return None;
            }
            expression = Some(args[index + 1].clone());
            index += 2;
            continue;
        }
        if let Some(value) = arg.strip_prefix("--expression=") {
            if expression.is_some() {
                return None;
            }
            expression = Some(value.to_string());
            index += 1;
            continue;
        }
        if arg.starts_with('-') {
            return None;
        }

        if expression.is_none() {
            expression = Some(arg.clone());
        } else if file_path.is_none() {
            file_path = Some(arg.clone());
        } else {
            return None;
        }
        index += 1;
    }

    // Must have -i flag, expression, and file path (JS truthiness: an empty
    // string is none).
    let (true, Some(expression), Some(file_path)) = (
        has_in_place_flag,
        expression.filter(|expression| !expression.is_empty()),
        file_path.filter(|file_path| !file_path.is_empty()),
    ) else {
        return None;
    };
    parse_sed_substitution_expression(&expression, file_path, extended_regex)
}

fn parse_sed_substitution_expression(
    expression: &str,
    file_path: String,
    extended_regex: bool,
) -> Option<SedEditInfo> {
    let rest = expression.strip_prefix("s/")?;
    let mut pattern = String::new();
    let mut replacement = String::new();
    let mut flags = String::new();
    let mut state = SedParseState::Pattern;
    let mut chars = rest.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '\\' {
            let next = chars.next()?;
            match state {
                SedParseState::Pattern => {
                    pattern.push(ch);
                    pattern.push(next);
                }
                SedParseState::Replacement => {
                    replacement.push(ch);
                    replacement.push(next);
                }
                SedParseState::Flags => {
                    flags.push(ch);
                    flags.push(next);
                }
            }
            continue;
        }

        if ch == '/' {
            match state {
                SedParseState::Pattern => state = SedParseState::Replacement,
                SedParseState::Replacement => state = SedParseState::Flags,
                SedParseState::Flags => return None,
            }
            continue;
        }

        match state {
            SedParseState::Pattern => pattern.push(ch),
            SedParseState::Replacement => replacement.push(ch),
            SedParseState::Flags => flags.push(ch),
        }
    }

    if state != SedParseState::Flags
        || !flags
            .chars()
            .all(|ch| matches!(ch, 'g' | 'p' | 'i' | 'm' | 'I' | 'M' | '1'..='9'))
    {
        return None;
    }

    Some(SedEditInfo {
        file_path,
        pattern,
        replacement,
        flags,
        extended_regex,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SedParseState {
    Pattern,
    Replacement,
    Flags,
}

/// Maps to: CC `sedEditParser.ts:244-322` `applySedSubstitution`.
///
/// The pattern becomes a JavaScript regex, as in CC (`new RegExp(jsPattern,
/// regexFlags)`), here a regress regex built from UTF-16 code units, and the
/// replacement a string replaceValue, so GetSubstitution expands `$&`, `$1`,
/// `$$` and the rest (`string_utils::js_regex_replace*`). A pattern that is
/// not a valid regex leaves the content unchanged. Every `.replace` in the two
/// conversion chains has a constant replacement (or the hex-salted
/// placeholder), so `str::replace` is the same.
pub fn apply_sed_substitution(content: &str, sed_info: &SedEditInfo) -> String {
    // Convert sed pattern to JavaScript regex
    let global = sed_info.flags.contains('g');
    let mut regex_flags = String::new();
    // Handle case-insensitive flag (i or I in sed)
    if sed_info.flags.contains('i') || sed_info.flags.contains('I') {
        regex_flags.push('i');
    }
    // Handle multiline flag (m or M in sed)
    if sed_info.flags.contains('m') || sed_info.flags.contains('M') {
        regex_flags.push('m');
    }

    // Convert sed pattern to JavaScript regex pattern: unescape \/ to /
    let mut js_pattern = sed_info.pattern.replace("\\/", "/");

    // In BRE mode (no -E flag), metacharacters have opposite escaping:
    // BRE: \+ means "one or more", + is literal
    // ERE/JS: + means "one or more", \+ is literal
    if !sed_info.extended_regex {
        js_pattern = js_pattern
            // Step 1: Protect literal backslashes (\\) first
            .replace("\\\\", BACKSLASH_PLACEHOLDER)
            // Step 2: Replace escaped metacharacters with placeholders
            .replace("\\+", PLUS_PLACEHOLDER)
            .replace("\\?", QUESTION_PLACEHOLDER)
            .replace("\\|", PIPE_PLACEHOLDER)
            .replace("\\(", LPAREN_PLACEHOLDER)
            .replace("\\)", RPAREN_PLACEHOLDER)
            // Step 3: Escape unescaped metacharacters (literal in BRE)
            .replace('+', "\\+")
            .replace('?', "\\?")
            .replace('|', "\\|")
            .replace('(', "\\(")
            .replace(')', "\\)")
            // Step 4: Replace placeholders with their JS equivalents
            .replace(BACKSLASH_PLACEHOLDER, "\\\\")
            .replace(PLUS_PLACEHOLDER, "+")
            .replace(QUESTION_PLACEHOLDER, "?")
            .replace(PIPE_PLACEHOLDER, "|")
            .replace(LPAREN_PLACEHOLDER, "(")
            .replace(RPAREN_PLACEHOLDER, ")");
    }

    // Unescape sed-specific escapes in the replacement, `&` becoming `$&` (the
    // match). A placeholder with a random salt keeps `\&` a literal `&`; the
    // salt is eight random bytes in hex, as CC's `randomBytes(8)`. Where CC
    // throws on a failing OS RNG, the bytes stay zero here, which only makes
    // the placeholder predictable.
    let mut salt_bytes = [0_u8; 8];
    getrandom::fill(&mut salt_bytes).ok();
    let salt = salt_bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let escaped_amp_placeholder = format!("___ESCAPED_AMPERSAND_{salt}___");
    let js_replacement = sed_info
        .replacement
        // Unescape \/ to /
        .replace("\\/", "/")
        // First escape \& to a placeholder
        .replace("\\&", &escaped_amp_placeholder)
        // Convert & to $& (full match); CC writes '$$&', which is `$&`
        .replace('&', "$&")
        // Convert placeholder back to literal &
        .replace(&escaped_amp_placeholder, "&");

    let Ok(regex) = regress::Regex::from_unicode(
        js_pattern.encode_utf16().map(u32::from),
        regex_flags.as_str(),
    ) else {
        // If regex is invalid, return original content
        return content.to_string();
    };
    if global {
        crate::utils::string_utils::js_regex_replace_all(content, &regex, &js_replacement)
    } else {
        crate::utils::string_utils::js_regex_replace(content, &regex, &js_replacement)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_sed_edit_command_extracts_official_info() {
        let info = parse_sed_edit_command(" sed -E -i.bak 's/foo+/bar/g' src/main.rs ")
            .expect("valid sed edit");
        assert_eq!(info.file_path, "src/main.rs");
        assert_eq!(info.pattern, "foo+");
        assert_eq!(info.replacement, "bar");
        assert_eq!(info.flags, "g");
        assert!(info.extended_regex);
        assert!(is_sed_in_place_edit("sed -i '' 's/old/new/' file.txt"));
    }

    #[test]
    fn parse_sed_edit_command_rejects_multi_file_or_glob_shapes() {
        assert!(parse_sed_edit_command("sed 's/a/b/' file.txt").is_none());
        assert!(parse_sed_edit_command("sed -i 's/a/b/' *.txt").is_none());
        assert!(parse_sed_edit_command("sed -i 's/a/b/' a.txt b.txt").is_none());
        assert!(parse_sed_edit_command("sed -n -i 's/a/b/' file.txt").is_none());
    }

    #[test]
    fn apply_sed_substitution_matches_official_preview_rules() {
        let info = parse_sed_edit_command("sed -i 's/foo/bar/g' file.txt").unwrap();
        assert_eq!(
            apply_sed_substitution("foo foo\nnope", &info),
            "bar bar\nnope"
        );

        let bre_info = parse_sed_edit_command("sed -i 's/fo\\+/BAR/' file.txt").unwrap();
        assert_eq!(apply_sed_substitution("foooo foo", &bre_info), "BAR foo");

        let amp_info = parse_sed_edit_command("sed -i 's/foo/[&] \\&/' file.txt").unwrap();
        assert_eq!(apply_sed_substitution("foo", &amp_info), "[foo] &");
    }

    /// Lines (1-based) of the corpus below where regress 0.12.0 departs from
    /// ECMAScript, which CC's V8 / JSC follow (see PORTING `JS string
    /// replace` and docs/JS_BUILTINS_CONSOLIDATION.md "J3b 结果"):
    /// - icase fold: without `u`, `/i` folds `ſ` and `ı` into ASCII and takes
    ///   no heed of uppercase mappings longer than one character (`ᾀ`); a
    ///   class or `\w` / `\W` folds the Kelvin sign, `Å` and others by
    ///   Unicode rules, so `[\W]` with `i` misses ASCII `k` and `s`;
    /// - u escape: without `u`, a `😀` pair becomes one code point
    ///   that never matches code units, and `\u{41}` reads as `A` instead of
    ///   `u` repeated 41 times;
    /// - quantified assertion: a quantifier on `\b` / `\B` compiles, where JS
    ///   throws and CC leaves the content as it is;
    /// - repeated name backreference: `\k<n>` over several groups named `n`
    ///   also passes on a group that did not take part;
    /// - astral group name: a name above U+FFFF, passed as code units, does
    ///   not parse.
    const REGRESS_DIVERGENCES: &[(usize, &str)] = &[
        (11, "repeated name backreference"),
        (15, "icase fold"),
        (16, "icase fold"),
        (18, "icase fold"),
        (19, "icase fold"),
        (20, "icase fold"),
        (21, "icase fold"),
        (28, "u escape"),
        (30, "u escape"),
        (31, "u escape"),
        (33, "astral group name"),
        (46, "quantified assertion"),
        (105, "u escape"),
        (1214, "quantified assertion"),
        (1434, "icase fold"),
        (1547, "u escape"),
        (1983, "quantified assertion"),
        (2003, "u escape"),
        (2149, "u escape"),
        (3002, "icase fold"),
        (3064, "icase fold"),
        (3455, "icase fold"),
        (3579, "icase fold"),
        (3899, "icase fold"),
        (4035, "icase fold"),
        (4066, "u escape"),
        (4380, "quantified assertion"),
        (4728, "u escape"),
        (5314, "icase fold"),
        (5991, "u escape"),
        (6653, "u escape"),
        (7831, "icase fold"),
        (9107, "u escape"),
        (9215, "icase fold"),
        (9938, "u escape"),
        (10240, "icase fold"),
        (10346, "icase fold"),
        (10534, "u escape, icase fold"),
        (11118, "u escape"),
        (11214, "u escape"),
        (11451, "icase fold"),
        (11503, "icase fold"),
        (11819, "u escape"),
    ];

    /// `tests/fixtures/oracles/sed-substitution-2.1.88/cases.jsonl`, written
    /// by `tests/fixtures/oracles/generators/j3b_sed_oracle.mjs` from CC's
    /// `applySedSubstitution` under Node 24 and Bun (identical): 50
    /// hand-written and 12,000 random sed infos and contents (a result with a
    /// lone surrogate recorded after `toWellFormed()`, which is what a Rust
    /// `String` holds). Every line matches except the
    /// [`REGRESS_DIVERGENCES`], which must still differ (a regress fix shows
    /// up here and shortens the list).
    #[test]
    fn apply_sed_substitution_matches_the_node_and_bun_corpus() {
        let corpus =
            include_str!("../../../tests/fixtures/oracles/sed-substitution-2.1.88/cases.jsonl");
        let mut count = 0;
        let mut mismatches = Vec::new();
        for line in corpus.lines() {
            let case: serde_json::Value = serde_json::from_str(line).expect("corpus line");
            let text = |key: &str| case[key].as_str().expect("corpus field").to_string();
            let info = SedEditInfo {
                file_path: "f".to_string(),
                pattern: text("pattern"),
                replacement: text("replacement"),
                flags: text("flags"),
                extended_regex: case["extendedRegex"].as_bool().expect("corpus flag"),
            };
            count += 1;
            if apply_sed_substitution(&text("content"), &info) != text("out") {
                mismatches.push(count);
            }
        }
        assert_eq!(count, 12_050);
        assert_eq!(
            mismatches,
            REGRESS_DIVERGENCES
                .iter()
                .map(|(line, _)| *line)
                .collect::<Vec<_>>()
        );
    }
}
