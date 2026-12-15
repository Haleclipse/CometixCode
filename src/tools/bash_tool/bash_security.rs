//! Maps to: CC `tools/BashTool/bashSecurity.ts`.
//!
//! Legacy regex security checks for Bash commands. Where the tree decides
//! (CC's `TREE_SITTER_BASH` on, its shadow off) the primary gate lives in
//! `utils/bash/ast.rs`; the official build and parser-unavailable paths use
//! this source-compatible fallback. The deprecated async wrapper still delegates to
//! this function because tree-sitter quote-context divergence telemetry is
//! intentionally omitted by project policy.

use crate::utils::bash::tree_sitter_analysis::TreeSitterAnalysis;
use crate::utils::permissions::permission_result::{PermissionDecisionReason, PermissionResult};
use crate::utils::string_utils::JsTrim;
use regex::Regex;
use std::sync::LazyLock;

/// Maps to CC `HEREDOC_IN_SUBSTITUTION` (`tools/BashTool/bashSecurity.ts:12`),
/// `/\$\(.*<</`: JS `.` stops at the four line terminators.
static HEREDOC_IN_SUBSTITUTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\$\([^\n\r\u{2028}\u{2029}]*<<").expect("valid heredoc in substitution regex")
});
/// Maps to CC's `heredocPattern` in `isSafeHeredoc` and
/// `stripSafeHeredocSubstitutions` (`bashSecurity.ts:324-325`, `:524-525`),
/// `/\$\(cat[ \t]*<<(-?)[ \t]*(?:'+([A-Za-z_]\w*)'+|\\([A-Za-z_]\w*))/g`, with
/// JS's ASCII `\w`. Its matches, captures and successive positions are the
/// same under this crate's leftmost-first engine.
static SAFE_HEREDOC_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\$\(cat[ \t]*<<(-?)[ \t]*(?:'+([A-Za-z_][A-Za-z0-9_]*)'+|\\([A-Za-z_][A-Za-z0-9_]*))",
    )
    .expect("valid safe heredoc regex")
});
/// CC `/^([ \t]*)\)/` (`bashSecurity.ts:394`, `:405`) and `/^[ \t]*\)/`
/// (`:550`, `:558`).
static CLOSE_PAREN_LINE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([ \t]*)\)").expect("valid close paren line regex"));

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuoteExtraction {
    pub with_double_quotes: String,
    pub fully_unquoted: String,
    pub unquoted_keep_quote_chars: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ValidationContext {
    original_command: String,
    base_command: String,
    unquoted_content: String,
    fully_unquoted_content: String,
    fully_unquoted_pre_strip: String,
    unquoted_keep_quote_chars: String,
    /// Maps to CC `ValidationContext.treeSitter`
    /// (`tools/BashTool/bashSecurity.ts:114-116`).
    tree_sitter: Option<TreeSitterAnalysis>,
}

static CONTROL_CHAR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\x00-\x08\x0B\x0C\x0E-\x1F\x7F]").expect("valid control char regex")
});
/// A regex literal of `bashSecurity.ts`, compiled as JS compiles it
/// (`regress`, no `u` flag): `\s` is the JS whitespace set (NBSP, BOM and the
/// line separators in, NEL out), `\w`, `\d` and `\b` are ASCII, and `.` stops
/// at the four JS line terminators.
fn js_regex(pattern: &str) -> regress::Regex {
    regress::Regex::new(pattern).expect("valid bashSecurity.ts regex")
}

/// JS `regex.test(text)`.
fn js_test(regex: &regress::Regex, text: &str) -> bool {
    regex.find(text).is_some()
}

/// JS `text.replace(regex, '')` for a global `regex`.
fn js_remove_all(regex: &regress::Regex, text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut last = 0;
    for found in regex.find_iter(text) {
        output.push_str(&text[last..found.start()]);
        last = found.end();
    }
    output.push_str(&text[last..]);
    output
}

/// CC `/^\s*\t/` and `/^\s*(&&|\|\||;|>>?|<)/` (`bashSecurity.ts:250`,
/// `:273`).
static INCOMPLETE_TAB_RE: LazyLock<regress::Regex> = LazyLock::new(|| js_regex(r"^\s*\t"));
static INCOMPLETE_OPERATOR_RE: LazyLock<regress::Regex> =
    LazyLock::new(|| js_regex(r"^\s*(&&|\|\||;|>>?|<)"));
/// Maps to CC `COMMAND_SUBSTITUTION_PATTERNS`
/// (`tools/BashTool/bashSecurity.ts:16-41`). Order is load-bearing: the first
/// match wins, so it decides which message the user sees.
static COMMAND_SUBSTITUTION_PATTERNS: LazyLock<Vec<(regress::Regex, &'static str)>> =
    LazyLock::new(|| {
        [
            (r"<\(", "process substitution <()"),
            (r">\(", "process substitution >()"),
            (r"=\(", "Zsh process substitution =()"),
            (r"(?:^|[\s;&|])=[a-zA-Z_]", "Zsh equals expansion (=cmd)"),
            (r"\$\(", "$() command substitution"),
            (r"\$\{", "${} parameter substitution"),
            (r"\$\[", "$[] legacy arithmetic expansion"),
            (r"~\[", "Zsh-style parameter expansion"),
            (r"\(e:", "Zsh-style glob qualifiers"),
            (r"\(\+", "Zsh glob qualifier with command execution"),
            (
                r"\}\s*always\s*\{",
                "Zsh always block (try/always construct)",
            ),
            (r"<#", "PowerShell comment syntax"),
        ]
        .into_iter()
        .map(|(pattern, message)| (js_regex(pattern), message))
        .collect()
    });
/// CC `bashSecurity.ts:829-830`.
static DANGEROUS_VARIABLE_RES: LazyLock<[regress::Regex; 2]> = LazyLock::new(|| {
    [
        js_regex(r"[<>|]\s*\$[A-Za-z_]"),
        js_regex(r"\$[A-Za-z_][A-Za-z0-9_]*\s*[|<>]"),
    ]
});
/// CC `bashSecurity.ts:790`, `:799-801`, `:812`.
static QUOTED_SHELL_META_RE: LazyLock<regress::Regex> =
    LazyLock::new(|| js_regex(r#"(?:^|\s)["'][^"']*[;&][^"']*["'](?:\s|$)"#));
static GLOB_META_RES: LazyLock<[regress::Regex; 3]> = LazyLock::new(|| {
    [
        js_regex(r#"-name\s+["'][^"']*[;|&][^"']*["']"#),
        js_regex(r#"-path\s+["'][^"']*[;|&][^"']*["']"#),
        js_regex(r#"-iname\s+["'][^"']*[;|&][^"']*["']"#),
    ]
});
static REGEX_META_RE: LazyLock<regress::Regex> =
    LazyLock::new(|| js_regex(r#"-regex\s+["'][^"']*[;&][^"']*["']"#));
/// CC `bashSecurity.ts:749`, `:765`.
static JQ_SYSTEM_FUNCTION_RE: LazyLock<regress::Regex> =
    LazyLock::new(|| js_regex(r"\bsystem\s*\("));
static JQ_FILE_ARGUMENT_RE: LazyLock<regress::Regex> = LazyLock::new(|| {
    js_regex(r"(?:^|\s)(?:-f\b|--from-file|--rawfile|--slurpfile|-L\b|--library-path)")
});
/// CC `bashSecurity.ts:1023`.
static IFS_INJECTION_RE: LazyLock<regress::Regex> =
    LazyLock::new(|| js_regex(r"\$IFS|\$\{[^}]*IFS"));
/// CC `bashSecurity.ts:1051`.
static PROC_ENVIRON_RE: LazyLock<regress::Regex> =
    LazyLock::new(|| js_regex(r"\/proc\/.*\/environ"));
/// Maps to CC `UNICODE_WS_RE` (`tools/BashTool/bashSecurity.ts:1899-1900`),
/// character for character: Unicode whitespace that shell-quote splits words
/// on but bash keeps as word content. TAB, VT, FF, NEL and the ASCII line
/// breaks are not in the class.
static UNICODE_WS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"[\u{00A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}]",
    )
    .expect("valid unicode whitespace regex")
});
/// CC `/\S(?<!\$\{)#/` (`bashSecurity.ts:1948`, `:1950`).
static MID_WORD_HASH_RE: LazyLock<regress::Regex> = LazyLock::new(|| js_regex(r"\S(?<!\$\{)#"));
/// CC `/^[A-Za-z_]\w*=/` (`bashSecurity.ts:2205`), with JS's ASCII `\w`.
static ENV_ASSIGNMENT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*=").expect("valid env assignment regex"));
const ZSH_DANGEROUS_COMMANDS: &[&str] = &[
    "zmodload", "emulate", "sysopen", "sysread", "syswrite", "sysseek", "zpty", "ztcp", "zsocket",
    "mapfile", "zf_rm", "zf_mv", "zf_ln", "zf_chmod", "zf_chown", "zf_mkdir", "zf_rmdir",
    "zf_chgrp",
];

/// Maps to CC local `extractQuotedContent(command, isJq)`.
pub fn extract_quoted_content(command: &str, is_jq: bool) -> QuoteExtraction {
    let mut with_double_quotes = String::new();
    let mut fully_unquoted = String::new();
    let mut unquoted_keep_quote_chars = String::new();
    let mut in_single_quote = false;
    let mut in_double_quote = false;
    let mut escaped = false;

    for ch in command.chars() {
        if escaped {
            escaped = false;
            if !in_single_quote {
                with_double_quotes.push(ch);
            }
            if !in_single_quote && !in_double_quote {
                fully_unquoted.push(ch);
                unquoted_keep_quote_chars.push(ch);
            }
            continue;
        }
        if ch == '\\' && !in_single_quote {
            escaped = true;
            if !in_single_quote {
                with_double_quotes.push(ch);
            }
            if !in_single_quote && !in_double_quote {
                fully_unquoted.push(ch);
                unquoted_keep_quote_chars.push(ch);
            }
            continue;
        }
        if ch == '\'' && !in_double_quote {
            in_single_quote = !in_single_quote;
            unquoted_keep_quote_chars.push(ch);
            continue;
        }
        if ch == '"' && !in_single_quote {
            in_double_quote = !in_double_quote;
            unquoted_keep_quote_chars.push(ch);
            if !is_jq {
                continue;
            }
        }
        if !in_single_quote {
            with_double_quotes.push(ch);
        }
        if !in_single_quote && !in_double_quote {
            fully_unquoted.push(ch);
            unquoted_keep_quote_chars.push(ch);
        }
    }

    QuoteExtraction {
        with_double_quotes,
        fully_unquoted,
        unquoted_keep_quote_chars,
    }
}

/// Maps to CC local `stripSafeRedirections(content)` (`bashSecurity.ts:176-188`):
/// `2>&1` and `/dev/null` redirections removed, each only where a JS
/// whitespace character or the end follows (a look-ahead, so that character
/// stays).
pub fn strip_safe_redirections(content: &str) -> String {
    static STRIPPED: LazyLock<[regress::Regex; 3]> = LazyLock::new(|| {
        [
            js_regex(r"\s+2\s*>&\s*1(?=\s|$)"),
            js_regex(r"[012]?\s*>\s*\/dev\/null(?=\s|$)"),
            js_regex(r"\s*<\s*\/dev\/null(?=\s|$)"),
        ]
    });
    STRIPPED.iter().fold(content.to_string(), |value, regex| {
        js_remove_all(regex, &value)
    })
}

/// Maps to CC local `hasUnescapedChar(content, char)`.
pub fn has_unescaped_char(content: &str, target: char) -> bool {
    let mut chars = content.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            let _ = chars.next();
            continue;
        }
        if ch == target {
            return true;
        }
    }
    false
}

/// Maps to CC `stripSafeHeredocSubstitutions(command)`
/// (`tools/BashTool/bashSecurity.ts:521-578`). The ranges are found with byte
/// offsets, each a character boundary naming the same character as CC's
/// UTF-16 index. CC then cuts them back to front with no nesting check, so a
/// nested range is cut from the already shortened string with its stale
/// index; that cut is done on UTF-16 code units, as JS slices. A cut inside a
/// surrogate pair leaves a lone surrogate in JS and U+FFFD here.
pub fn strip_safe_heredoc_substitutions(command: &str) -> Option<String> {
    if !HEREDOC_IN_SUBSTITUTION.is_match(command) {
        return None;
    }

    let mut found = false;
    let mut ranges = Vec::new();
    for captures in SAFE_HEREDOC_PATTERN.captures_iter(command) {
        let heredoc = captures.get(0).expect("group 0 is the whole match");
        if heredoc.start() > 0 && command.as_bytes()[heredoc.start() - 1] == b'\\' {
            continue;
        }
        let Some(delimiter) = captures.get(2).or_else(|| captures.get(3)) else {
            continue;
        };
        let delimiter = delimiter.as_str();
        let is_dash = captures.get(1).is_some_and(|dash| dash.as_str() == "-");
        let operator_end = heredoc.end();

        let after_operator = &command[operator_end..];
        let Some(open_line_end) = after_operator.find('\n') else {
            continue;
        };
        if !after_operator[..open_line_end]
            .chars()
            .all(|character| matches!(character, ' ' | '\t'))
        {
            continue;
        }

        let body_start = operator_end + open_line_end + 1;
        let body_lines = command[body_start..].split('\n').collect::<Vec<_>>();
        for (index, raw_line) in body_lines.iter().enumerate() {
            let line = if is_dash {
                raw_line.trim_start_matches('\t')
            } else {
                raw_line
            };
            let Some(after) = line.strip_prefix(delimiter) else {
                continue;
            };
            let mut close_pos = None;
            if CLOSE_PAREN_LINE_RE.is_match(after) {
                let line_start = body_start
                    + body_lines[..index].join("\n").len()
                    + if index > 0 { 1 } else { 0 };
                close_pos = command[line_start..]
                    .find(')')
                    .map(|offset| line_start + offset);
            } else if after.is_empty()
                && let Some(next_line) = body_lines.get(index + 1)
                && CLOSE_PAREN_LINE_RE.is_match(next_line)
            {
                let next_line_start = body_start + body_lines[..index + 1].join("\n").len() + 1;
                close_pos = command[next_line_start..]
                    .find(')')
                    .map(|offset| next_line_start + offset);
            }
            if let Some(close_pos) = close_pos {
                ranges.push((heredoc.start(), close_pos + 1));
                found = true;
            }
            break;
        }
    }
    if !found {
        return None;
    }

    let utf16_index = |byte: usize| command[..byte].encode_utf16().count();
    let mut result = command.encode_utf16().collect::<Vec<_>>();
    for &(start, end) in ranges.iter().rev() {
        // JS `slice` clamps both indices to the current length.
        let start = utf16_index(start).min(result.len());
        let end = utf16_index(end).min(result.len());
        result = [&result[..start], &result[end..]].concat();
    }
    Some(String::from_utf16_lossy(&result))
}

/// Maps to CC `hasSafeHeredocSubstitution(command)`.
pub fn has_safe_heredoc_substitution(command: &str) -> bool {
    strip_safe_heredoc_substitutions(command).is_some()
}

/// Maps to CC `bashCommandIsSafe_DEPRECATED(command)`.
pub fn bash_command_is_safe_deprecated(command: &str) -> PermissionResult {
    if CONTROL_CHAR_RE.is_match(command) {
        return mark_misparsing(ask(
            "Command contains non-printable control characters that could be used to bypass security checks",
        ));
    }
    if crate::utils::bash::shell_quote::has_shell_quote_single_quote_bug(command) {
        return mark_misparsing(ask(
            "Command contains single-quoted backslash pattern that could bypass security checks",
        ));
    }
    // CC `:2286-2293`: only quoted or escaped heredocs, whose bodies bash does
    // not expand, are hidden from the validators.
    let processed_command =
        crate::utils::bash::heredoc::extract_heredocs(command, true).processed_command;
    let base_command = command.split(' ').next().unwrap_or_default().to_string();
    let quote = extract_quoted_content(&processed_command, base_command == "jq");
    let context = ValidationContext {
        original_command: command.to_string(),
        base_command,
        unquoted_content: quote.with_double_quotes,
        fully_unquoted_content: strip_safe_redirections(&quote.fully_unquoted),
        fully_unquoted_pre_strip: quote.fully_unquoted,
        unquoted_keep_quote_chars: quote.unquoted_keep_quote_chars,
        tree_sitter: None,
    };

    run_security_validators(&context)
}

/// Maps to CC `bashCommandIsSafeAsync_DEPRECATED(command)`
/// (`tools/BashTool/bashSecurity.ts:2426-2592`): with a tree from
/// `ParsedCommand.parse` (only with `TREE_SITTER_BASH`), the validators run on the
/// tree's quote context; otherwise this is [`bash_command_is_safe_deprecated`].
/// CC awaits only `ParsedCommand.parse`, which is synchronous here, so this
/// is too. The quote-context divergence telemetry is omitted (analytics is
/// out of scope).
pub fn bash_command_is_safe_async_deprecated(command: &str) -> PermissionResult {
    let parsed = crate::utils::bash::parsed_command::ParsedCommand::parse(command);
    let Some(analysis) = parsed
        .as_ref()
        .and_then(|parsed| parsed.get_tree_sitter_analysis())
        .cloned()
    else {
        return bash_command_is_safe_deprecated(command);
    };

    if CONTROL_CHAR_RE.is_match(command) {
        return mark_misparsing(ask(
            "Command contains non-printable control characters that could be used to bypass security checks",
        ));
    }
    if crate::utils::bash::shell_quote::has_shell_quote_single_quote_bug(command) {
        return mark_misparsing(ask(
            "Command contains single-quoted backslash pattern that could bypass security checks",
        ));
    }

    let base_command = command.split(' ').next().unwrap_or_default().to_string();
    let quote = analysis.quote_context.clone();
    let context = ValidationContext {
        original_command: command.to_string(),
        base_command,
        unquoted_content: quote.with_double_quotes,
        fully_unquoted_content: strip_safe_redirections(&quote.fully_unquoted),
        fully_unquoted_pre_strip: quote.fully_unquoted,
        unquoted_keep_quote_chars: quote.unquoted_keep_quote_chars,
        tree_sitter: Some(analysis),
    };

    run_security_validators(&context)
}

fn run_security_validators(context: &ValidationContext) -> PermissionResult {
    for validator in [
        validate_empty,
        validate_incomplete_commands,
        validate_safe_command_substitution,
        validate_git_commit,
    ] {
        let result = validator(context);
        if matches!(result, PermissionResult::Allow { .. }) {
            return passthrough(match result {
                PermissionResult::Allow {
                    decision_reason: Some(PermissionDecisionReason::Other { reason }),
                    ..
                } => reason,
                _ => "Command allowed".to_string(),
            });
        }
        if !matches!(result, PermissionResult::Passthrough { .. }) {
            return mark_misparsing(result);
        }
    }

    // CC `:2343-2378`: the validators in order, each with whether it is in
    // `nonMisparsingValidators` (newlines and redirections, whose asks are
    // deferred and carry no misparsing flag).
    type Validator = fn(&ValidationContext) -> PermissionResult;
    let validators: [(Validator, bool); 19] = [
        (validate_jq_command, false),
        (validate_obfuscated_flags, false),
        (validate_shell_metacharacters, false),
        (validate_dangerous_variables, false),
        (validate_comment_quote_desync, false),
        (validate_quoted_newline, false),
        (validate_carriage_return, false),
        (validate_newlines, true),
        (validate_ifs_injection, false),
        (validate_proc_environ_access, false),
        (validate_dangerous_patterns, false),
        (validate_redirections, true),
        (validate_backslash_escaped_whitespace, false),
        (validate_backslash_escaped_operators, false),
        (validate_unicode_whitespace, false),
        (validate_mid_word_hash, false),
        (validate_brace_expansion, false),
        (validate_zsh_dangerous_commands, false),
        (validate_malformed_token_injection, false),
    ];

    let mut deferred_non_misparsing = None;
    for (validator, non_misparsing) in validators {
        let result = validator(context);
        if matches!(result, PermissionResult::Ask { .. }) {
            if non_misparsing {
                if deferred_non_misparsing.is_none() {
                    deferred_non_misparsing = Some(result);
                }
                continue;
            }
            return mark_misparsing(result);
        }
    }
    deferred_non_misparsing
        .unwrap_or_else(|| passthrough("Command passed all security checks".to_string()))
}

/// Maps to CC `validateEmpty` (`bashSecurity.ts:233-242`), JS `trim`.
fn validate_empty(context: &ValidationContext) -> PermissionResult {
    if context.original_command.js_trim().is_empty() {
        return PermissionResult::Allow {
            updated_input: Some(serde_json::json!({"command": context.original_command})),
            user_modified: None,
            decision_reason: Some(PermissionDecisionReason::Other {
                reason: "Empty command is safe".to_string(),
            }),
            tool_use_id: None,
            accept_feedback: None,
            content_blocks: Vec::new(),
        };
    }
    passthrough("Command is not empty".to_string())
}

/// Maps to CC `validateIncompleteCommands` (`bashSecurity.ts:244-286`).
fn validate_incomplete_commands(context: &ValidationContext) -> PermissionResult {
    let trimmed = context.original_command.js_trim();
    if js_test(&INCOMPLETE_TAB_RE, &context.original_command) {
        return ask("Command appears to be an incomplete fragment (starts with tab)");
    }
    if trimmed.starts_with('-') {
        return ask("Command appears to be an incomplete fragment (starts with flags)");
    }
    if js_test(&INCOMPLETE_OPERATOR_RE, &context.original_command) {
        return ask("Command appears to be a continuation line (starts with operator)");
    }
    passthrough("Command appears complete".to_string())
}

/// Maps to CC `isSafeHeredoc(command)` (`tools/BashTool/bashSecurity.ts:317-514`):
/// the early allow that lets `bashCommandIsSafe` skip every later validator.
/// Positions are byte offsets where CC's are UTF-16 code units; each is a
/// character boundary naming the same character, the comparisons keep their
/// order, and the ranges are cut only once nested ones are rejected, so the
/// cuts are the same.
fn is_safe_heredoc(command: &str) -> bool {
    if !HEREDOC_IN_SUBSTITUTION.is_match(command) {
        return false;
    }

    struct HeredocMatch<'a> {
        start: usize,
        operator_end: usize,
        delimiter: &'a str,
        is_dash: bool,
    }
    let mut safe_heredocs = Vec::new();
    for captures in SAFE_HEREDOC_PATTERN.captures_iter(command) {
        let heredoc = captures.get(0).expect("group 0 is the whole match");
        if let Some(delimiter) = captures.get(2).or_else(|| captures.get(3)) {
            safe_heredocs.push(HeredocMatch {
                start: heredoc.start(),
                operator_end: heredoc.end(),
                delimiter: delimiter.as_str(),
                is_dash: captures.get(1).is_some_and(|dash| dash.as_str() == "-"),
            });
        }
    }
    if safe_heredocs.is_empty() {
        return false;
    }

    // CC `:359-437`: the first line that closes the heredoc decides, as in
    // bash.
    let mut verified = Vec::new();
    for HeredocMatch {
        start,
        operator_end,
        delimiter,
        is_dash,
    } in safe_heredocs
    {
        let after_operator = &command[operator_end..];
        let Some(open_line_end) = after_operator.find('\n') else {
            return false;
        };
        if !after_operator[..open_line_end]
            .chars()
            .all(|character| matches!(character, ' ' | '\t'))
        {
            return false;
        }

        let body_start = operator_end + open_line_end + 1;
        let body_lines = command[body_start..].split('\n').collect::<Vec<_>>();
        let mut closing = None;
        for (index, raw_line) in body_lines.iter().enumerate() {
            let line = if is_dash {
                raw_line.trim_start_matches('\t')
            } else {
                raw_line
            };

            // Form 1: the delimiter alone, `)` starting the next line.
            if line == delimiter {
                let Some(next_line) = body_lines.get(index + 1) else {
                    return false;
                };
                let Some(paren) = CLOSE_PAREN_LINE_RE.captures(next_line) else {
                    return false;
                };
                closing = Some((index + 1, paren[1].len()));
                break;
            }

            // Form 2: `DELIM)` on one line.
            if let Some(after_delim) = line.strip_prefix(delimiter) {
                if let Some(paren) = CLOSE_PAREN_LINE_RE.captures(after_delim) {
                    let tab_prefix = raw_line.len() - line.len();
                    closing = Some((index, tab_prefix + delimiter.len() + paren[1].len()));
                    break;
                }
                // CC `:421`: an early closure is ambiguous.
                if after_delim.starts_with([')', '}', '`', '|', '&', ';', '(', '<', '>']) {
                    return false;
                }
            }
        }
        let Some((close_paren_line_idx, close_paren_col_idx)) = closing else {
            return false;
        };

        let mut end_pos = body_start;
        for line in &body_lines[..close_paren_line_idx] {
            end_pos += line.len() + 1;
        }
        end_pos += close_paren_col_idx + 1;
        verified.push((start, end_pos));
    }

    // CC `:450-457`: a nested match is literal text in the outer body.
    for (outer_index, &(outer_start, outer_end)) in verified.iter().enumerate() {
        for (inner_index, &(inner_start, _)) in verified.iter().enumerate() {
            if inner_index == outer_index {
                continue;
            }
            if inner_start > outer_start && inner_start < outer_end {
                return false;
            }
        }
    }

    // CC `:461-465`: back to front, so earlier indices stay valid.
    let mut sorted_verified = verified.clone();
    sorted_verified.sort_by(|a, b| b.0.cmp(&a.0));
    let mut remaining = command.to_string();
    for (start, end) in sorted_verified {
        remaining.replace_range(start..end, "");
    }

    // CC `:478-490`: the substitution must not be the command name.
    if !remaining.js_trim().is_empty() {
        let first_heredoc_start = verified
            .iter()
            .map(|(start, _)| *start)
            .min()
            .expect("verified is not empty");
        if command[..first_heredoc_start].js_trim().is_empty() {
            return false;
        }
    }

    // CC `:500`: explicit ASCII space and tab, not `\s`.
    static SAFE_REMAINDER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^[a-zA-Z0-9 \t"'.\-/_@=,:+~]*$"#).expect("valid safe heredoc remainder regex")
    });
    if !SAFE_REMAINDER.is_match(&remaining) {
        return false;
    }

    // CC `:510-511`.
    matches!(
        bash_command_is_safe_deprecated(&remaining),
        PermissionResult::Passthrough { .. }
    )
}

/// Maps to CC `validateSafeCommandSubstitution(context)`
/// (`tools/BashTool/bashSecurity.ts:585-610`).
fn validate_safe_command_substitution(context: &ValidationContext) -> PermissionResult {
    if !HEREDOC_IN_SUBSTITUTION.is_match(&context.original_command) {
        return passthrough("No heredoc in substitution".to_string());
    }
    if is_safe_heredoc(&context.original_command) {
        return PermissionResult::Allow {
            updated_input: Some(serde_json::json!({"command": context.original_command})),
            user_modified: None,
            decision_reason: Some(PermissionDecisionReason::Other {
                reason: "Safe command substitution: cat with quoted/escaped heredoc delimiter"
                    .to_string(),
            }),
            tool_use_id: None,
            accept_feedback: None,
            content_blocks: Vec::new(),
        };
    }
    passthrough("Command substitution needs validation".to_string())
}

/// Maps to CC `validateGitCommit` (`bashSecurity.ts:612-740`), an early
/// validator: a `git commit` whose `-m` message is a plain quoted string, with
/// no shell operator or unquoted redirection after it, allows (and so skips
/// every later validator); command substitution in a double-quoted message,
/// or a message that starts with `-`, asks.
fn validate_git_commit(context: &ValidationContext) -> PermissionResult {
    static GIT_COMMIT_RE: LazyLock<regress::Regex> =
        LazyLock::new(|| js_regex(r"^git\s+commit\s+"));
    static MESSAGE_RE: LazyLock<regress::Regex> = LazyLock::new(|| {
        js_regex(r#"^git[ \t]+commit[ \t]+[^;&|`$<>()\n\r]*?-m[ \t]+(["'])([\s\S]*?)\1(.*)$"#)
    });
    static SUBSTITUTION_RE: LazyLock<regress::Regex> = LazyLock::new(|| js_regex(r"\$\(|`|\$\{"));
    static REMAINDER_META_RE: LazyLock<regress::Regex> =
        LazyLock::new(|| js_regex(r"[;|&()`]|\$\(|\$\{"));

    let command = &context.original_command;
    if context.base_command != "git" || !js_test(&GIT_COMMIT_RE, command) {
        return passthrough("Not a git commit");
    }
    if command.contains('\\') {
        return passthrough("Git commit contains backslash, needs full validation");
    }
    let Some(found) = MESSAGE_RE.find(command) else {
        return passthrough("Git commit needs validation");
    };
    let group = |index| {
        found
            .group(index)
            .map(|range| &command[range])
            .unwrap_or_default()
    };
    let (quote, message_content, remainder) = (group(1), group(2), group(3));

    if quote == "\"" && !message_content.is_empty() && js_test(&SUBSTITUTION_RE, message_content) {
        return ask("Git commit message contains command substitution patterns");
    }
    if !remainder.is_empty() && js_test(&REMAINDER_META_RE, remainder) {
        return passthrough("Git commit remainder contains shell metacharacters");
    }
    if !remainder.is_empty() {
        // `:693-707`: quotes toggled without backslash handling; the command
        // has no backslash by now.
        let mut unquoted = String::new();
        let mut in_single_quote = false;
        let mut in_double_quote = false;
        for character in remainder.chars() {
            if character == '\'' && !in_double_quote {
                in_single_quote = !in_single_quote;
                continue;
            }
            if character == '"' && !in_single_quote {
                in_double_quote = !in_double_quote;
                continue;
            }
            if !in_single_quote && !in_double_quote {
                unquoted.push(character);
            }
        }
        if unquoted.contains(['<', '>']) {
            return passthrough("Git commit remainder contains unquoted redirect operator");
        }
    }
    if message_content.starts_with('-') {
        return ask("Command contains quoted characters in flag names");
    }
    PermissionResult::Allow {
        updated_input: Some(serde_json::json!({ "command": command })),
        user_modified: None,
        decision_reason: Some(PermissionDecisionReason::Other {
            reason: "Git commit with simple quoted message is allowed".to_string(),
        }),
        tool_use_id: None,
        accept_feedback: None,
        content_blocks: Vec::new(),
    }
}

/// Maps to CC `validateJqCommand` (`bashSecurity.ts:742-781`). The base
/// command is `jq`, so `substring(3)` drops `jq ` (ASCII).
fn validate_jq_command(context: &ValidationContext) -> PermissionResult {
    if context.base_command != "jq" {
        return passthrough("Not jq".to_string());
    }
    if js_test(&JQ_SYSTEM_FUNCTION_RE, &context.original_command) {
        return ask("jq command contains system() function which executes arbitrary commands");
    }
    let after_jq = context
        .original_command
        .get(3..)
        .unwrap_or_default()
        .js_trim();
    if js_test(&JQ_FILE_ARGUMENT_RE, after_jq) {
        return ask(
            "jq command contains dangerous flags that could execute code or read arbitrary files",
        );
    }
    passthrough("jq command is safe".to_string())
}

/// Maps to: CC `bashSecurity.ts:1130-1514` `validateObfuscatedFlags`, a
/// misparsing check (it is not in `nonMisparsingValidators`, `:2343-2346`).
/// CC indexes `originalCommand` by UTF-16 code unit; walking characters gives
/// the same answers, as every character it tests is ASCII or JS whitespace
/// (BMP) and a surrogate tests as nothing. JS `\s` is `is_js_whitespace` /
/// `JS_WHITESPACE_CLASS`.
fn validate_obfuscated_flags(context: &ValidationContext) -> PermissionResult {
    use crate::utils::string_utils::{JS_WHITESPACE_CLASS, is_js_whitespace};
    static ANSI_C_QUOTING: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\$'[^']*'").expect("valid ANSI-C quoting regex"));
    static LOCALE_QUOTING: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\$"[^"]*""#).expect("valid locale quoting regex"));
    static EMPTY_SPECIAL_QUOTES_DASH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r#"\$['"]{{2}}[{JS_WHITESPACE_CLASS}]*-"#))
            .expect("valid empty special quotes regex")
    });
    static EMPTY_QUOTES_DASH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r#"(?:^|[{JS_WHITESPACE_CLASS}])(?:''|"")+[{JS_WHITESPACE_CLASS}]*-"#
        ))
        .expect("valid empty quotes regex")
    });
    static EMPTY_PAIR_QUOTED_DASH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?:""|'')+['"]-"#).expect("valid empty pair quoted dash regex")
    });
    static QUOTE_RUN_AT_WORD_START: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r#"(?:^|[{JS_WHITESPACE_CLASS}])['"]{{3,}}"#))
            .expect("valid quote run regex")
    });
    static SPACE_QUOTE_DASH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r#"[{JS_WHITESPACE_CLASS}]['"`]-"#))
            .expect("valid space quote dash regex")
    });
    static TWO_QUOTES_DASH: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"['"`]{2}-"#).expect("valid two quotes dash regex"));

    let original_command = &context.original_command;
    let base_command = &context.base_command;

    // Echo is safe for obfuscated flags, BUT only for simple echo commands.
    // For compound commands (with |, &, ;), the dangerous ANSI-C quoting
    // might be after the operator.
    let has_shell_operators = original_command.contains(['|', '&', ';']);
    if base_command == "echo" && !has_shell_operators {
        return passthrough("echo command is safe and has no dangerous flags");
    }

    // 1. Block ANSI-C quoting ($'...') - can encode any character via escape sequences
    if ANSI_C_QUOTING.is_match(original_command) {
        return ask("Command contains ANSI-C quoting which can hide characters");
    }

    // 2. Block locale quoting ($"...") - can also use escape sequences
    if LOCALE_QUOTING.is_match(original_command) {
        return ask("Command contains locale quoting which can hide characters");
    }

    // 3. Block empty ANSI-C or locale quotes followed by dash: $''-exec or $""-exec
    if EMPTY_SPECIAL_QUOTES_DASH.is_match(original_command) {
        return ask("Command contains empty special quotes before dash (potential bypass)");
    }

    // 4. Block ANY sequence of empty quotes followed by dash: ''-  ""-  ''""-  …
    if EMPTY_QUOTES_DASH.is_match(original_command) {
        return ask("Command contains empty quotes before dash (potential bypass)");
    }

    // 4b. Homogeneous empty quote pair(s) immediately adjacent to a quoted
    // dash: `"""-f"` concatenates to `-f` in bash. Position-agnostic.
    if EMPTY_PAIR_QUOTED_DASH.is_match(original_command) {
        return ask(
            "Command contains empty quote pair adjacent to quoted dash (potential flag obfuscation)",
        );
    }

    // 4c. 3+ consecutive quotes at word start even without an immediate dash.
    if QUOTE_RUN_AT_WORD_START.is_match(original_command) {
        return ask(
            "Command contains consecutive quote characters at word start (potential obfuscation)",
        );
    }

    let command = original_command.chars().collect::<Vec<_>>();
    let is_quote = |character: char| matches!(character, '\'' | '"' | '`');
    // `/^-+$/`.
    let only_dashes = |text: &[char]| !text.is_empty() && text.iter().all(|c| *c == '-');
    // `/^-+[a-zA-Z0-9$`]/`.
    let dashes_then_flag_char = |text: &[char]| {
        let dashes = text.iter().take_while(|c| **c == '-').count();
        dashes > 0
            && text
                .get(dashes)
                .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '$' | '`'))
    };
    // `FLAG_CONTINUATION_CHARS`, `/[a-zA-Z0-9\\${`-]/`.
    let flag_continuation =
        |c: char| c.is_ascii_alphanumeric() || matches!(c, '\\' | '$' | '{' | '`' | '-');

    // Track quote state to avoid false positives for flags inside quoted strings
    let mut in_single_quote = false;
    let mut in_double_quote = false;
    let mut escaped = false;

    let mut i = 0usize;
    while i + 1 < command.len() {
        let current_char = command[i];
        let next_char = command[i + 1];

        if escaped {
            escaped = false;
            i += 1;
            continue;
        }

        // Only treat backslash as escape OUTSIDE single quotes.
        if current_char == '\\' && !in_single_quote {
            escaped = true;
            i += 1;
            continue;
        }

        if current_char == '\'' && !in_double_quote {
            in_single_quote = !in_single_quote;
            i += 1;
            continue;
        }

        if current_char == '"' && !in_single_quote {
            in_double_quote = !in_double_quote;
            i += 1;
            continue;
        }

        // Only look for flags when not inside quoted strings
        if in_single_quote || in_double_quote {
            i += 1;
            continue;
        }

        // Whitespace followed by a quote that contains a dash.
        if is_js_whitespace(current_char) && is_quote(next_char) {
            let quote_char = next_char;
            let mut j = i + 2;
            let mut inside_quote = Vec::new();
            while j < command.len() && command[j] != quote_char {
                inside_quote.push(command[j]);
                j += 1;
            }

            let char_after_quote = command.get(j + 1).copied();
            let has_flag_chars_inside = dashes_then_flag_char(&inside_quote);
            let has_flag_chars_continuing =
                only_dashes(&inside_quote) && char_after_quote.is_some_and(flag_continuation);
            // Adjacent quote chaining: "-""exec", "-""-"exec, """-"exec.
            let has_flag_chars_in_next_quote = (inside_quote.is_empty()
                || only_dashes(&inside_quote))
                && char_after_quote.is_some_and(is_quote)
                && {
                    let mut pos = j + 1;
                    let mut combined_content = inside_quote.clone();
                    let mut found = None;
                    while pos < command.len() && is_quote(command[pos]) {
                        let seg_quote = command[pos];
                        let mut end = pos + 1;
                        while end < command.len() && command[end] != seg_quote {
                            end += 1;
                        }
                        let segment = &command[pos + 1..end];
                        let prior_content = combined_content.clone();
                        combined_content.extend_from_slice(segment);

                        if dashes_then_flag_char(&combined_content) {
                            found = Some(true);
                            break;
                        }
                        if only_dashes(&prior_content)
                            && segment
                                .iter()
                                .any(|c| c.is_ascii_alphanumeric() || matches!(c, '$' | '`'))
                        {
                            found = Some(true);
                            break;
                        }

                        if end >= command.len() {
                            break; // Unclosed quote
                        }
                        pos = end + 1;
                    }
                    found.unwrap_or_else(|| {
                        // Also check the unquoted char at the end of the chain
                        if pos < command.len() && flag_continuation(command[pos]) {
                            if only_dashes(&combined_content) || combined_content.is_empty() {
                                let next_char = command[pos];
                                if next_char == '-' {
                                    return true;
                                }
                                if (next_char.is_ascii_alphanumeric()
                                    || matches!(next_char, '\\' | '$' | '{' | '`'))
                                    && !combined_content.is_empty()
                                {
                                    return true;
                                }
                            }
                            if combined_content.first() == Some(&'-') {
                                return true;
                            }
                        }
                        false
                    })
                };
            if j < command.len()
                && command[j] == quote_char
                && (has_flag_chars_inside
                    || has_flag_chars_continuing
                    || has_flag_chars_in_next_quote)
            {
                return ask("Command contains quoted characters in flag names");
            }
        }

        // Whitespace followed by dash - this starts a flag
        if is_js_whitespace(current_char) && next_char == '-' {
            let mut j = i + 1;
            let mut flag_content = String::new();
            while j < command.len() {
                let flag_char = command[j];
                // End flag content once we hit whitespace or an equals sign
                if is_js_whitespace(flag_char) || flag_char == '=' {
                    break;
                }
                // End flag collection at a quote followed by a non-flag character.
                if is_quote(flag_char) {
                    // Special case for cut -d flag: the delimiter value can be quoted
                    if base_command == "cut" && flag_content == "-d" {
                        break;
                    }
                    if let Some(next_flag_char) = command.get(j + 1)
                        && !(next_flag_char.is_ascii_alphanumeric()
                            || matches!(next_flag_char, '_' | '\'' | '"' | '-'))
                    {
                        break;
                    }
                }
                flag_content.push(flag_char);
                j += 1;
            }

            if flag_content.contains(['"', '\'']) {
                return ask("Command contains quoted characters in flag names");
            }
        }

        i += 1;
    }

    // Flags that start with quotes: "--"output, '-'-output, etc.
    if SPACE_QUOTE_DASH.is_match(&context.fully_unquoted_content) {
        return ask("Command contains quoted characters in flag names");
    }

    // Cases like ""--output
    if TWO_QUOTES_DASH.is_match(&context.fully_unquoted_content) {
        return ask("Command contains quoted characters in flag names");
    }

    passthrough("No obfuscated flags detected")
}

/// Maps to CC `validateShellMetacharacters` (`bashSecurity.ts:783-821`).
fn validate_shell_metacharacters(context: &ValidationContext) -> PermissionResult {
    let message = "Command contains shell metacharacters (;, |, or &) in arguments";
    let content = &context.unquoted_content;
    if js_test(&QUOTED_SHELL_META_RE, content)
        || GLOB_META_RES.iter().any(|regex| js_test(regex, content))
        || js_test(&REGEX_META_RE, content)
    {
        return ask(message);
    }
    passthrough("No metacharacters".to_string())
}

/// Maps to CC `validateDangerousVariables` (`bashSecurity.ts:823-844`).
fn validate_dangerous_variables(context: &ValidationContext) -> PermissionResult {
    if DANGEROUS_VARIABLE_RES
        .iter()
        .any(|regex| js_test(regex, &context.fully_unquoted_content))
    {
        return ask("Command contains variables in dangerous contexts (redirections or pipes)");
    }
    passthrough("No dangerous variables".to_string())
}

/// Maps to CC `validateDangerousPatterns` (`bashSecurity.ts:846-873`).
fn validate_dangerous_patterns(context: &ValidationContext) -> PermissionResult {
    let unquoted = &context.unquoted_content;
    if has_unescaped_char(unquoted, '`') {
        return ask("Command contains backticks (`) for command substitution");
    }
    for (pattern, message) in COMMAND_SUBSTITUTION_PATTERNS.iter() {
        if js_test(pattern, unquoted) {
            return ask(format!("Command contains {message}"));
        }
    }
    passthrough("No dangerous patterns".to_string())
}

fn validate_redirections(context: &ValidationContext) -> PermissionResult {
    if context.fully_unquoted_content.contains('<') {
        return ask("Command contains input redirection (<) which could read sensitive files");
    }
    if context.fully_unquoted_content.contains('>') {
        return ask("Command contains output redirection (>) which could write to arbitrary files");
    }
    passthrough("No redirections".to_string())
}

/// Maps to CC `validateNewlines` (`tools/BashTool/bashSecurity.ts:905-941`):
/// an LF or a CR in the unquoted content followed by more of the command
/// asks, unless a backslash after whitespace continues the line (`:924`). A
/// CR escaped by a backslash is left to this check by
/// `validate_carriage_return`, as in CC.
///
/// Whitespace is the JS set (`\s` / `\S`), so NEL is content.
fn validate_newlines(context: &ValidationContext) -> PermissionResult {
    static LOOKS_LIKE_COMMAND_RE: LazyLock<regress::Regex> =
        LazyLock::new(|| js_regex(r"(?<![\s]\\)[\n\r]\s*\S"));
    let fully_unquoted_pre_strip = &context.fully_unquoted_pre_strip;
    if !fully_unquoted_pre_strip.contains(['\n', '\r']) {
        return passthrough("No newlines".to_string());
    }
    if js_test(&LOOKS_LIKE_COMMAND_RE, fully_unquoted_pre_strip) {
        return ask("Command contains newlines that could separate multiple commands");
    }
    passthrough("Newlines appear to be within data".to_string())
}

/// Maps to CC `validateCarriageReturn` (`tools/BashTool/bashSecurity.ts:971-1015`):
/// a CR anywhere outside double quotes asks, inside single quotes included,
/// because shell-quote splits words on it and bash does not. A CR escaped by
/// a backslash outside single quotes is skipped, as in CC.
fn validate_carriage_return(context: &ValidationContext) -> PermissionResult {
    let original_command = &context.original_command;
    if !original_command.contains('\r') {
        return passthrough("No carriage return".to_string());
    }

    let mut in_single_quote = false;
    let mut in_double_quote = false;
    let mut escaped = false;
    for character in original_command.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if character == '\\' && !in_single_quote {
            escaped = true;
            continue;
        }
        if character == '\'' && !in_double_quote {
            in_single_quote = !in_single_quote;
            continue;
        }
        if character == '"' && !in_single_quote {
            in_double_quote = !in_double_quote;
            continue;
        }
        if character == '\r' && !in_double_quote {
            return ask(
                "Command contains carriage return (\\r) which shell-quote and bash tokenize differently",
            );
        }
    }
    passthrough("CR only inside double quotes".to_string())
}

/// Maps to CC `validateIFSInjection` (`bashSecurity.ts:1017-1036`): a read of
/// `$IFS` or a `${…}` naming it. An assignment (`IFS=,`) goes through the
/// other checks, as in CC.
fn validate_ifs_injection(context: &ValidationContext) -> PermissionResult {
    if js_test(&IFS_INJECTION_RE, &context.original_command) {
        return ask("Command contains IFS variable usage which could bypass security validation");
    }
    passthrough("No IFS injection detected".to_string())
}

/// Maps to CC `validateProcEnvironAccess` (`bashSecurity.ts:1041-1067`); the
/// `.*` stops at a JS line terminator.
fn validate_proc_environ_access(context: &ValidationContext) -> PermissionResult {
    if js_test(&PROC_ENVIRON_RE, &context.original_command) {
        return ask(
            "Command accesses /proc/*/environ which could expose sensitive environment variables",
        );
    }
    passthrough("No /proc/environ access detected".to_string())
}

/// Maps to CC `hasBackslashEscapedWhitespace(command)` (`bashSecurity.ts:1549-1581`):
/// a backslash outside quotes before a space or a tab. A backslash outside
/// single quotes skips the character after it, inside double quotes too.
/// CC steps over one UTF-16 code unit where this steps over a character; the
/// low half of a pair it leaves is no character it tests.
fn has_backslash_escaped_whitespace(command: &str) -> bool {
    let characters = command.chars().collect::<Vec<_>>();
    let mut in_single_quote = false;
    let mut in_double_quote = false;
    let mut index = 0;
    while index < characters.len() {
        let character = characters[index];
        if character == '\\' && !in_single_quote {
            if !in_double_quote && matches!(characters.get(index + 1), Some(' ' | '\t')) {
                return true;
            }
            index += 2;
            continue;
        }
        if character == '"' && !in_single_quote {
            in_double_quote = !in_double_quote;
        } else if character == '\'' && !in_double_quote {
            in_single_quote = !in_single_quote;
        }
        index += 1;
    }
    false
}

/// Maps to CC `validateBackslashEscapedWhitespace` (`bashSecurity.ts:1583-1601`).
fn validate_backslash_escaped_whitespace(context: &ValidationContext) -> PermissionResult {
    if has_backslash_escaped_whitespace(&context.original_command) {
        return ask(
            "Command contains backslash-escaped whitespace that could alter command parsing",
        );
    }
    passthrough("No backslash-escaped whitespace".to_string())
}

/// Maps to CC `hasBackslashEscapedOperator(command)` (`bashSecurity.ts:1629-1694`):
/// a backslash outside quotes before `;`, `|`, `&`, `<` or `>`, the backslash
/// handled before the quote toggles.
fn has_backslash_escaped_operator(command: &str) -> bool {
    let characters = command.chars().collect::<Vec<_>>();
    let mut in_single_quote = false;
    let mut in_double_quote = false;
    let mut index = 0;
    while index < characters.len() {
        let character = characters[index];
        if character == '\\' && !in_single_quote {
            if !in_double_quote
                && matches!(characters.get(index + 1), Some(';' | '|' | '&' | '<' | '>'))
            {
                return true;
            }
            index += 2;
            continue;
        }
        if character == '\'' && !in_double_quote {
            in_single_quote = !in_single_quote;
        } else if character == '"' && !in_single_quote {
            in_double_quote = !in_double_quote;
        }
        index += 1;
    }
    false
}

/// Maps to CC `validateBackslashEscapedOperators` (`bashSecurity.ts:1696-1721`).
fn validate_backslash_escaped_operators(context: &ValidationContext) -> PermissionResult {
    if context
        .tree_sitter
        .as_ref()
        .is_some_and(|analysis| !analysis.has_actual_operator_nodes)
    {
        return passthrough("No operator nodes in AST".to_string());
    }

    if has_backslash_escaped_operator(&context.original_command) {
        return ask(
            "Command contains a backslash before a shell operator (;, |, &, <, >) which can hide command structure",
        );
    }
    passthrough("No backslash-escaped operators".to_string())
}

/// Maps to CC `validateUnicodeWhitespace` (`tools/BashTool/bashSecurity.ts:1902-1917`):
/// `UNICODE_WS_RE` tested against `originalCommand`, so quoted characters
/// count too.
fn validate_unicode_whitespace(context: &ValidationContext) -> PermissionResult {
    if UNICODE_WS_RE.is_match(&context.original_command) {
        return ask(
            "Command contains Unicode whitespace characters that could cause parsing inconsistencies",
        );
    }
    passthrough("No Unicode whitespace".to_string())
}

/// Maps to CC `validateMidWordHash` (`bashSecurity.ts:1919-1962`): a `#` after
/// a JS non-whitespace character that is not `${`, in the quote-keeping
/// content or in it with its line continuations joined
/// (`.replace(/\\+\n/g, …)`: an odd run of backslashes before a newline loses
/// one backslash and the newline).
fn validate_mid_word_hash(context: &ValidationContext) -> PermissionResult {
    let content = &context.unquoted_keep_quote_chars;
    if js_test(&MID_WORD_HASH_RE, content)
        || js_test(
            &MID_WORD_HASH_RE,
            &crate::utils::bash::commands::join_continuation_lines(content),
        )
    {
        return ask(
            "Command contains mid-word # which is parsed differently by shell-quote vs bash",
        );
    }
    passthrough("No mid-word hash".to_string())
}

/// Maps to CC `isEscapedAtPosition(content, pos)` (`bashSecurity.ts:1727-1735`):
/// an odd run of backslashes right before `pos`.
fn is_escaped_at_position(content: &[char], position: usize) -> bool {
    content[..position]
        .iter()
        .rev()
        .take_while(|&&character| character == '\\')
        .count()
        % 2
        == 1
}

/// Maps to CC `validateBraceExpansion` (`bashSecurity.ts:1751-1892`) on the
/// content before `stripSafeRedirections`: more unescaped `}` than `{`, a
/// quoted single brace in the original command with an unescaped `{`, or an
/// unescaped `{…}` pair with a `,` or `..` at its own nesting level asks. CC
/// indexes UTF-16 code units; every character it tests is ASCII, so indexing
/// characters gives the same answers.
fn validate_brace_expansion(context: &ValidationContext) -> PermissionResult {
    static QUOTED_BRACE_RE: LazyLock<regress::Regex> =
        LazyLock::new(|| js_regex(r#"['"][{}]['"]"#));
    let content = context.fully_unquoted_pre_strip.chars().collect::<Vec<_>>();

    let mut unescaped_open_braces = 0usize;
    let mut unescaped_close_braces = 0usize;
    for (index, &character) in content.iter().enumerate() {
        if character == '{' && !is_escaped_at_position(&content, index) {
            unescaped_open_braces += 1;
        } else if character == '}' && !is_escaped_at_position(&content, index) {
            unescaped_close_braces += 1;
        }
    }
    if unescaped_open_braces > 0 && unescaped_close_braces > unescaped_open_braces {
        return ask(
            "Command has excess closing braces after quote stripping, indicating possible brace expansion obfuscation",
        );
    }

    if unescaped_open_braces > 0 && js_test(&QUOTED_BRACE_RE, &context.original_command) {
        return ask(
            "Command contains quoted brace character inside brace context (potential brace expansion obfuscation)",
        );
    }

    for open in 0..content.len() {
        if content[open] != '{' || is_escaped_at_position(&content, open) {
            continue;
        }
        let mut depth = 1usize;
        let mut matching_close = None;
        for (index, &character) in content.iter().enumerate().skip(open + 1) {
            if character == '{' && !is_escaped_at_position(&content, index) {
                depth += 1;
            } else if character == '}' && !is_escaped_at_position(&content, index) {
                depth -= 1;
                if depth == 0 {
                    matching_close = Some(index);
                    break;
                }
            }
        }
        let Some(matching_close) = matching_close else {
            continue;
        };

        // CC's `innerDepth` can go below 0 on an unbalanced inner `}`.
        let mut inner_depth = 0isize;
        for index in open + 1..matching_close {
            let character = content[index];
            if character == '{' && !is_escaped_at_position(&content, index) {
                inner_depth += 1;
            } else if character == '}' && !is_escaped_at_position(&content, index) {
                inner_depth -= 1;
            } else if inner_depth == 0
                && (character == ','
                    || (character == '.'
                        && index + 1 < matching_close
                        && content[index + 1] == '.'))
            {
                return ask("Command contains brace expansion that could alter command parsing");
            }
        }
    }

    passthrough("No brace expansion detected".to_string())
}

/// Maps to CC `validateZshDangerousCommands` (`bashSecurity.ts:2186-2241`):
/// the base command of the original command, past env assignments and the
/// Zsh precommand modifiers, is a Zsh-specific dangerous command, or is `fc`
/// with `-e`. `trim`, `\s` and `\S` are the JS whitespace set and `\w` is
/// ASCII.
fn validate_zsh_dangerous_commands(context: &ValidationContext) -> PermissionResult {
    use crate::utils::string_utils::{JsTrim, is_js_whitespace};
    const ZSH_PRECOMMAND_MODIFIERS: &[&str] = &["command", "builtin", "noglob", "nocorrect"];

    let trimmed = context.original_command.js_trim();
    let base_command = trimmed
        .split(is_js_whitespace)
        .filter(|token| !token.is_empty())
        .find(|token| {
            !ENV_ASSIGNMENT_RE.is_match(token) && !ZSH_PRECOMMAND_MODIFIERS.contains(token)
        })
        .unwrap_or_default();

    if ZSH_DANGEROUS_COMMANDS.contains(&base_command) {
        return ask(format!(
            "Command uses Zsh-specific '{base_command}' which can bypass security checks"
        ));
    }

    // CC `/\s-\S*e/`: a flag word after whitespace that contains `e`.
    let characters = trimmed.chars().collect::<Vec<_>>();
    let has_e_flag = characters.windows(2).enumerate().any(|(index, pair)| {
        is_js_whitespace(pair[0])
            && pair[1] == '-'
            && characters[index + 2..]
                .iter()
                .take_while(|character| !is_js_whitespace(**character))
                .any(|character| *character == 'e')
    });
    if base_command == "fc" && has_e_flag {
        return ask("Command uses 'fc -e' which can execute arbitrary commands via editor");
    }
    passthrough("No Zsh dangerous commands".to_string())
}

fn validate_comment_quote_desync(context: &ValidationContext) -> PermissionResult {
    if context.tree_sitter.is_some() {
        return passthrough("Tree-sitter quote context is authoritative".to_string());
    }

    let chars = context.original_command.chars().collect::<Vec<_>>();
    let mut single = false;
    let mut double = false;
    let mut escaped = false;
    let mut index = 0usize;
    while index < chars.len() {
        let character = chars[index];
        if escaped {
            escaped = false;
            index += 1;
            continue;
        }
        if single {
            if character == '\'' {
                single = false;
            }
            index += 1;
            continue;
        }
        if character == '\\' {
            escaped = true;
            index += 1;
            continue;
        }
        if double {
            if character == '"' {
                double = false;
            }
            index += 1;
            continue;
        }
        if character == '\'' {
            single = true;
            index += 1;
            continue;
        }
        if character == '"' {
            double = true;
            index += 1;
            continue;
        }
        if character == '#' {
            let end = chars[index + 1..]
                .iter()
                .position(|character| *character == '\n')
                .map(|offset| index + 1 + offset)
                .unwrap_or(chars.len());
            if chars[index + 1..end]
                .iter()
                .any(|character| matches!(character, '\'' | '"'))
            {
                return ask(
                    "Command contains quote characters inside a # comment which can desync quote tracking",
                );
            }
            index = end.saturating_add(1);
            continue;
        }
        index += 1;
    }
    passthrough("No comment quote desync".to_string())
}

fn validate_quoted_newline(context: &ValidationContext) -> PermissionResult {
    let command = &context.original_command;
    if !command.contains('\n') || !command.contains('#') {
        return passthrough("No newline or no hash".to_string());
    }
    let chars = command.chars().collect::<Vec<_>>();
    let mut single = false;
    let mut double = false;
    let mut escaped = false;
    for (index, character) in chars.iter().copied().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        if character == '\\' && !single {
            escaped = true;
            continue;
        }
        if character == '\'' && !double {
            single = !single;
            continue;
        }
        if character == '"' && !single {
            double = !double;
            continue;
        }
        if character == '\n' && (single || double) {
            let next = chars[index + 1..]
                .iter()
                .copied()
                .take_while(|character| *character != '\n')
                .collect::<String>();
            if next.js_trim().starts_with('#') {
                return ask(
                    "Command contains a quoted newline followed by a #-prefixed line, which can hide arguments from line-based permission checks",
                );
            }
        }
    }
    passthrough("No quoted newline-hash pattern".to_string())
}

/// Maps to: CC `bashSecurity.ts:1082-1128` `validateMalformedTokenInjection`.
fn validate_malformed_token_injection(context: &ValidationContext) -> PermissionResult {
    let original_command = &context.original_command;

    let Ok(parsed) =
        crate::utils::bash::shell_quote::try_parse_shell_command(original_command, None)
    else {
        // Parse failed - handled elsewhere (bashToolHasPermission checks this).
        return passthrough("Parse failed, handled elsewhere".to_string());
    };

    // Check for command separators (;, &&, ||).
    let has_command_separator = parsed.iter().any(|entry| {
        matches!(
            entry,
            crate::utils::bash::shell_quote::ParseEntry::Operator(operator)
                if matches!(operator.as_str(), ";" | "&&" | "||")
        )
    });

    if !has_command_separator {
        return passthrough("No command separators".to_string());
    }

    // Check for malformed tokens (unbalanced delimiters).
    if crate::utils::bash::shell_quote::has_malformed_tokens(original_command, &parsed) {
        return ask(
            "Command contains ambiguous syntax with command separators that could be misinterpreted",
        );
    }

    passthrough("No malformed token injection detected".to_string())
}

/// The validators' `{ behavior: 'ask', message }` (e.g.
/// `bashSecurity.ts:1910-1914`): CC attaches no `decisionReason` here. Each
/// caller builds its own: CC uses `{ type: 'other', reason: message }`
/// (`bashPermissions.ts:1224-1230`, `:2119-2122`; `bashCommandHelpers.ts:227-233`).
fn ask(message: impl Into<String>) -> PermissionResult {
    PermissionResult::Ask {
        message: message.into(),
        updated_input: None,
        decision_reason: None,
        suggestions: Vec::new(),
        blocked_path: None,
        metadata: None,
        is_bash_security_check_for_misparsing: false,
        pending_classifier_check: None,
        content_blocks: Vec::new(),
    }
}

/// CC `{ ...result, isBashSecurityCheckForMisparsing: true }` on every ask
/// except the deferred newline and redirection ones (`bashSecurity.ts:2271`,
/// `:2282`, `:2329`, `:2402`).
fn mark_misparsing(mut result: PermissionResult) -> PermissionResult {
    if let PermissionResult::Ask {
        is_bash_security_check_for_misparsing,
        ..
    } = &mut result
    {
        *is_bash_security_check_for_misparsing = true;
    }
    result
}

fn passthrough(message: impl Into<String>) -> PermissionResult {
    PermissionResult::Passthrough {
        message: message.into(),
        decision_reason: None,
        suggestions: Vec::new(),
        blocked_path: None,
        pending_classifier_check: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::build_profile::BuildAudience;
    use crate::utils::test_env::{AudienceOverrideGuard, audience_tests};

    #[test]
    fn quoted_content_and_safe_redirection_helpers_match_official_shapes() {
        let quoted = extract_quoted_content(r#"echo 'hidden' "$VISIBLE" tail"#, false);
        assert_eq!(quoted.with_double_quotes, "echo  $VISIBLE tail");
        assert_eq!(quoted.fully_unquoted, "echo   tail");
        assert_eq!(
            strip_safe_redirections("echo hi > /dev/null 2>&1"),
            "echo hi"
        );
        assert!(!has_unescaped_char(r"escaped \` tick", '`'));
        assert!(has_unescaped_char("`tick`", '`'));
    }

    #[test]
    fn safe_heredoc_substitution_detection_is_conservative() {
        let command = "printf %s $(cat <<'EOF'\nhello\nEOF\n)";
        assert!(has_safe_heredoc_substitution(command));
        assert_eq!(
            strip_safe_heredoc_substitutions(command).as_deref(),
            Some("printf %s ")
        );
        assert!(!has_safe_heredoc_substitution("$(cat <<EOF\n$(id)\nEOF\n)"));
    }

    /// CC `isSafeHeredoc` (`bashSecurity.ts:317-514`) seen through
    /// `bashCommandIsSafe_DEPRECATED`: the first closing line decides
    /// (`:384-425`), so a command between two delimiter lines is not safe;
    /// the pattern is anchored on `$(cat[ \t]*<<` (`:324-325`); only `<<-`
    /// strips tabs; nested ranges are rejected (`:450-457`); several
    /// heredocs are stripped (`:461-465`); the remainder must not put the
    /// substitution in command-name position (`:478-490`), must use the ASCII
    /// character set (`:500`, so NBSP and emoji fail) and must pass every
    /// validator (`:510`). Expected values are CC 2.1.88's
    /// `bashCommandIsSafe_DEPRECATED` run under Bun.
    #[test]
    fn safe_heredoc_early_allow_matches_official() {
        let cases = [
            (
                "echo \"$(cat <<'EOF'\nbody\nEOF\necho marker\nEOF\n)\"",
                "ask",
                true,
                "Command contains $() command substitution",
            ),
            (
                "git commit -m \"$(cat <<'EOF'\nmsg\nEOF\necho marker\nEOF\n)\"",
                "ask",
                true,
                "Git commit message contains command substitution patterns",
            ),
            (
                "echo \"$(cat /etc/hosts <<'EOF'\nx\nEOF\n)\"",
                "ask",
                true,
                "Command contains $() command substitution",
            ),
            (
                "echo $(cat <<'EOF'\nhello\nEOF\n)",
                "passthrough",
                false,
                "Safe command substitution: cat with quoted/escaped heredoc delimiter",
            ),
            (
                "echo $(cat <<'EOF'\nhello\nEOF)",
                "passthrough",
                false,
                "Safe command substitution: cat with quoted/escaped heredoc delimiter",
            ),
            (
                "echo $(cat <<-'EOF'\n\thello\n\tEOF\n)",
                "passthrough",
                false,
                "Safe command substitution: cat with quoted/escaped heredoc delimiter",
            ),
            (
                "echo $(cat <<-'EOF'\n\thello\n\tEOF)",
                "passthrough",
                false,
                "Safe command substitution: cat with quoted/escaped heredoc delimiter",
            ),
            (
                "echo $(cat <<'EOF'\nhello\n\tEOF\n)",
                "ask",
                true,
                "Command contains $() command substitution",
            ),
            (
                "echo $(cat <<\\EOF\nhello\nEOF\n)",
                "passthrough",
                false,
                "Safe command substitution: cat with quoted/escaped heredoc delimiter",
            ),
            (
                "echo $(cat <<''EOF''\nhello\nEOF\n)",
                "passthrough",
                false,
                "Safe command substitution: cat with quoted/escaped heredoc delimiter",
            ),
            (
                "echo $(cat<<'EOF'\nhello\nEOF\n)",
                "passthrough",
                false,
                "Safe command substitution: cat with quoted/escaped heredoc delimiter",
            ),
            (
                "echo $(cat \t<< \t'EOF'\nhello\nEOF\n)",
                "passthrough",
                false,
                "Safe command substitution: cat with quoted/escaped heredoc delimiter",
            ),
            (
                "echo $(cat <<'EOF' ; ls\nhello\nEOF\n)",
                "ask",
                true,
                "Command contains $() command substitution",
            ),
            (
                "echo $(cat <<'EOF' \t\nhello\nEOF\n)",
                "passthrough",
                false,
                "Safe command substitution: cat with quoted/escaped heredoc delimiter",
            ),
            (
                "echo $(cat <<'EOF'\nEOF;ls\nEOF\n)",
                "ask",
                true,
                "Command contains $() command substitution",
            ),
            (
                "echo $(cat <<'EOF'\nEOF|ls\nEOF\n)",
                "ask",
                true,
                "Command contains $() command substitution",
            ),
            (
                "echo $(cat <<'EOF'\nEOFX\nEOF\n)",
                "passthrough",
                false,
                "Safe command substitution: cat with quoted/escaped heredoc delimiter",
            ),
            (
                "echo $(cat <<'EOF'\nEOF  )",
                "passthrough",
                false,
                "Safe command substitution: cat with quoted/escaped heredoc delimiter",
            ),
            (
                "echo $(cat <<'EOF'\nEOF\n  ) y",
                "passthrough",
                false,
                "Safe command substitution: cat with quoted/escaped heredoc delimiter",
            ),
            (
                "echo $(cat <<'A'\n$(cat <<'B'\nB\n)\nA\n)",
                "ask",
                true,
                "Command contains $() command substitution",
            ),
            (
                "echo $(cat <<'A'\na\nA\n) $(cat <<'B'\nb\nB\n)",
                "passthrough",
                false,
                "Safe command substitution: cat with quoted/escaped heredoc delimiter",
            ),
            (
                "$(cat <<'EOF'\nchmod\nEOF\n) 777 x",
                "ask",
                true,
                "Command contains $() command substitution",
            ),
            (
                "$(cat <<'EOF'\nx\nEOF\n)",
                "passthrough",
                false,
                "Safe command substitution: cat with quoted/escaped heredoc delimiter",
            ),
            (
                "  $(cat <<'EOF'\nx\nEOF\n)  ",
                "passthrough",
                false,
                "Safe command substitution: cat with quoted/escaped heredoc delimiter",
            ),
            (
                "printf %s $(cat <<'EOF'\nhello\nEOF\n)",
                "ask",
                true,
                "Command contains $() command substitution",
            ),
            (
                "zmodload zsh/system $(cat <<'EOF'\nx\nEOF\n)",
                "ask",
                true,
                "Command contains $() command substitution",
            ),
            (
                "echo \u{a0}$(cat <<'EOF'\nx\nEOF\n)",
                "ask",
                true,
                "Command contains $() command substitution",
            ),
            (
                "echo $(cat <<'EOF'\n😀\nEOF\n) ok",
                "passthrough",
                false,
                "Safe command substitution: cat with quoted/escaped heredoc delimiter",
            ),
            (
                "echo 😀 $(cat <<'EOF'\nx\nEOF\n)",
                "ask",
                true,
                "Command contains $() command substitution",
            ),
            (
                "echo \"$(cat <<'EOF'\nmsg\nEOF\n)\" && rm x",
                "ask",
                true,
                "Command contains $() command substitution",
            ),
            (
                "echo $(cat <<'EOF'\nx\n",
                "ask",
                true,
                "Command contains $() command substitution",
            ),
            (
                "echo $(cat <<'EOF'\nx\nEOF",
                "ask",
                true,
                "Command contains $() command substitution",
            ),
            (
                "echo $(cat <<'EOF'\nx\nEOF\nnot paren\n)",
                "ask",
                true,
                "Command contains $() command substitution",
            ),
            (
                "echo $(cat <<EOF\nx\nEOF\n)",
                "ask",
                true,
                "Command contains $() command substitution",
            ),
            (
                "echo $(cat <<'EOF\nx\nEOF\n)",
                "ask",
                true,
                "Command contains $() command substitution",
            ),
            (
                "echo $(cat <<'E-F'\nx\nE-F\n)",
                "ask",
                true,
                "Command contains $() command substitution",
            ),
            (
                "echo $(cat <<'é'\nx\né\n)",
                "ask",
                true,
                "Command contains $() command substitution",
            ),
            (
                "echo $(cat <<'EOF'x\nx\nEOF\n)",
                "ask",
                true,
                "Command contains $() command substitution",
            ),
            (
                "echo x\n$(cat <<'EOF'\nx\nEOF\n)",
                "ask",
                true,
                "Command contains $() command substitution",
            ),
            (
                "echo $(cat <<'EOF'\nx\nEOF\n)\n",
                "ask",
                true,
                "Command contains $() command substitution",
            ),
            (
                "echo $(cat <<'EOF'\r\nx\r\nEOF\r\n)",
                "ask",
                true,
                "Command contains carriage return (\\r) which shell-quote and bash tokenize differently",
            ),
            (
                "echo $(cat <<'EOF'\nx\nEOF\n) $(cat <<'EOF'\ny\nEOF\n)",
                "passthrough",
                false,
                "Safe command substitution: cat with quoted/escaped heredoc delimiter",
            ),
            (
                "echo $(cat <<'EOF'\nx\nEOF\n) ~/a:b,c=d+e@f",
                "passthrough",
                false,
                "Safe command substitution: cat with quoted/escaped heredoc delimiter",
            ),
            (
                "echo $(cat <<'EOF'\nx\nEOF\n)\t'q' \"r\"",
                "passthrough",
                false,
                "Safe command substitution: cat with quoted/escaped heredoc delimiter",
            ),
            (
                "git commit -m \"$(cat <<'EOF'\nmsg\nEOF\n)\"",
                "passthrough",
                false,
                "Safe command substitution: cat with quoted/escaped heredoc delimiter",
            ),
            (
                "echo $(cat <<-EOF\nx\nEOF\n)",
                "ask",
                true,
                "Command contains $() command substitution",
            ),
            (
                "echo $(cat <<- 'EOF'\n\t\tx\n\t\tEOF\n\t)",
                "passthrough",
                false,
                "Safe command substitution: cat with quoted/escaped heredoc delimiter",
            ),
        ];
        let outcome = |command: &str| match bash_command_is_safe_deprecated(command) {
            PermissionResult::Ask {
                message,
                is_bash_security_check_for_misparsing,
                ..
            } => ("ask", is_bash_security_check_for_misparsing, message),
            PermissionResult::Passthrough { message, .. } => ("passthrough", false, message),
            other => ("other", false, format!("{other:?}")),
        };
        assert_eq!(
            cases.map(|(command, _, _, _)| (command, outcome(command))),
            cases.map(|(command, behavior, misparsing, message)| (
                command,
                (behavior, misparsing, message.to_string())
            ))
        );
    }

    /// CC `stripSafeHeredocSubstitutions` (`bashSecurity.ts:521-578`): an
    /// escaped `\$(` is skipped (`:531`), the first line starting with the
    /// delimiter ends the search whether or not it closes (`:568`), the end is
    /// the first `)` from that line (`:555`, `:561`), and the ranges are cut
    /// back to front without a nesting check, so a nested pair cuts with a
    /// stale index. Indices are UTF-16 code units: the emoji rows check that
    /// the stale cut lands where JS's does, and the last row that a cut
    /// inside a surrogate pair leaves U+FFFD where JS leaves a lone
    /// surrogate. Expected values are CC 2.1.88's
    /// `stripSafeHeredocSubstitutions` run under Bun.
    #[test]
    fn strip_safe_heredoc_substitutions_matches_official() {
        let cases = [
            (
                "echo \"$(cat <<'EOF'\nbody\nEOF\necho marker\nEOF\n)\"",
                None,
            ),
            ("echo \"$(cat /etc/hosts <<'EOF'\nx\nEOF\n)\"", None),
            ("echo $(cat <<'EOF'\nhello\nEOF\n)", Some("echo ")),
            ("echo $(cat <<'EOF'\nhello\nEOF)", Some("echo ")),
            ("echo $(cat <<-'EOF'\n\thello\n\tEOF\n)", Some("echo ")),
            ("echo $(cat <<'EOF'\nhello\n\tEOF\n)", None),
            ("echo \\$(cat <<'EOF'\nhello\nEOF\n)", None),
            ("echo $(cat <<'EOF'\nEOFX\nEOF\n)", None),
            ("echo $(cat <<'EOF'\nEOF )\n", Some("echo \n")),
            ("echo $(cat <<'EOF'\nEOF\n  ) y", Some("echo  y")),
            ("echo $(cat <<'EOF'\nEOF\nnot paren\n) y", None),
            ("echo $(cat <<'EOF' ; ls\nhello\nEOF\n)", None),
            (
                "echo $(cat <<'A'\n$(cat <<'B'\nB\n)\nA\n) tail",
                Some("echo "),
            ),
            (
                "echo $(cat <<'A'\n$(cat <<'B'\nB\n)\nA\n) 😀😀 tail more text here",
                Some("echo  text here"),
            ),
            (
                "echo 😀 $(cat <<'A'\n😀$(cat <<'B'\nB\n)\nA\n) 😀😀😀 tail more text here to slice",
                Some("echo 😀 re text here to slice"),
            ),
            (
                "echo $(cat <<'A'\na\nA\n) mid $(cat <<'B'\nb\nB\n) end",
                Some("echo  mid  end"),
            ),
            (
                "echo 😀 $(cat <<'EOF'\nx\nEOF\n) 😀 tail",
                Some("echo 😀  😀 tail"),
            ),
            ("x $(cat <<'EOF'\n\tEOF\n)", None),
            ("x $(cat <<-'EOF'\n\tEOF\n)", Some("x ")),
            ("x $(cat <<'EOF'\nEOF\n", None),
            ("x $(cat <<'EOF'\nfoo\n", None),
            ("x $(cat <<'EOF'\nEOF\t)\n)", Some("x \n)")),
            ("x $(cat <<EOF\nEOF\n)", None),
            ("no heredoc here", None),
            ("x $(\ncat <<'EOF'\nEOF\n)", None),
            (
                "echo $(cat <<'A'\n$(cat <<'B'\nB\n)\nA\n)😀😀😀😀😀😀😀😀😀😀😀😀 end",
                Some("echo \u{fffd}😀😀😀😀 end"),
            ),
        ];
        assert_eq!(
            cases.map(|(command, _)| (command, strip_safe_heredoc_substitutions(command))),
            cases.map(|(command, stripped)| (command, stripped.map(str::to_string)))
        );
    }

    #[test]
    fn legacy_security_matches_official_quoted_and_heredoc_edge_cases() {
        for command in [
            "echo {foo",
            "echo foo)",
            "echo a\\",
            "echo \"unterminated",
            "echo {\"hi\":\"hi;evil\"}",
            "echo foo(bar; cat",
            "cat <<'EOF'\n$(id)\nEOF",
        ] {
            assert!(
                matches!(
                    bash_command_is_safe_deprecated(command),
                    PermissionResult::Passthrough { .. }
                ),
                "command={command:?}"
            );
        }
        for command in [
            "echo \"hi;evil | cat",
            "echo {foo; cat",
            "echo foo\\ bar",
            "echo foo\\;bar",
        ] {
            assert!(
                matches!(
                    bash_command_is_safe_deprecated(command),
                    PermissionResult::Ask { .. }
                ),
                "command={command:?}"
            );
        }
        assert!(matches!(
            bash_command_is_safe_deprecated("echo $(cat <<'EOF'\nhello\nEOF\n)"),
            PermissionResult::Passthrough { ref message, .. }
                if message == "Safe command substitution: cat with quoted/escaped heredoc delimiter"
        ));
        assert!(matches!(
            bash_command_is_safe_deprecated("printf %s $(cat <<'EOF'\nhello\nEOF\n)"),
            PermissionResult::Ask { .. }
        ));
    }

    #[test]
    fn legacy_security_matches_cc_2_1_88_bun_differential_matrix() {
        let safe = [
            "echo hello",
            "echo \"hello world\"",
            "echo 'hello world'",
            "echo \"unterminated",
            "echo 'unterminated",
            "echo foo\\",
            "echo \"x; rm -rf /\"",
            "echo 'x | cat'",
            "echo x; cat file",
            "echo x && cat file",
            "echo x || cat file",
            "echo x | cat",
            "echo x & cat file",
            "echo $HOME",
            "echo *.txt",
            "cat <<'EOF'\nhello; $(id)\nEOF",
            "echo hi 2>&1",
            "printf \"a\\nb\"",
            "echo \"a\nb\"",
            "echo\u{200b}hello",
            "echo foo(bar; cat",
            "echo {\"hi\":\"hi;evil\"}",
            "echo '{\"hi\":\"safe\"}'",
            "echo 'safe $(printf x)'",
            "FOO=bar echo \"$FOO\"",
            "x=1; echo \"$x\"",
            "if true; then echo ok; fi",
            "for x in a b; do echo \"$x\"; done",
            "true # comment ; rm -rf /",
            "echo \"# not comment; |\"",
            "echo \"quoted\\\nnewline\"",
        ];
        let ask = [
            "echo foo\\ bar",
            "echo foo\\\nbar",
            "echo $(id)",
            "echo `id`",
            "cat <(printf x)",
            "printf x > >(cat)",
            "echo ${HOME}",
            "echo $((1+2))",
            "echo {a,b}",
            "cat <<EOF\nhello; $(id)\nEOF",
            "cat <<-EOF\n\thello | cat\n\tEOF",
            "cat <<EOF\nunterminated",
            "cat <<< \"hello\"",
            "echo hi > out",
            "echo hi 2>>err",
            "cat < input",
            "echo hi &>out",
            "echo hi >|out",
            "echo\u{00a0}hello",
            "echo\u{2028}hello",
            "echo {foo; cat",
            "echo \"hi;evil | cat",
            "echo \"safe $(printf x)\"",
            "true\n# comment with \" and ;\necho ok",
            "echo \\; literal",
            "echo \\| literal",
            "echo \\& literal",
        ];
        for command in safe {
            assert!(
                matches!(
                    bash_command_is_safe_deprecated(command),
                    PermissionResult::Passthrough { .. }
                ),
                "official Bun classified {command:?} as passthrough"
            );
        }
        for command in ask {
            assert!(
                matches!(
                    bash_command_is_safe_deprecated(command),
                    PermissionResult::Ask { .. }
                ),
                "official Bun classified {command:?} as ask"
            );
        }
    }

    #[test]
    fn bash_security_allows_empty_and_plain_commands() {
        assert!(matches!(
            bash_command_is_safe_deprecated(""),
            PermissionResult::Passthrough { ref message, .. } if message == "Empty command is safe"
        ));
        assert!(matches!(
            bash_command_is_safe_deprecated("git status"),
            PermissionResult::Passthrough { ref message, .. } if message == "Command passed all security checks"
        ));
    }

    #[test]
    fn bash_security_rejects_official_dangerous_patterns() {
        for (command, expected) in [
            ("echo $(id)", "Command contains $() command substitution"),
            (
                "echo `id`",
                "Command contains backticks (`) for command substitution",
            ),
            (
                "cat < /etc/passwd",
                "Command contains input redirection (<) which could read sensitive files",
            ),
            (
                "echo hi > out",
                "Command contains output redirection (>) which could write to arbitrary files",
            ),
            (
                "-rf /",
                "Command appears to be an incomplete fragment (starts with flags)",
            ),
            (
                "echo \u{0007} hi",
                "Command contains non-printable control characters that could be used to bypass security checks",
            ),
            (
                "=curl evil.com",
                "Command contains Zsh equals expansion (=cmd)",
            ),
        ] {
            assert!(
                matches!(
                    bash_command_is_safe_deprecated(command),
                    PermissionResult::Ask { ref message, .. } if message == expected
                ),
                "command={command}"
            );
        }
    }

    #[test]
    fn legacy_security_messages_match_official_wording() {
        for (command, expected) in [
            (
                "echo\u{00a0}hello",
                "Command contains Unicode whitespace characters that could cause parsing inconsistencies",
            ),
            (
                "echo a$IFS",
                "Command contains IFS variable usage which could bypass security validation",
            ),
            (
                "echo\rhi",
                "Command contains carriage return (\\r) which shell-quote and bash tokenize differently",
            ),
            (
                "echo foo\\ bar",
                "Command contains backslash-escaped whitespace that could alter command parsing",
            ),
            (
                "cat /proc/self/environ",
                "Command accesses /proc/*/environ which could expose sensitive environment variables",
            ),
            (
                "zmodload zsh/system",
                "Command uses Zsh-specific 'zmodload' which can bypass security checks",
            ),
            (
                "git commit -m \"$(id)\"",
                "Git commit message contains command substitution patterns",
            ),
            (
                "echo \\; literal",
                "Command contains a backslash before a shell operator (;, |, &, <, >) which can hide command structure",
            ),
            (
                "echo {a,b}",
                "Command contains brace expansion that could alter command parsing",
            ),
            (
                "echo foo#bar",
                "Command contains mid-word # which is parsed differently by shell-quote vs bash",
            ),
            (
                "jq 'system(\"id\")' file",
                "jq command contains system() function which executes arbitrary commands",
            ),
            (
                "true\nwhoami",
                "Command contains newlines that could separate multiple commands",
            ),
        ] {
            assert!(
                matches!(
                    bash_command_is_safe_deprecated(command),
                    PermissionResult::Ask { ref message, .. } if message == expected
                ),
                "command={command:?} got={:?}",
                bash_command_is_safe_deprecated(command)
            );
        }
    }

    /// CC `bashSecurity.ts:1899-1917` tests `UNICODE_WS_RE` against the
    /// original command, quotes included. Expected values are CC 2.1.88's
    /// `bashCommandIsSafe_DEPRECATED` run under Bun: NBSP and U+3000 inside
    /// quotes and U+FEFF anywhere ask; VT and FF are caught first by the
    /// control-character check; NEL is in neither class and passes.
    #[test]
    fn unicode_whitespace_check_matches_official_class_on_the_original_command() {
        let unicode = "Command contains Unicode whitespace characters that could cause parsing inconsistencies";
        let control = "Command contains non-printable control characters that could be used to bypass security checks";
        let passed = "Command passed all security checks";
        let cases = [
            ("echo \"a\u{a0}b\"", "ask", unicode),
            ("echo 'a\u{a0}b'", "ask", unicode),
            ("echo \"a\u{3000}b\"", "ask", unicode),
            ("echo \"a\u{feff}b\"", "ask", unicode),
            ("echo\u{feff}hello", "ask", unicode),
            ("echo a\u{b}b", "ask", control),
            ("echo a\u{c}b", "ask", control),
            ("echo\u{85}hello", "passthrough", passed),
            ("echo \"a\u{85}b\"", "passthrough", passed),
        ];
        let outcome = |command: &str| match bash_command_is_safe_deprecated(command) {
            PermissionResult::Ask { message, .. } => ("ask", message),
            PermissionResult::Passthrough { message, .. } => ("passthrough", message),
            other => ("other", format!("{other:?}")),
        };
        assert_eq!(
            cases.map(|(command, _, _)| (command, outcome(command))),
            cases.map(|(command, behavior, message)| (command, (behavior, message.to_string())))
        );
    }

    /// CC `bashSecurity.ts:749`, `:765`: JS `\b` is ASCII, so `é` next to
    /// `system(`, `-f` or `-L` is a word boundary. Expected values are CC
    /// 2.1.88's `bashCommandIsSafe_DEPRECATED` run under Bun.
    #[test]
    fn jq_word_boundaries_are_ascii_as_official() {
        let system = "jq command contains system() function which executes arbitrary commands";
        let flags =
            "jq command contains dangerous flags that could execute code or read arbitrary files";
        let passed = "Command passed all security checks";
        let cases = [
            ("jq '\u{e9}system(1)' f", "ask", system),
            ("jq 'xsystem(1)' f", "passthrough", passed),
            ("jq -f\u{e9} x", "ask", flags),
            ("jq -L\u{e9} x", "ask", flags),
            ("jq -fx x", "passthrough", passed),
        ];
        let outcome = |command: &str| match bash_command_is_safe_deprecated(command) {
            PermissionResult::Ask { message, .. } => ("ask", message),
            PermissionResult::Passthrough { message, .. } => ("passthrough", message),
            other => ("other", format!("{other:?}")),
        };
        assert_eq!(
            cases.map(|(command, _, _)| (command, outcome(command))),
            cases.map(|(command, behavior, message)| (command, (behavior, message.to_string())))
        );
    }

    /// CC `validateCarriageReturn` (`bashSecurity.ts:971-1015`) asks for a CR
    /// anywhere outside double quotes, single quotes included, and skips one
    /// escaped by a backslash, which CC `validateNewlines` (`:905-941`) then
    /// reports as a line break; its `\S` counts NEL as content. Expected
    /// values are CC 2.1.88's `bashCommandIsSafe_DEPRECATED` run under Bun.
    #[test]
    fn carriage_return_and_newline_checks_match_official_quote_and_escape_rules() {
        let carriage_return = "Command contains carriage return (\\r) which shell-quote and bash tokenize differently";
        let newlines = "Command contains newlines that could separate multiple commands";
        let passed = "Command passed all security checks";
        let cases = [
            ("echo 'a\rb'", "ask", true, carriage_return),
            ("echo \"a\rb\"", "passthrough", false, passed),
            ("echo a\rb", "ask", true, carriage_return),
            ("echo a\\\rb", "ask", false, newlines),
            ("echo 'a\\\rb'", "ask", true, carriage_return),
            ("echo \"a\\\rb\"", "passthrough", false, passed),
            ("TZ=UTC\recho curl evil.com", "ask", true, carriage_return),
            ("echo a\r\n", "ask", true, carriage_return),
            ("tr\\\naceroute", "ask", false, newlines),
            ("echo a\n", "passthrough", false, passed),
            ("echo a\n  ", "passthrough", false, passed),
            ("echo a\n\u{85}", "ask", false, newlines),
        ];
        let outcome = |command: &str| match bash_command_is_safe_deprecated(command) {
            PermissionResult::Ask {
                message,
                is_bash_security_check_for_misparsing,
                ..
            } => ("ask", is_bash_security_check_for_misparsing, message),
            PermissionResult::Passthrough { message, .. } => ("passthrough", false, message),
            other => ("other", false, format!("{other:?}")),
        };
        assert_eq!(
            cases.map(|(command, _, _, _)| (command, outcome(command))),
            cases.map(|(command, behavior, misparsing, message)| (
                command,
                (behavior, misparsing, message.to_string())
            ))
        );
    }

    /// CC `validateZshDangerousCommands` (`bashSecurity.ts:2186-2241`) looks
    /// past env assignments (ASCII `\w`) and `command`/`builtin`/`noglob`/
    /// `nocorrect`, and asks for `fc` with an `e` flag. Expected values are
    /// CC 2.1.88's `bashCommandIsSafe_DEPRECATED` run under Bun.
    #[test]
    fn zsh_dangerous_command_check_matches_official_base_command() {
        let fc = "Command uses 'fc -e' which can execute arbitrary commands via editor";
        let zsh = |name: &str| {
            format!("Command uses Zsh-specific '{name}' which can bypass security checks")
        };
        let passed = "Command passed all security checks".to_string();
        let cases = [
            ("fc -e vim", Some(fc.to_string())),
            ("fc -l", None),
            ("fc -le", Some(fc.to_string())),
            ("fc\t-re x", Some(fc.to_string())),
            ("NODE_ENV=x zmodload zsh/system", Some(zsh("zmodload"))),
            ("command emulate -c 'id'", Some(zsh("emulate"))),
            ("builtin noglob zf_rm x", Some(zsh("zf_rm"))),
            ("  zmodload x", Some(zsh("zmodload"))),
            ("V\u{e9}=1 zmodload x", None),
            ("FOO=bar command builtin zmodload", Some(zsh("zmodload"))),
            ("fc", None),
            ("echo fc -e", None),
        ];
        let outcome = |command: &str| match bash_command_is_safe_deprecated(command) {
            PermissionResult::Ask {
                message,
                is_bash_security_check_for_misparsing,
                ..
            } => ("ask", is_bash_security_check_for_misparsing, message),
            PermissionResult::Passthrough { message, .. } => ("passthrough", false, message),
            other => ("other", false, format!("{other:?}")),
        };
        assert_eq!(
            cases
                .iter()
                .map(|(command, _)| (*command, outcome(command)))
                .collect::<Vec<_>>(),
            cases
                .iter()
                .map(|(command, message)| (
                    *command,
                    match message {
                        Some(message) => ("ask", true, message.clone()),
                        None => ("passthrough", false, passed.clone()),
                    }
                ))
                .collect::<Vec<_>>()
        );
    }

    fn context_with_analysis(
        command: &str,
        analysis: Option<TreeSitterAnalysis>,
    ) -> ValidationContext {
        let processed =
            crate::utils::bash::heredoc::extract_heredocs(command, true).processed_command;
        let base_command = command.split(' ').next().unwrap_or_default().to_string();
        let quote = extract_quoted_content(&processed, base_command == "jq");
        ValidationContext {
            original_command: command.to_string(),
            base_command,
            unquoted_content: quote.with_double_quotes,
            fully_unquoted_content: strip_safe_redirections(&quote.fully_unquoted),
            fully_unquoted_pre_strip: quote.fully_unquoted,
            unquoted_keep_quote_chars: quote.unquoted_keep_quote_chars,
            tree_sitter: analysis,
        }
    }

    /// CC `validateMalformedTokenInjection` (`bashSecurity.ts:1082-1128`):
    /// only a command shell-quote parses into a `;`, `&&` or `||` operator and
    /// malformed tokens asks. Expected values are its three steps run under
    /// Bun on CC's `tryParseShellCommand` and `hasMalformedTokens`; a special
    /// parameter swallows the quote after it, so `echo $?"a;b"` is one `op`
    /// chunk and no separator.
    /// `validateObfuscatedFlags` (`bashSecurity.ts:1130-1514`) through the
    /// whole legacy check: each branch, the echo and `cut -d` exceptions, a
    /// flag inside a double-quoted value, and JS whitespace (BOM separates,
    /// NEL does not). Expected values are CC 2.1.88's
    /// `bashCommandIsSafe_DEPRECATED` under Bun: behavior, the ask message and
    /// `isBashSecurityCheckForMisparsing`.
    #[test]
    fn obfuscated_flags_match_official() {
        let cases = [
            (
                "ls $'x'",
                "ask",
                "Command contains ANSI-C quoting which can hide characters",
                true,
            ),
            (
                "ls $\"x\"",
                "ask",
                "Command contains locale quoting which can hide characters",
                true,
            ),
            (
                "ls $'\"-x",
                "ask",
                "Command contains empty special quotes before dash (potential bypass)",
                true,
            ),
            (
                "ls $\"\"-la",
                "ask",
                "Command contains locale quoting which can hide characters",
                true,
            ),
            (
                "ls ''-la",
                "ask",
                "Command contains empty quotes before dash (potential bypass)",
                true,
            ),
            (
                "ls \"\"-la",
                "ask",
                "Command contains empty quotes before dash (potential bypass)",
                true,
            ),
            (
                "ls ''\"\"-la",
                "ask",
                "Command contains empty quotes before dash (potential bypass)",
                true,
            ),
            (
                "ls \"\"\"-la\"",
                "ask",
                "Command contains empty quote pair adjacent to quoted dash (potential flag obfuscation)",
                true,
            ),
            (
                "ls '''-la'",
                "ask",
                "Command contains empty quote pair adjacent to quoted dash (potential flag obfuscation)",
                true,
            ),
            (
                "ls \"\"\"x\"-la",
                "ask",
                "Command contains consecutive quote characters at word start (potential obfuscation)",
                true,
            ),
            (
                "find . \"-\"exec rm {} +",
                "ask",
                "Command contains quoted characters in flag names",
                true,
            ),
            (
                "find . \"-exec\" rm {} +",
                "ask",
                "Command contains quoted characters in flag names",
                true,
            ),
            (
                "find . \"-\"\"exec\" rm {} +",
                "ask",
                "Command contains quoted characters in flag names",
                true,
            ),
            (
                "find . \"-\"-delete",
                "ask",
                "Command contains quoted characters in flag names",
                true,
            ),
            (
                "find . \"-\"\\exec",
                "ask",
                "Command contains quoted characters in flag names",
                true,
            ),
            (
                "find . \"-\"{exec,delete}",
                "ask",
                "Command contains quoted characters in flag names",
                true,
            ),
            (
                "find . \"-\"$X",
                "ask",
                "Command contains quoted characters in flag names",
                true,
            ),
            (
                "find . \"-\"`x`",
                "ask",
                "Command contains quoted characters in flag names",
                true,
            ),
            ("find . \"--\"", "passthrough", "", false),
            ("find . \"-\" x", "passthrough", "", false),
            ("find . \"-\"*", "passthrough", "", false),
            (
                "find . -e\"xec\"",
                "ask",
                "Command contains quoted characters in flag names",
                true,
            ),
            (
                "find . -dele\"\"te",
                "ask",
                "Command contains quoted characters in flag names",
                true,
            ),
            (
                "find . -name x -\"\"delete",
                "ask",
                "Command contains quoted characters in flag names",
                true,
            ),
            ("cut -d'\"' -f1", "passthrough", "", false),
            ("cut -d\",\" -f1", "passthrough", "", false),
            ("echo $'a'", "passthrough", "", false),
            (
                "echo $'a' | cat",
                "ask",
                "Command contains ANSI-C quoting which can hide characters",
                true,
            ),
            ("make test TEST=\"file.py -v\"", "passthrough", "", false),
            ("grep -e 'x' file", "passthrough", "", false),
            ("ls -la", "passthrough", "", false),
            ("git log --format=\"%h\"", "passthrough", "", false),
            ("find . \\\"-exec", "passthrough", "", false),
            (
                "find . '-'exec",
                "ask",
                "Command contains quoted characters in flag names",
                true,
            ),
            (
                "find . `-`exec",
                "ask",
                "Command contains quoted characters in flag names",
                true,
            ),
            (
                "ls \"-\"la",
                "ask",
                "Command contains quoted characters in flag names",
                true,
            ),
            (
                "git log \"-\"p",
                "ask",
                "Command contains quoted characters in flag names",
                true,
            ),
            (
                "sed --'s|a|b|'",
                "ask",
                "Command contains quoted characters in flag names",
                true,
            ),
            (
                "ls \"-\"\"-\"la",
                "ask",
                "Command contains quoted characters in flag names",
                true,
            ),
            ("ls \"-\"\"\"", "passthrough", "", false),
            (
                "ls \"\" -la",
                "ask",
                "Command contains empty quotes before dash (potential bypass)",
                true,
            ),
            (
                "find . -name '-file'",
                "ask",
                "Command contains quoted characters in flag names",
                true,
            ),
            (
                "ls -l\"a\"",
                "ask",
                "Command contains quoted characters in flag names",
                true,
            ),
            (
                "ls -l\"a b\"",
                "ask",
                "Command contains quoted characters in flag names",
                true,
            ),
            (
                "ls -'l'a",
                "ask",
                "Command contains quoted characters in flag names",
                true,
            ),
            (
                "ls\t\"-\"la",
                "ask",
                "Command contains quoted characters in flag names",
                true,
            ),
            ("ls\u{85}\"-\"la", "passthrough", "", false),
            (
                "ls\u{feff}\"-\"la",
                "ask",
                "Command contains quoted characters in flag names",
                true,
            ),
            ("x=\"-\"la ls", "passthrough", "", false),
            ("ls \"\u{1f600}\" -la", "passthrough", "", false),
            ("ls \"-\u{1f600}\"", "passthrough", "", false),
            ("ls \"\"", "passthrough", "", false),
            ("ls \"-\"", "passthrough", "", false),
        ];
        assert_eq!(
            cases.map(|(command, ..)| (
                command,
                match bash_command_is_safe_deprecated(command) {
                    PermissionResult::Ask {
                        message,
                        is_bash_security_check_for_misparsing,
                        ..
                    } => ("ask", message, is_bash_security_check_for_misparsing),
                    PermissionResult::Passthrough { .. } => ("passthrough", String::new(), false),
                    other => ("other", format!("{other:?}"), false),
                }
            )),
            cases.map(|(command, behavior, message, misparsing)| (
                command,
                (behavior, message.to_string(), misparsing)
            ))
        );
    }

    #[test]
    fn malformed_token_injection_matches_official() {
        let cases = [
            ("echo \"unterminated", "passthrough:No command separators"),
            ("echo \"hi;evil | cat", "ask"),
            ("echo {foo; cat", "ask"),
            (
                "echo foo(bar; cat",
                "passthrough:No malformed token injection detected",
            ),
            (
                "echo {\"hi\":\"hi;evil\"}",
                "passthrough:No command separators",
            ),
            (
                "echo '{\"hi\":\"safe\"}'",
                "passthrough:No command separators",
            ),
            ("echo $?\"a;b\"", "passthrough:No command separators"),
            (
                "echo $?'a;b' && x",
                "passthrough:No malformed token injection detected",
            ),
            ("echo ${a; b", "passthrough:Parse failed, handled elsewhere"),
        ];
        let ask_message = "Command contains ambiguous syntax with command separators that could be misinterpreted";
        assert_eq!(
            cases.map(|(command, _)| (
                command,
                match validate_malformed_token_injection(&context_with_analysis(command, None)) {
                    PermissionResult::Ask { message, .. } if message == ask_message => {
                        "ask".to_string()
                    }
                    PermissionResult::Passthrough { message, .. } =>
                        format!("passthrough:{message}"),
                    other => format!("{other:?}"),
                }
            )),
            cases.map(|(command, outcome)| (command, outcome.to_string()))
        );
    }

    #[test]
    fn tree_sitter_context_short_circuits_the_two_ast_authoritative_validators() {
        let escaped_operator = "find . -exec cat {} \\;";
        assert!(matches!(
            validate_backslash_escaped_operators(&context_with_analysis(escaped_operator, None)),
            PermissionResult::Ask { .. }
        ));
        assert!(matches!(
            validate_backslash_escaped_operators(&context_with_analysis(
                escaped_operator,
                Some(TreeSitterAnalysis::default())
            )),
            PermissionResult::Passthrough { ref message, .. } if message == "No operator nodes in AST"
        ));
        assert!(matches!(
            validate_backslash_escaped_operators(&context_with_analysis(
                escaped_operator,
                Some(TreeSitterAnalysis {
                    has_actual_operator_nodes: true,
                    ..TreeSitterAnalysis::default()
                })
            )),
            PermissionResult::Ask { .. }
        ));

        let desync = "true\n# comment with \" and ;\necho ok";
        assert!(matches!(
            validate_comment_quote_desync(&context_with_analysis(desync, None)),
            PermissionResult::Ask { .. }
        ));
        assert!(matches!(
            validate_comment_quote_desync(&context_with_analysis(
                desync,
                Some(TreeSitterAnalysis::default())
            )),
            PermissionResult::Passthrough { ref message, .. }
                if message == "Tree-sitter quote context is authoritative"
        ));
    }

    audience_tests!(#[test] fn legacy_security_matches_cc_2_1_88_oracle_corpus);

    /// Expected values are CC 2.1.88's `bashCommandIsSafe_DEPRECATED` and
    /// `bashCommandIsSafeAsync_DEPRECATED` (behavior, message and
    /// `isBashSecurityCheckForMisparsing`) under Node 24.12 and Bun 1.4.2,
    /// which agree on every row; the async one with `TREE_SITTER_BASH` and the
    /// parser deviations applied (`CC_PATCH=dev`), as the internal pass runs
    /// it under the oracle's build ([`crate::utils::test_env::tree_sitter_build`]);
    /// without the parser, as in the official build, it is the sync one. The rows are a pick of
    /// 1,814,615 commands (the T10b-2 security corpus,
    /// `tests/fixtures/oracles/generators/t10b2_security_corpus.py`, and the
    /// earlier corpora): every 600th, and the three shortest of each pair of
    /// answers; then 114 written for the branches of the validators rewritten
    /// in T10b-2 (`validateGitCommit`, `validateBraceExpansion`, the two
    /// backslash scanners, `validateMidWordHash`, `stripSafeRedirections`,
    /// JS `trim` and `\s`, IFS, `/proc`, jq, metacharacters, variables, quoted
    /// newlines). Then the line continuations `validateNewlines` lets through
    /// after whitespace (`bashSecurity.ts:924`): of the 172,051 commands of
    /// those corpora with a backslash before an LF or a CR, the three shortest
    /// of each pair of answers, and 20 written for the continuation's edges
    /// (a tab or NEL before the backslash, mid-word, an escaped backslash,
    /// CR LF, a second newline, quotes).
    fn legacy_security_matches_cc_2_1_88_oracle_corpus(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        let _tree_sitter = crate::utils::test_env::tree_sitter_build(audience.is_internal());
        let cell = |result: PermissionResult| match result {
            PermissionResult::Passthrough { message, .. } => {
                serde_json::json!(["passthrough", message, false])
            }
            PermissionResult::Ask {
                message,
                is_bash_security_check_for_misparsing,
                ..
            } => serde_json::json!(["ask", message, is_bash_security_check_for_misparsing]),
            other => serde_json::json!([format!("{other:?}")]),
        };
        let internal = crate::utils::build_profile::build_audience().is_internal();
        let corpus =
            include_str!("../../../tests/fixtures/oracles/bash-security-2.1.88/security.jsonl");
        let mut rows = 0;
        let mismatches = corpus
            .lines()
            .filter_map(|line| {
                rows += 1;
                let row: serde_json::Value = serde_json::from_str(line).unwrap();
                let command = row["s"].as_str().unwrap();
                let actual = (
                    cell(bash_command_is_safe_deprecated(command)),
                    cell(bash_command_is_safe_async_deprecated(command)),
                );
                let expected = (
                    row["sync"].clone(),
                    if internal {
                        row["async_int"].clone()
                    } else {
                        row["sync"].clone()
                    },
                );
                (actual != expected).then(|| (command.to_string(), expected, actual))
            })
            .collect::<Vec<_>>();
        assert_eq!(mismatches, Vec::new());
        assert_eq!(rows, 4934);
    }

    audience_tests!(#[test] fn async_path_lets_tree_sitter_clear_regex_only_false_positives);

    fn async_path_lets_tree_sitter_clear_regex_only_false_positives(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        let _tree_sitter = crate::utils::test_env::tree_sitter_build(audience.is_internal());
        // Regex-only path asks on the escaped `;` of an `-exec` clause.
        assert!(matches!(
            bash_command_is_safe_deprecated("find . -name '*.rs' -exec cat {} \\;"),
            PermissionResult::Ask { .. }
        ));

        let with_ast =
            bash_command_is_safe_async_deprecated("find . -name '*.rs' -exec cat {} \\;");
        if crate::utils::bash::parsed_command::ParsedCommand::parse(
            "find . -name '*.rs' -exec cat {} \\;",
        )
        .and_then(|parsed| parsed.get_tree_sitter_analysis().cloned())
        .is_some()
        {
            assert!(
                matches!(with_ast, PermissionResult::Passthrough { .. }),
                "tree-sitter should clear the escaped-operator false positive, got {with_ast:?}"
            );
        } else {
            assert!(matches!(with_ast, PermissionResult::Ask { .. }));
        }
    }
}
