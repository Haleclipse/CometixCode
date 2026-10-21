//! Maps to: CC `tools/BashTool/sedValidation.ts`.
//!
//! Cross-cutting sed allowlist/denylist validation. This module intentionally
//! returns `ask` rather than trying to execute or persist edits; execution-time
//! `_simulatedSedEdit` handling stays in `BashTool.tsx`/`mod.rs` parity code.
//! CC's patterns use JS `\d`, which is ASCII, so it is written `[0-9]` here.

use crate::tool::ToolPermissionContext;
use crate::types::permissions::PermissionMode;
use crate::utils::bash::shell_quote::{ParseEntry, try_parse_shell_command};
use crate::utils::permissions::permission_result::{PermissionDecisionReason, PermissionResult};
use crate::utils::string_utils::{JsTrim, is_js_whitespace};
use regex::Regex;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SedValidationOptions {
    pub allow_file_writes: bool,
}

/// Maps to CC local `validateFlagsAgainstAllowlist(flags, allowedFlags)`.
fn validate_flags_against_allowlist(flags: &[String], allowed_flags: &[&str]) -> bool {
    for flag in flags {
        if flag.starts_with('-') && !flag.starts_with("--") && flag.chars().count() > 2 {
            for ch in flag.chars().skip(1) {
                let single_flag = format!("-{ch}");
                if !allowed_flags.contains(&single_flag.as_str()) {
                    return false;
                }
            }
        } else if !allowed_flags.contains(&flag.as_str()) {
            return false;
        }
    }
    true
}

/// Maps to CC `isLinePrintingCommand(command, expressions)`.
pub fn is_line_printing_command(command: &str, expressions: &[String]) -> bool {
    let Some(without_sed) = without_sed_prefix(command) else {
        return false;
    };
    let Ok(parsed) = try_parse_shell_command(without_sed, None) else {
        return false;
    };
    let flags = parsed
        .iter()
        .filter_map(|arg| match arg {
            ParseEntry::String(arg) if arg.starts_with('-') && arg != "--" => Some(arg.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();

    let allowed_flags = [
        "-n",
        "--quiet",
        "--silent",
        "-E",
        "--regexp-extended",
        "-r",
        "-z",
        "--zero-terminated",
        "--posix",
    ];
    if !validate_flags_against_allowlist(&flags, &allowed_flags) {
        return false;
    }

    let has_n_flag = flags.iter().any(|flag| {
        flag == "-n"
            || flag == "--quiet"
            || flag == "--silent"
            || (flag.starts_with('-') && !flag.starts_with("--") && flag.contains('n'))
    });
    if !has_n_flag || expressions.is_empty() {
        return false;
    }

    expressions
        .iter()
        .flat_map(|expr| expr.split(';'))
        .all(|cmd| is_print_command(cmd.js_trim()))
}

/// Maps to CC `isPrintCommand(cmd)`.
pub fn is_print_command(cmd: &str) -> bool {
    static PRINT_COMMAND_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:[0-9]+|[0-9]+,[0-9]+)?p$").expect("valid sed print regex")
    });
    !cmd.is_empty() && PRINT_COMMAND_RE.is_match(cmd)
}

/// Maps to CC local `isSubstitutionCommand(...)`.
fn is_substitution_command(
    command: &str,
    expressions: &[String],
    has_file_arguments: bool,
    options: SedValidationOptions,
) -> bool {
    if !options.allow_file_writes && has_file_arguments {
        return false;
    }

    let Some(without_sed) = without_sed_prefix(command) else {
        return false;
    };
    let Ok(parsed) = try_parse_shell_command(without_sed, None) else {
        return false;
    };
    let flags = parsed
        .iter()
        .filter_map(|arg| match arg {
            ParseEntry::String(arg) if arg.starts_with('-') && arg != "--" => Some(arg.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();

    let mut allowed_flags = vec!["-E", "--regexp-extended", "-r", "--posix"];
    if options.allow_file_writes {
        allowed_flags.push("-i");
        allowed_flags.push("--in-place");
    }
    if !validate_flags_against_allowlist(&flags, &allowed_flags) {
        return false;
    }

    let [expr] = expressions else {
        return false;
    };
    // CC `:189` `.trim()`: JS whitespace, so a NEL the shell-quote word kept
    // stays in the expression.
    let expr = expr.js_trim();
    if !expr.starts_with('s') {
        return false;
    }
    let Some(rest) = expr.strip_prefix("s/") else {
        return false;
    };

    let mut delimiter_count = 0usize;
    let mut last_delimiter_byte = None;
    let mut chars = rest.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if ch == '\\' {
            let _ = chars.next();
            continue;
        }
        if ch == '/' {
            delimiter_count += 1;
            last_delimiter_byte = Some(index);
        }
    }
    if delimiter_count != 2 {
        return false;
    }
    let expr_flags = &rest[last_delimiter_byte.unwrap_or(0) + 1..];
    sed_substitution_flags_are_allowed(expr_flags)
}

fn sed_substitution_flags_are_allowed(flags: &str) -> bool {
    let mut digit_count = 0usize;
    for ch in flags.chars() {
        match ch {
            'g' | 'p' | 'i' | 'm' | 'I' | 'M' => {}
            '1'..='9' => digit_count += 1,
            _ => return false,
        }
        if digit_count > 1 {
            return false;
        }
    }
    true
}

/// Maps to CC `sedCommandIsAllowedByAllowlist(command, options)`.
pub fn sed_command_is_allowed_by_allowlist(command: &str, options: SedValidationOptions) -> bool {
    let Ok(expressions) = extract_sed_expressions(command) else {
        return false;
    };
    let has_file_arguments = has_file_args(command);

    let (is_pattern1, is_pattern2) = if options.allow_file_writes {
        (
            false,
            is_substitution_command(command, &expressions, has_file_arguments, options),
        )
    } else {
        (
            is_line_printing_command(command, &expressions),
            is_substitution_command(command, &expressions, has_file_arguments, options),
        )
    };

    if !is_pattern1 && !is_pattern2 {
        return false;
    }
    if is_pattern2 && expressions.iter().any(|expr| expr.contains(';')) {
        return false;
    }
    !expressions
        .iter()
        .any(|expr| contains_dangerous_operations(expr))
}

/// Maps to CC `hasFileArgs(command)`.
pub fn has_file_args(command: &str) -> bool {
    let Some(without_sed) = without_sed_prefix(command) else {
        return false;
    };
    let Ok(parsed) = try_parse_shell_command(without_sed, None) else {
        return true;
    };

    let mut arg_count = 0usize;
    let mut has_e_flag = false;
    let mut index = 0usize;
    while index < parsed.len() {
        // A glob pattern counts as a file argument; other non-string
        // entries are skipped.
        let arg = match &parsed[index] {
            ParseEntry::Glob(_) => return true,
            ParseEntry::String(arg) => arg,
            ParseEntry::Operator(_) | ParseEntry::Comment(_) => {
                index += 1;
                continue;
            }
        };

        if (arg == "-e" || arg == "--expression") && index + 1 < parsed.len() {
            has_e_flag = true;
            index += 2;
            continue;
        }
        if arg.starts_with("--expression=") || arg.starts_with("-e=") {
            has_e_flag = true;
            index += 1;
            continue;
        }
        if arg.starts_with('-') {
            index += 1;
            continue;
        }

        arg_count += 1;
        if has_e_flag || arg_count > 1 {
            return true;
        }
        index += 1;
    }

    false
}

/// Maps to CC `extractSedExpressions(command)`.
pub fn extract_sed_expressions(command: &str) -> Result<Vec<String>, String> {
    let mut expressions = Vec::new();
    let Some(without_sed) = without_sed_prefix(command) else {
        return Ok(expressions);
    };

    static DANGEROUS_EW_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"-e[wWe]|-w[eE]").expect("valid sed dangerous flag-combo regex")
    });
    if DANGEROUS_EW_RE.is_match(without_sed) {
        return Err("Dangerous flag combination detected".to_string());
    }

    let parsed = try_parse_shell_command(without_sed, None)
        .map_err(|error| format!("Malformed shell syntax: {error}"))?;
    let mut found_e_flag = false;
    let mut found_expression = false;
    let mut index = 0usize;
    while index < parsed.len() {
        // Skip non-string arguments (like control operators).
        let ParseEntry::String(arg) = &parsed[index] else {
            index += 1;
            continue;
        };

        if (arg == "-e" || arg == "--expression") && index + 1 < parsed.len() {
            found_e_flag = true;
            if let ParseEntry::String(next_arg) = &parsed[index + 1] {
                expressions.push(next_arg.clone());
                index += 1;
            }
            index += 1;
            continue;
        }
        if let Some(value) = arg.strip_prefix("--expression=") {
            found_e_flag = true;
            expressions.push(value.to_string());
            index += 1;
            continue;
        }
        if let Some(value) = arg.strip_prefix("-e=") {
            found_e_flag = true;
            expressions.push(value.to_string());
            index += 1;
            continue;
        }
        if arg.starts_with('-') {
            index += 1;
            continue;
        }
        if !found_e_flag && !found_expression {
            expressions.push(arg.clone());
            found_expression = true;
            index += 1;
            continue;
        }
        break;
    }

    Ok(expressions)
}

/// Maps to CC local `containsDangerousOperations(expression)`.
fn contains_dangerous_operations(expression: &str) -> bool {
    let cmd = expression.js_trim();
    if cmd.is_empty() {
        return false;
    }

    if cmd.chars().any(|ch| !ch.is_ascii() || ch == '\0') {
        return true;
    }
    if cmd.contains('{') || cmd.contains('}') || cmd.contains('\n') {
        return true;
    }
    if let Some(hash_index) = cmd.find('#') {
        if hash_index == 0 || cmd.as_bytes().get(hash_index - 1) != Some(&b's') {
            return true;
        }
    }

    if cmd.starts_with('!') || regex_is_match(&NEGATION_RE, cmd) {
        return true;
    }
    if regex_is_match(&GNU_STEP_ADDRESS_RE, cmd)
        || cmd.starts_with(',')
        || regex_is_match(&COMMA_OFFSET_RE, cmd)
    {
        return true;
    }
    if cmd.contains("s\\") || regex_is_match(&BACKSLASH_TRICK_RE, cmd) {
        return true;
    }
    if escaped_slash_then_write(cmd) || regex_is_match(&SLASH_SPACE_DANGEROUS_RE, cmd) {
        return true;
    }
    if cmd.starts_with("s/") && !regex_is_match(&STRICT_SLASH_SUBSTITUTION_RE, cmd) {
        return true;
    }
    if cmd.starts_with('s')
        && cmd
            .chars()
            .last()
            .is_some_and(|ch| matches!(ch, 'w' | 'W' | 'e' | 'E'))
        && !proper_substitution_without_dangerous_flags(cmd)
    {
        return true;
    }
    if WRITE_COMMAND_RES.iter().any(|regex| regex.is_match(cmd))
        || EXEC_COMMAND_RES.iter().any(|regex| regex.is_match(cmd))
    {
        return true;
    }
    if let Some(flags) = parse_substitution_flags_any_delimiter(cmd) {
        if flags.chars().any(|ch| matches!(ch, 'w' | 'W' | 'e' | 'E')) {
            return true;
        }
    }
    if parse_y_command_delimiter(cmd).is_some()
        && cmd.chars().any(|ch| matches!(ch, 'w' | 'W' | 'e' | 'E'))
    {
        return true;
    }

    false
}

static NEGATION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[/0-9$]!").expect("valid negation regex"));
static GNU_STEP_ADDRESS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[0-9]\s*~\s*[0-9]|,\s*~\s*[0-9]|\$\s*~\s*[0-9]").expect("valid GNU sed step regex")
});
static COMMA_OFFSET_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r",\s*[+-]").expect("valid sed offset regex"));
static BACKSLASH_TRICK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\\[|#%@]").expect("valid backslash trick regex"));
static SLASH_SPACE_DANGEROUS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/[^/]*\s+[wWeE]").expect("valid slash-space dangerous regex"));
static STRICT_SLASH_SUBSTITUTION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^s/[^/]*/[^/]*/[^/]*$").expect("valid strict sed substitution regex")
});
static WRITE_COMMAND_RES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"^[wW]\s*\S+",
        r"^[0-9]+\s*[wW]\s*\S+",
        r"^\$\s*[wW]\s*\S+",
        r"^/[^/]*/[IMim]*\s*[wW]\s*\S+",
        r"^[0-9]+,[0-9]+\s*[wW]\s*\S+",
        r"^[0-9]+,\$\s*[wW]\s*\S+",
        r"^/[^/]*/[IMim]*,/[^/]*/[IMim]*\s*[wW]\s*\S+",
    ]
    .into_iter()
    .map(|pattern| Regex::new(pattern).expect("valid sed write regex"))
    .collect()
});
static EXEC_COMMAND_RES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"^e",
        r"^[0-9]+\s*e",
        r"^\$\s*e",
        r"^/[^/]*/[IMim]*\s*e",
        r"^[0-9]+,[0-9]+\s*e",
        r"^[0-9]+,\$\s*e",
        r"^/[^/]*/[IMim]*,/[^/]*/[IMim]*\s*e",
    ]
    .into_iter()
    .map(|pattern| Regex::new(pattern).expect("valid sed execute regex"))
    .collect()
});

fn regex_is_match(regex: &LazyLock<Regex>, value: &str) -> bool {
    regex.is_match(value)
}

fn escaped_slash_then_write(cmd: &str) -> bool {
    cmd.find("\\/")
        .is_some_and(|index| cmd[index + 2..].chars().any(|ch| matches!(ch, 'w' | 'W')))
}

fn proper_substitution_without_dangerous_flags(cmd: &str) -> bool {
    parse_substitution_flags_any_delimiter(cmd)
        .is_some_and(|flags| !flags.chars().any(|ch| matches!(ch, 'w' | 'W' | 'e' | 'E')))
}

fn parse_substitution_flags_any_delimiter(cmd: &str) -> Option<&str> {
    let mut chars = cmd.char_indices();
    let (_, first) = chars.next()?;
    if first != 's' {
        return None;
    }
    let (delimiter_index, delimiter) = chars.next()?;
    if delimiter == '\\' || delimiter == '\n' {
        return None;
    }
    let mut seen = 0usize;
    let mut escaped = false;
    for (index, ch) in cmd[delimiter_index + delimiter.len_utf8()..].char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == delimiter {
            seen += 1;
            if seen == 2 {
                let absolute_index = delimiter_index + delimiter.len_utf8() + index;
                return Some(&cmd[absolute_index + delimiter.len_utf8()..]);
            }
        }
    }
    None
}

fn parse_y_command_delimiter(cmd: &str) -> Option<char> {
    let mut chars = cmd.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == 'y' {
            let delimiter = *chars.peek()?;
            if delimiter != '\\' && delimiter != '\n' {
                return Some(delimiter);
            }
        }
    }
    None
}

/// Maps to CC `checkSedConstraints(input, toolPermissionContext)`.
pub fn check_sed_constraints(
    command: &str,
    tool_permission_context: &ToolPermissionContext,
) -> PermissionResult {
    for cmd in crate::utils::bash::commands::split_command_deprecated(command) {
        // CC `:652-653` `cmd.trim()` and `trimmed.split(/\s+/)[0]`: JS
        // whitespace, so a NEL neither trims nor splits.
        let trimmed = cmd.js_trim();
        let base_cmd = trimmed.split(is_js_whitespace).next().unwrap_or_default();
        if base_cmd != "sed" {
            continue;
        }
        let allow_file_writes = tool_permission_context.mode == PermissionMode::AcceptEdits;
        if !sed_command_is_allowed_by_allowlist(trimmed, SedValidationOptions { allow_file_writes })
        {
            return PermissionResult::Ask {
                message: "sed command requires approval (contains potentially dangerous operations)"
                    .to_string(),
                updated_input: None,
                decision_reason: Some(PermissionDecisionReason::Other {
                    reason: "sed command contains operations that require explicit approval (e.g., write commands, execute commands)"
                        .to_string(),
                }),
                suggestions: Vec::new(),
                blocked_path: None,
                metadata: None,
                is_bash_security_check_for_misparsing: false,
                pending_classifier_check: None,
                content_blocks: Vec::new(),
            };
        }
    }

    PermissionResult::Passthrough {
        message: "No dangerous sed operations detected".to_string(),
        decision_reason: None,
        suggestions: Vec::new(),
        blocked_path: None,
        pending_classifier_check: None,
    }
}

/// `command.slice(command.match(/^\s*sed\s+/)[0].length)`, which each of
/// CC's sed checks computes before parsing (`sedValidation.ts:48-51`,
/// `:155-158`, `:308-311`, `:392-395`); JS `\s`, so a BOM is whitespace and
/// NEL is not.
fn without_sed_prefix(command: &str) -> Option<&str> {
    let without_sed = command.js_trim_start().strip_prefix("sed")?;
    if !without_sed.starts_with(is_js_whitespace) {
        return None;
    }
    Some(without_sed.js_trim_start())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Expected values are CC 2.1.88's `sedCommandIsAllowedByAllowlist`
    /// (without and with `allowFileWrites`), `hasFileArgs`,
    /// `extractSedExpressions` (a throw is `{error}` with its message),
    /// `isLinePrintingCommand` and `sedEditParser.ts` `parseSedEditCommand`
    /// run under Bun, on a pick of every outcome from a seeded random run of
    /// 300,000 sed commands; they parse with shell-quote, so operators,
    /// comments, globs, unmatched quotes and `$VAR` (empty without an env)
    /// are CC's.
    #[test]
    fn sed_checks_match_official_oracle_corpus() {
        use serde_json::json;
        let corpus = include_str!("../../../tests/fixtures/oracles/bash-commands-2.1.88/sed.jsonl");
        let mismatches = corpus
            .lines()
            .filter_map(|line| {
                let row: serde_json::Value = serde_json::from_str(line).unwrap();
                let s = row["s"].as_str().unwrap();
                let exprs = extract_sed_expressions(s);
                let actual = json!({
                    "s": s,
                    "allow": sed_command_is_allowed_by_allowlist(s, SedValidationOptions { allow_file_writes: false }),
                    "allowW": sed_command_is_allowed_by_allowlist(s, SedValidationOptions { allow_file_writes: true }),
                    "hasFile": has_file_args(s),
                    "exprs": match &exprs {
                        Ok(expressions) => json!(expressions),
                        Err(error) => json!({"error": error}),
                    },
                    "lineP": is_line_printing_command(s, exprs.as_deref().unwrap_or(&[])),
                    "edit": super::super::sed_edit_parser::parse_sed_edit_command(s).map(|info| json!({
                        "filePath": info.file_path,
                        "pattern": info.pattern,
                        "replacement": info.replacement,
                        "flags": info.flags,
                        "extendedRegex": info.extended_regex,
                    })),
                });
                (actual != row).then(|| (row, actual))
            })
            .collect::<Vec<_>>();
        assert_eq!(mismatches, Vec::new());
    }

    /// `checkSedConstraints` (`sedValidation.ts:644-684`) finds the base
    /// command with `cmd.trim().split(/\s+/)[0]`, JS whitespace: a BOM is
    /// trimmed and splits, so the sed check runs; a NEL does neither, so the
    /// part is no sed command. Expected values are CC 2.1.88's
    /// `checkSedConstraints` under Bun in default mode.
    #[test]
    fn sed_constraints_find_sed_with_js_whitespace_as_official() {
        let cases = [
            ("\u{85}sed 's/a/b/;e'", "passthrough"),
            ("sed\u{85}'s/a/b/;e'", "passthrough"),
            ("\u{feff}sed 's/a/b/;e'", "ask"),
            ("sed\u{feff}'s/a/b/;e'", "ask"),
            ("sed 's/a/b/;e'", "ask"),
            ("sed -n 1p f", "passthrough"),
            (" sed 'e' ", "ask"),
        ];
        let context = ToolPermissionContext::default();
        assert_eq!(
            cases.map(|(command, _)| (
                command,
                match check_sed_constraints(command, &context) {
                    PermissionResult::Ask { .. } => "ask",
                    PermissionResult::Passthrough { .. } => "passthrough",
                    _ => "other",
                }
            )),
            cases
        );
    }

    /// JS `\d` is ASCII: an Arabic-Indic digit is not a sed line address.
    /// Expected values are CC 2.1.88's `isPrintCommand` run under Bun.
    #[test]
    fn print_command_line_numbers_are_ascii_as_official() {
        let cases = [("\u{665}p", false), ("1,\u{665}p", false), ("5p", true)];
        assert_eq!(
            cases.map(|(command, _)| (command, is_print_command(command))),
            cases
        );
    }

    #[test]
    fn line_printing_allowlist_matches_official_strict_forms() {
        let expressions = vec!["1p;2,4p;p".to_string()];
        assert!(is_line_printing_command(
            "sed -nE '1p;2,4p;p' file.txt",
            &expressions
        ));
        assert!(is_print_command("10,200p"));
        assert!(!is_print_command("1w /tmp/out"));
        assert!(!is_line_printing_command(
            "sed -e '1p' file.txt",
            &expressions
        ));
    }

    #[test]
    fn substitution_allowlist_distinguishes_stdout_and_file_write_modes() {
        assert!(sed_command_is_allowed_by_allowlist(
            "sed 's/foo/bar/g'",
            SedValidationOptions::default()
        ));
        assert!(!sed_command_is_allowed_by_allowlist(
            "sed 's/foo/bar/g' file.txt",
            SedValidationOptions::default()
        ));
        assert!(sed_command_is_allowed_by_allowlist(
            "sed -i 's/foo/bar/g' file.txt",
            SedValidationOptions {
                allow_file_writes: true
            }
        ));
        assert!(!sed_command_is_allowed_by_allowlist(
            "sed -i 's/foo/bar/w /tmp/out' file.txt",
            SedValidationOptions {
                allow_file_writes: true
            }
        ));
    }

    #[test]
    fn extraction_and_file_arg_detection_match_official_edge_cases() {
        assert_eq!(
            extract_sed_expressions("sed -n -e '1p' -- file.txt").unwrap(),
            vec!["1p".to_string()]
        );
        assert!(has_file_args("sed -e 's/a/b/' file.txt"));
        assert!(has_file_args("sed 's/a/b/' file.txt"));
        assert!(!has_file_args("sed 's/a/b/'"));
        assert!(extract_sed_expressions("sed -ew file").is_err());
    }

    #[test]
    fn dangerous_sed_operations_are_rejected() {
        for command in [
            "sed -n '1w /tmp/out' file.txt",
            "sed 'e whoami'",
            "sed 's/foo/bar/e'",
            "sed 's/foo/bar/w /tmp/out'",
            "sed 's/foo/bar/;w /tmp/out'",
            "sed '1~2p'",
            "sed 's/foo/bar/ｗ'",
        ] {
            assert!(
                !sed_command_is_allowed_by_allowlist(command, SedValidationOptions::default()),
                "expected rejection: {command}"
            );
        }
    }

    #[test]
    fn check_sed_constraints_returns_official_permission_result_shapes() {
        let default_context = ToolPermissionContext::default();
        assert!(matches!(
            check_sed_constraints("echo hi && sed 's/foo/bar/'", &default_context),
            PermissionResult::Passthrough { ref message, .. }
                if message == "No dangerous sed operations detected"
        ));
        assert!(matches!(
            check_sed_constraints("sed -i 's/foo/bar/' file.txt", &default_context),
            PermissionResult::Ask { ref message, decision_reason: Some(PermissionDecisionReason::Other { .. }), .. }
                if message == "sed command requires approval (contains potentially dangerous operations)"
        ));
        let accept_edits = ToolPermissionContext {
            mode: PermissionMode::AcceptEdits,
            ..ToolPermissionContext::default()
        };
        assert!(matches!(
            check_sed_constraints("sed -i 's/foo/bar/' file.txt", &accept_edits),
            PermissionResult::Passthrough { .. }
        ));
    }
}
