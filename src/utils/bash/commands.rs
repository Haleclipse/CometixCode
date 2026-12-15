//! Bash command splitting helpers.
//!
//! Maps to: CC `utils/bash/commands.ts`.
//!
//! Owns command splitting, legacy compound classification, output-redirection
//! extraction, and help-command detection. Prefix-model extraction remains a
//! separate unported consumer slice.

use super::shell_quote::ParseEntry;
use crate::utils::string_utils::{JsTrim, is_js_whitespace};

const COMMAND_LIST_SEPARATORS: &[&str] = &["&&", "||", ";", ";;", "|"];
pub const ALL_SUPPORTED_CONTROL_OPERATORS: &[&str] = &["&&", "||", ";", ";;", "|", ">&", ">", ">>"];

/// Maps to CC `generatePlaceholders()` (`commands.ts:20-36`): placeholders
/// with a random salt, so a command cannot contain them literally.
struct Placeholders {
    single_quote: String,
    double_quote: String,
    new_line: String,
    escaped_open_paren: String,
    escaped_close_paren: String,
}

fn generate_placeholders() -> Placeholders {
    // Generate 8 random bytes as hex (16 characters) for salt
    let salt = uuid::Uuid::new_v4().simple().to_string()[..16].to_string();
    Placeholders {
        single_quote: format!("__SINGLE_QUOTE_{salt}__"),
        double_quote: format!("__DOUBLE_QUOTE_{salt}__"),
        new_line: format!("__NEW_LINE_{salt}__"),
        escaped_open_paren: format!("__ESCAPED_OPEN_PAREN_{salt}__"),
        escaped_close_paren: format!("__ESCAPED_CLOSE_PAREN_{salt}__"),
    }
}

/// Maps to CC `splitCommandWithOperators(command)` (`commands.ts:85-249`):
/// shell-quote words of the heredoc-extracted, continuation-joined command,
/// each quote and newline followed by a placeholder and each `\(` / `\)`
/// replaced by one, collapsed into one string per command between
/// operators, then mapped back.
pub fn split_command_with_operators(command: &str) -> Vec<String> {
    // Extract heredocs before parsing - shell-quote parses << incorrectly
    split_with_operators_after(command, super::heredoc::extract_heredocs(command, false))
}

/// [`split_command_with_operators`] past its heredoc extraction (`:94`), on
/// the `extraction` given.
fn split_with_operators_after(
    command: &str,
    extraction: super::heredoc::HeredocExtractionResult,
) -> Vec<String> {
    let mut parts: Vec<Option<ParseEntry>> = Vec::new();

    // Generate unique placeholders for this parse to prevent injection attacks
    let placeholders = generate_placeholders();

    // `:96-121`: an odd number of backslashes before a newline is a line
    // continuation; both go, the other backslashes stay.
    let command_with_continuations_joined = join_continuation_lines(&extraction.processed_command);

    // `:123-139`: the parse-failure fallback returns the ORIGINAL command
    // continuation-joined, not the raw original.
    let command_original_joined = join_continuation_lines(command);

    // Try to parse the command to detect malformed syntax. (CC's
    // `replaceAll`s here take placeholders built from constants and a hex
    // salt, which hold no `$`, so `str::replace` is the same.)
    let parse_result = super::shell_quote::try_parse_shell_command(
        &command_with_continuations_joined
            .replace('"', &format!("\"{}", placeholders.double_quote)) // parse() strips out quotes :P
            .replace('\'', &format!("'{}", placeholders.single_quote)) // parse() strips out quotes :P
            .replace('\n', &format!("\n{}\n", placeholders.new_line)) // parse() strips out new lines :P
            .replace("\\(", &placeholders.escaped_open_paren) // parse() converts \( to ( :P
            .replace("\\)", &placeholders.escaped_close_paren), // parse() converts \) to ) :P
        Some(&|var_name: &str| Some(format!("${var_name}"))), // Preserve shell variables
    );

    // `:152-160`: a command shell-quote cannot parse is one part.
    let Ok(parsed) = parse_result else {
        return vec![command_original_joined];
    };

    // If parse returned empty array (empty command)
    if parsed.is_empty() {
        // Special case: empty or whitespace-only string should return empty array
        return Vec::new();
    }

    // 1. Collapse adjacent strings and globs
    for part in parsed {
        let after_string = matches!(parts.last(), Some(Some(ParseEntry::String(_))));
        match &part {
            ParseEntry::String(value) if after_string => {
                if *value == placeholders.new_line {
                    // If the part is NEW_LINE, we want to terminate the previous string and start a new command
                    parts.push(None);
                } else if let Some(Some(ParseEntry::String(last))) = parts.last_mut() {
                    last.push(' ');
                    last.push_str(value);
                }
                continue;
            }
            // If the previous part is a string (not an operator), collapse the glob with it
            ParseEntry::Glob(pattern) if after_string => {
                if let Some(Some(ParseEntry::String(last))) = parts.last_mut() {
                    last.push(' ');
                    last.push_str(pattern);
                }
                continue;
            }
            _ => {}
        }
        parts.push(Some(part));
    }

    // 2. Map tokens to strings
    let string_parts = parts.into_iter().flatten().map(|part| match part {
        ParseEntry::String(part) => part,
        // shell-quote keeps comment text verbatim, including the injected
        // `"PLACEHOLDER` / `'PLACEHOLDER` markers; un-placeholdering them
        // would double each quote. Strip the injected quote first (`:202-219`;
        // the replacements are the `$`-free placeholders).
        ParseEntry::Comment(comment) => {
            let cleaned = comment
                .replace(
                    &format!("\"{}", placeholders.double_quote),
                    &placeholders.double_quote,
                )
                .replace(
                    &format!("'{}", placeholders.single_quote),
                    &placeholders.single_quote,
                );
            format!("#{cleaned}")
        }
        ParseEntry::Glob(pattern) => pattern,
        ParseEntry::Operator(op) => op,
    });

    // 3. Map quotes and escaped parentheses back to their original form
    // (constant replacements: `'`, `"`, `\n`, `\(`, `\)`).
    let new_line = format!("\n{}\n", placeholders.new_line);
    let quoted_parts = string_parts
        .map(|part| {
            part.replace(&placeholders.single_quote, "'")
                .replace(&placeholders.double_quote, "\"")
                .replace(&new_line, "\n")
                .replace(&placeholders.escaped_open_paren, "\\(")
                .replace(&placeholders.escaped_close_paren, "\\)")
        })
        .collect::<Vec<_>>();

    // Restore heredocs that were extracted before parsing
    super::heredoc::restore_heredocs(quoted_parts, &extraction.heredocs)
}

/// The `/\\+\n/g` replacement of `commands.ts:106-121`, `:133-139` and
/// `:677-684`: an odd run of backslashes before a newline loses its last
/// backslash and the newline; an even run is kept with its newline.
pub(crate) fn join_continuation_lines(command: &str) -> String {
    let bytes = command.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] != b'\\' {
            output.push(bytes[index]);
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len() && bytes[index] == b'\\' {
            index += 1;
        }
        if bytes.get(index) == Some(&b'\n') && (index - start) % 2 == 1 {
            output.extend_from_slice(&bytes[start..index - 1]);
            index += 1;
        } else {
            output.extend_from_slice(&bytes[start..index]);
        }
    }
    String::from_utf8(output).unwrap_or_else(|_| command.to_string())
}

/// Maps to CC `filterControlOperators(...)`.
pub fn filter_control_operators(commands_and_operators: Vec<String>) -> Vec<String> {
    commands_and_operators
        .into_iter()
        .filter(|part| !ALL_SUPPORTED_CONTROL_OPERATORS.contains(&part.as_str()))
        .collect()
}

/// Maps to CC `isStaticRedirectTarget` (`utils/bash/commands.ts:47-82`); the
/// `/[\s'"]/` rejection is JS `\s`, so a BOM is whitespace and NEL is not.
fn is_static_redirect_target(target: &str) -> bool {
    !target.is_empty()
        && !target.chars().any(is_js_whitespace)
        && !target.contains(['\'', '"', '$', '`', '*', '?', '[', '{', '~', '(', '<'])
        && !target.starts_with(['#', '!', '=', '&'])
}

/// Maps to CC `splitCommand_DEPRECATED(command)` for the legacy consumers that
/// remain active when the AST path (CC's `TREE_SITTER_BASH` with its shadow
/// off) is unavailable, as in the official build.
pub fn split_command_deprecated(command: &str) -> Vec<String> {
    deprecated_parts_of(split_command_with_operators(command))
}

/// DEVIATION(SECURITY), Rust-only, for `bash_permissions.rs#rule_segments`:
/// [`split_command_deprecated`] with the heredocs where
/// [`line_scan_heredoc_extraction`](super::heredoc::line_scan_heredoc_extraction)
/// reads them instead of `heredoc.ts`.
pub(crate) fn split_with_line_scan_heredocs(command: &str) -> Vec<String> {
    deprecated_parts_of(split_with_operators_after(
        command,
        super::heredoc::line_scan_heredoc_extraction(command),
    ))
}

/// [`split_command_deprecated`] past its `splitCommandWithOperators` call
/// (`:266`): the redirections stripped, then the control operators.
fn deprecated_parts_of(parts: Vec<String>) -> Vec<String> {
    const FILE_DESCRIPTORS: &[&str] = &["0", "1", "2"];
    let mut parts = parts.into_iter().map(Some).collect::<Vec<_>>();
    for index in 0..parts.len() {
        let Some(operator) = parts[index].as_deref() else {
            continue;
        };
        if !matches!(operator, ">&" | ">" | ">>") {
            continue;
        }
        // CC `commands.ts:278-280`: all three neighbours are `.trim()`med.
        let previous = index
            .checked_sub(1)
            .and_then(|previous| parts[previous].as_deref())
            .map(JsTrim::js_trim)
            .map(ToOwned::to_owned);
        let Some(next) = parts
            .get(index + 1)
            .and_then(Option::as_deref)
            .map(JsTrim::js_trim)
        else {
            continue;
        };
        let after_next = parts
            .get(index + 2)
            .and_then(Option::as_deref)
            .map(JsTrim::js_trim);
        let mut effective_next = next;
        if matches!(operator, ">" | ">>")
            && next.len() >= 3
            && next.as_bytes()[next.len() - 2] == b' '
            && FILE_DESCRIPTORS.contains(&&next[next.len() - 1..])
            && after_next.is_some_and(|part| matches!(part, ">" | ">>" | ">&"))
        {
            effective_next = &next[..next.len() - 2];
        }

        let mut strip_third = false;
        let should_strip = if operator == ">&" && FILE_DESCRIPTORS.contains(&next) {
            true
        } else if operator == ">"
            && next == "&"
            && after_next.is_some_and(|value| FILE_DESCRIPTORS.contains(&value))
        {
            strip_third = true;
            true
        } else if operator == ">"
            && next
                .strip_prefix('&')
                .is_some_and(|value| FILE_DESCRIPTORS.contains(&value))
        {
            true
        } else {
            matches!(operator, ">" | ">>") && is_static_redirect_target(effective_next)
        };
        if !should_strip {
            continue;
        }

        if let (Some(previous_index), Some(previous)) = (index.checked_sub(1), previous) {
            if previous.len() >= 3
                && previous.as_bytes()[previous.len() - 2] == b' '
                && FILE_DESCRIPTORS.contains(&&previous[previous.len() - 1..])
            {
                parts[previous_index] = Some(previous[..previous.len() - 2].to_string());
            }
        }
        parts[index] = None;
        parts[index + 1] = None;
        if strip_third {
            parts[index + 2] = None;
        }
    }

    filter_control_operators(
        parts
            .into_iter()
            .flatten()
            .filter(|part| !part.is_empty())
            .collect(),
    )
}

/// Maps to CC `isCommandList(command)` (`commands.ts:538-603`): the
/// shell-quote tokens of the command, heredocs extracted and every quote
/// followed by a placeholder, hold only strings, globs, list separators,
/// `>`/`>>` and `>&` to a standard descriptor. A parse failure is no list.
fn is_command_list(command: &str) -> bool {
    use super::shell_quote::ParseEntry;

    let placeholders = generate_placeholders();
    let extraction = super::heredoc::extract_heredocs(command, false);
    // The replacements are the `$`-free placeholders (constants and a hex salt).
    let Ok(parts) = super::shell_quote::try_parse_shell_command(
        &extraction
            .processed_command
            .replace('"', &format!("\"{}", placeholders.double_quote))
            .replace('\'', &format!("'{}", placeholders.single_quote)),
        Some(&|var_name: &str| Some(format!("${var_name}"))),
    ) else {
        return false;
    };
    for (index, part) in parts.iter().enumerate() {
        let operator = match part {
            ParseEntry::String(_) | ParseEntry::Glob(_) => continue,
            ParseEntry::Comment(_) => return false,
            ParseEntry::Operator(operator) => operator.as_str(),
        };
        if COMMAND_LIST_SEPARATORS.contains(&operator) || matches!(operator, ">" | ">>") {
            continue;
        }
        if operator == ">&"
            && matches!(
                parts.get(index + 1),
                Some(ParseEntry::String(next)) if matches!(next.js_trim(), "0" | "1" | "2")
            )
        {
            continue;
        }
        return false;
    }
    true
}

/// Maps to CC `isUnsafeCompoundCommand_DEPRECATED(command)`
/// (`commands.ts:609-624`): unsafe when shell-quote cannot parse the command
/// (heredocs extracted), or when it splits into several commands that are no
/// plain list.
pub fn is_unsafe_compound_command_deprecated(command: &str) -> bool {
    let extraction = super::heredoc::extract_heredocs(command, false);
    if super::shell_quote::try_parse_shell_command(
        &extraction.processed_command,
        Some(&|var_name: &str| Some(format!("${var_name}"))),
    )
    .is_err()
    {
        return true;
    }
    split_command_deprecated(command).len() > 1 && !is_command_list(command)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExtractOutputRedirectionsResult {
    pub command_without_redirections: String,
    pub redirections: Vec<super::parsed_command::OutputRedirection>,
    pub has_dangerous_redirection: bool,
}

fn entry_string(entry: Option<&ParseEntry>) -> Option<&str> {
    match entry {
        Some(ParseEntry::String(value)) => Some(value),
        _ => None,
    }
}

fn entry_operator(entry: Option<&ParseEntry>, operator: &str) -> bool {
    matches!(entry, Some(ParseEntry::Operator(value)) if value == operator)
}

/// CC `/^\d+$/.test(value)`, JS `\d` being ASCII.
fn is_digits(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

/// CC `handleRedirection`'s local `isFileDescriptor` (`commands.ts:869-870`)
/// and `handleFileDescriptorRedirection`'s `isFdTarget` (`:1107`): the word is
/// trimmed first.
fn is_file_descriptor(entry: Option<&ParseEntry>) -> bool {
    entry_string(entry).is_some_and(|value| is_digits(value.js_trim()))
}

/// JS truthiness of a shell-quote entry, as CC tests it (`commands.ts:735`,
/// `:1133`): a missing entry and the empty word are falsy.
fn is_truthy_entry(entry: Option<&ParseEntry>) -> bool {
    match entry {
        None => false,
        Some(ParseEntry::String(value)) => !value.is_empty(),
        Some(_) => true,
    }
}

fn is_simple_target(entry: Option<&ParseEntry>) -> Option<&str> {
    let target = entry_string(entry)?;
    (!target.is_empty()
        && !target.starts_with(['!', '=', '~'])
        && !target.contains(['$', '`', '*', '?', '[', '{']))
    .then_some(target)
}

fn has_dangerous_expansion(entry: Option<&ParseEntry>) -> bool {
    match entry {
        Some(ParseEntry::Glob(_)) => true,
        Some(ParseEntry::String(target)) if !target.is_empty() => {
            target.contains(['$', '%', '`', '*', '?', '[', '{'])
                || target.starts_with(['!', '=', '~'])
        }
        _ => false,
    }
}

fn push_redirection(
    redirections: &mut Vec<super::parsed_command::OutputRedirection>,
    target: &str,
    operator: &str,
) {
    redirections.push(super::parsed_command::OutputRedirection {
        target: target.to_string(),
        operator: operator.to_string(),
    });
}

/// Maps to CC `handleFileDescriptorRedirection(...)` (`commands.ts:1093-1140`).
fn handle_file_descriptor_redirection(
    fd: &str,
    operator: &str,
    target: Option<&ParseEntry>,
    redirections: &mut Vec<super::parsed_command::OutputRedirection>,
    kept: &mut Vec<ParseEntry>,
    skip_count: usize,
) -> (usize, bool) {
    let is_stdout = fd == "1";
    let simple_target = is_simple_target(target);
    let is_file_target = simple_target.is_some_and(|target| !is_digits(target));
    let is_fd_target = is_file_descriptor(target);
    let _ = kept.pop();

    if !is_fd_target && has_dangerous_expansion(target) {
        return (0, true);
    }
    if is_file_target {
        let target = simple_target.expect("file target checked");
        push_redirection(redirections, target, operator);
        if !is_stdout {
            kept.push(ParseEntry::String(format!("{fd}{operator}")));
            kept.push(ParseEntry::String(target.to_string()));
        }
        return (skip_count, false);
    }
    if !is_stdout {
        kept.push(ParseEntry::String(format!("{fd}{operator}")));
        // CC `:1133` `if (target)`: any entry but the empty word.
        if let Some(target) = target.filter(|target| is_truthy_entry(Some(target))) {
            kept.push(target.clone());
            return (1, false);
        }
    }
    (0, false)
}

fn non_history_bang_target(value: &str) -> Option<&str> {
    let target = value.strip_prefix('!')?;
    let first = target.chars().next()?;
    (!matches!(first, '!' | '-' | '?') && !first.is_ascii_digit()).then_some(target)
}

/// Maps to CC `handleRedirection(...)` (`commands.ts:860-1091`).
fn handle_redirection(
    parts: &[ParseEntry],
    index: usize,
    redirections: &mut Vec<super::parsed_command::OutputRedirection>,
    kept: &mut Vec<ParseEntry>,
) -> (usize, bool) {
    let part = parts.get(index);
    let previous = index.checked_sub(1).and_then(|index| parts.get(index));
    let next = parts.get(index + 1);
    let next_next = parts.get(index + 2);
    let next_next_next = parts.get(index + 3);
    let operator = match part {
        Some(ParseEntry::Operator(operator)) if matches!(operator.as_str(), ">" | ">>") => {
            operator.as_str()
        }
        _ => "",
    };

    if !operator.is_empty() {
        if is_file_descriptor(previous) {
            // CC `prev.trim()` (`:881`, `:896`, `:932`, `:941`).
            let fd = entry_string(previous)
                .expect("descriptor checked")
                .js_trim();
            if entry_string(next) == Some("!") && is_simple_target(next_next).is_some() {
                return handle_file_descriptor_redirection(
                    fd,
                    operator,
                    next_next,
                    redirections,
                    kept,
                    2,
                );
            }
            if entry_string(next) == Some("!") && has_dangerous_expansion(next_next) {
                return (0, true);
            }
            if entry_operator(next, "|") && is_simple_target(next_next).is_some() {
                return handle_file_descriptor_redirection(
                    fd,
                    operator,
                    next_next,
                    redirections,
                    kept,
                    2,
                );
            }
            if entry_operator(next, "|") && has_dangerous_expansion(next_next) {
                return (0, true);
            }
            if let Some(target) = entry_string(next).and_then(non_history_bang_target) {
                let target_entry = ParseEntry::String(target.to_string());
                if has_dangerous_expansion(Some(&target_entry)) {
                    return (0, true);
                }
                return handle_file_descriptor_redirection(
                    fd,
                    operator,
                    Some(&target_entry),
                    redirections,
                    kept,
                    1,
                );
            }
            return handle_file_descriptor_redirection(fd, operator, next, redirections, kept, 1);
        }

        if entry_operator(next, "|") {
            if let Some(target) = is_simple_target(next_next) {
                push_redirection(redirections, target, operator);
                return (2, false);
            }
            if has_dangerous_expansion(next_next) {
                return (0, true);
            }
        }
        if entry_string(next) == Some("!") {
            if let Some(target) = is_simple_target(next_next) {
                push_redirection(redirections, target, operator);
                return (2, false);
            }
            if has_dangerous_expansion(next_next) {
                return (0, true);
            }
        }
        if let Some(target) = entry_string(next).and_then(non_history_bang_target) {
            let target_entry = ParseEntry::String(target.to_string());
            if has_dangerous_expansion(Some(&target_entry)) {
                return (0, true);
            }
            push_redirection(redirections, target, operator);
            return (1, false);
        }
        if entry_operator(next, "&") {
            if entry_string(next_next) == Some("!") {
                if let Some(target) = is_simple_target(next_next_next) {
                    push_redirection(redirections, target, operator);
                    return (3, false);
                }
                if has_dangerous_expansion(next_next_next) {
                    return (0, true);
                }
            }
            if entry_operator(next_next, "|") {
                if let Some(target) = is_simple_target(next_next_next) {
                    push_redirection(redirections, target, operator);
                    return (3, false);
                }
                if has_dangerous_expansion(next_next_next) {
                    return (0, true);
                }
            }
            if let Some(target) = is_simple_target(next_next) {
                push_redirection(redirections, target, operator);
                return (2, false);
            }
            if has_dangerous_expansion(next_next) {
                return (0, true);
            }
        }
        if let Some(target) = is_simple_target(next) {
            push_redirection(redirections, target, operator);
            return (1, false);
        }
        if has_dangerous_expansion(next) {
            return (0, true);
        }
    }

    if entry_operator(part, ">&") {
        if is_file_descriptor(previous) && is_file_descriptor(next) {
            return (0, false);
        }
        if entry_operator(next, "|") {
            if let Some(target) = is_simple_target(next_next) {
                push_redirection(redirections, target, ">");
                return (2, false);
            }
            if has_dangerous_expansion(next_next) {
                return (0, true);
            }
        }
        if entry_string(next) == Some("!") {
            if let Some(target) = is_simple_target(next_next) {
                push_redirection(redirections, target, ">");
                return (2, false);
            }
            if has_dangerous_expansion(next_next) {
                return (0, true);
            }
        }
        if let Some(target) = is_simple_target(next).filter(|_| !is_file_descriptor(next)) {
            push_redirection(redirections, target, ">");
            return (1, false);
        }
        if !is_file_descriptor(next) && has_dangerous_expansion(next) {
            return (0, true);
        }
    }
    (0, false)
}

/// Maps to CC `detectCommandSubstitution(prev, kept, index)`
/// (`utils/bash/commands.ts:1143-1168`): `x$(…)` is a substitution only when
/// a word follows its `)` directly.
fn detect_command_substitution(
    previous: Option<&ParseEntry>,
    kept: &[ParseEntry],
    index: usize,
) -> bool {
    let Some(previous) = entry_string(previous).filter(|previous| !previous.is_empty()) else {
        return false;
    };
    if previous == "$" {
        return true;
    }
    if previous.ends_with('$') {
        if previous.contains('=') && previous.ends_with("=$") {
            return true;
        }
        let mut depth = 1usize;
        let mut cursor = index + 1;
        while cursor < kept.len() && depth > 0 {
            if entry_operator(kept.get(cursor), "(") {
                depth += 1;
            }
            if entry_operator(kept.get(cursor), ")") {
                depth -= 1;
                if depth == 0 {
                    return entry_string(kept.get(cursor + 1))
                        .is_some_and(|after| !after.is_empty() && !after.starts_with(' '));
                }
            }
            cursor += 1;
        }
    }
    false
}

/// Maps to CC `needsQuoting` (`utils/bash/commands.ts:1171-1187`); the
/// whitespace test is `/\s/`.
fn needs_quoting(value: &str) -> bool {
    if value.len() >= 2
        && value.ends_with('>')
        && value
            .trim_end_matches('>')
            .chars()
            .all(|character| character.is_ascii_digit())
    {
        return false;
    }
    value.chars().any(is_js_whitespace) || (value.chars().count() == 1 && "><|&;()".contains(value))
}

fn add_token(result: &mut String, token: &str, no_space: bool) {
    if !result.is_empty() && !no_space {
        result.push(' ');
    }
    result.push_str(token);
}

/// Maps to CC `reconstructCommand(kept, originalCmd)`
/// (`utils/bash/commands.ts:1195-1339`).
fn reconstruct_command(kept: &[ParseEntry], original_command: &str) -> String {
    if kept.is_empty() {
        return original_command.to_string();
    }
    let mut result = String::new();
    let mut command_substitution_depth = 0usize;
    let mut in_process_substitution = false;
    let mut index = 0usize;
    while index < kept.len() {
        let previous = index.checked_sub(1).and_then(|index| kept.get(index));
        let next = kept.get(index + 1);
        match &kept[index] {
            ParseEntry::String(value) => {
                let rendered = if value.contains(['|', '&', ';']) {
                    format!("\"{value}\"")
                } else if needs_quoting(value) {
                    super::shell_quote::quote(&[value])
                } else {
                    value.clone()
                };
                let no_space = result.ends_with('(')
                    || entry_string(previous) == Some("$")
                    || entry_operator(previous, ")");
                if result.ends_with("<(") {
                    result.push(' ');
                    result.push_str(&rendered);
                } else {
                    add_token(&mut result, &rendered, no_space);
                }
            }
            ParseEntry::Glob(pattern) => add_token(&mut result, pattern, false),
            ParseEntry::Comment(_) => {}
            // CC `:1254-1266`: `/^\d+$/` without the trim of
            // `isFileDescriptor`.
            ParseEntry::Operator(operator)
                if operator == ">&"
                    && entry_string(previous).is_some_and(is_digits)
                    && entry_string(next).is_some_and(is_digits) =>
            {
                let previous = entry_string(previous).expect("descriptor checked");
                let next = entry_string(next).expect("descriptor checked");
                if let Some(position) = result.rfind(previous) {
                    result.truncate(position);
                    result.push_str(previous);
                    result.push_str(operator);
                    result.push_str(next);
                }
                index += 1;
            }
            // CC `:1269-1276`: without a delimiter word, `<` falls through to
            // the operator list below.
            ParseEntry::Operator(operator)
                if operator == "<"
                    && entry_operator(next, "<")
                    && entry_string(kept.get(index + 2)).is_some_and(|word| !word.is_empty()) =>
            {
                let delimiter = entry_string(kept.get(index + 2)).expect("delimiter checked");
                add_token(&mut result, delimiter, false);
                index += 2;
            }
            ParseEntry::Operator(operator) if operator == "<<<" => {
                add_token(&mut result, operator, false)
            }
            ParseEntry::Operator(operator) if operator == "(" => {
                let is_command_substitution = detect_command_substitution(previous, kept, index);
                if is_command_substitution || command_substitution_depth > 0 {
                    command_substitution_depth += 1;
                    if result.ends_with(' ') {
                        let _ = result.pop();
                    }
                    result.push('(');
                } else if result.ends_with('$') {
                    if detect_command_substitution(previous, kept, index) {
                        command_substitution_depth += 1;
                        result.push('(');
                    } else {
                        add_token(&mut result, "(", false);
                    }
                } else {
                    let no_space = result.ends_with("<(") || result.ends_with('(');
                    add_token(&mut result, "(", no_space);
                }
            }
            ParseEntry::Operator(operator) if operator == ")" => {
                if in_process_substitution {
                    in_process_substitution = false;
                } else {
                    command_substitution_depth = command_substitution_depth.saturating_sub(1);
                }
                result.push(')');
            }
            ParseEntry::Operator(operator) if operator == "<(" => {
                in_process_substitution = true;
                add_token(&mut result, operator, false);
            }
            ParseEntry::Operator(operator)
                if matches!(
                    operator.as_str(),
                    "&&" | "||" | "|" | ";" | ">" | ">>" | "<"
                ) =>
            {
                add_token(&mut result, operator, false);
            }
            ParseEntry::Operator(_) => {}
        }
        index += 1;
    }
    let result = result.js_trim();
    if result.is_empty() {
        original_command.to_string()
    } else {
        result.to_string()
    }
}

/// Maps to CC `extractOutputRedirections(cmd)` (`utils/bash/commands.ts:634-790`).
/// The command it gives back is rebuilt from shell-quote words
/// (`reconstructCommand`), so quotes and escapes are gone whether or not there
/// was a redirection; on a parse failure it is `cmd` unchanged, flagged
/// dangerous.
pub fn extract_output_redirections(command: &str) -> ExtractOutputRedirectionsResult {
    let extraction = super::heredoc::extract_heredocs(command, false);
    let processed = join_continuation_lines(&extraction.processed_command);
    let parts = match super::shell_quote::try_parse_shell_command(
        &processed,
        Some(&|env: &str| Some(format!("${env}"))),
    ) {
        Ok(parts) => parts,
        Err(_) => {
            return ExtractOutputRedirectionsResult {
                command_without_redirections: command.to_string(),
                has_dangerous_redirection: true,
                ..ExtractOutputRedirectionsResult::default()
            };
        }
    };

    let mut redirected_subshells = std::collections::HashSet::new();
    let mut paren_stack = Vec::new();
    for (index, part) in parts.iter().enumerate() {
        if entry_operator(Some(part), "(") {
            let previous = index.checked_sub(1).and_then(|index| parts.get(index));
            let is_start = index == 0
                || matches!(previous, Some(ParseEntry::Operator(operator)) if matches!(operator.as_str(), "&&" | "||" | ";" | "|"));
            paren_stack.push((index, is_start));
        } else if entry_operator(Some(part), ")") {
            if let Some((opening, is_start)) = paren_stack.pop() {
                let next = parts.get(index + 1);
                if is_start && (entry_operator(next, ">") || entry_operator(next, ">>")) {
                    redirected_subshells.insert(opening);
                    redirected_subshells.insert(index);
                }
            }
        }
    }

    let mut kept = Vec::new();
    let mut redirections = Vec::new();
    let mut has_dangerous_redirection = false;
    let mut command_substitution_depth = 0usize;
    let mut index = 0usize;
    while index < parts.len() {
        let part = &parts[index];
        // CC `:735` `if (!part) continue`: the empty word is dropped.
        if !is_truthy_entry(Some(part)) {
            index += 1;
            continue;
        }
        if (entry_operator(Some(part), "(") || entry_operator(Some(part), ")"))
            && redirected_subshells.contains(&index)
        {
            index += 1;
            continue;
        }
        let previous = index.checked_sub(1).and_then(|index| parts.get(index));
        if entry_operator(Some(part), "(")
            && entry_string(previous).is_some_and(|value| value.ends_with('$'))
        {
            command_substitution_depth += 1;
        } else if entry_operator(Some(part), ")") && command_substitution_depth > 0 {
            command_substitution_depth -= 1;
        }
        if command_substitution_depth == 0 {
            let (skip, dangerous) = handle_redirection(&parts, index, &mut redirections, &mut kept);
            has_dangerous_redirection |= dangerous;
            if skip > 0 {
                index += skip + 1;
                continue;
            }
        }
        kept.push(part.clone());
        index += 1;
    }

    let reconstructed = reconstruct_command(&kept, &processed);
    let command_without_redirections =
        super::heredoc::restore_heredocs(vec![reconstructed], &extraction.heredocs)
            .into_iter()
            .next()
            .unwrap_or_else(|| command.to_string());
    ExtractOutputRedirectionsResult {
        command_without_redirections,
        redirections,
        has_dangerous_redirection,
    }
}

/// Maps to CC `isHelpCommand(command)` (`commands.ts:388-436`). shell-quote
/// words without an env, so a `$NAME` is an empty word and fails the
/// alphanumeric test; operators are skipped, so CC takes `foo; rm --help` as a
/// help command. Rust has no caller yet (CC's is the Haiku prefix pre-check,
/// `commands.ts:507`).
pub fn is_help_command(command: &str) -> bool {
    let trimmed = command.js_trim();

    // Check if command ends with --help
    if !trimmed.ends_with("--help") {
        return false;
    }

    // Reject commands with quotes, as they might be trying to bypass restrictions
    if trimmed.contains('"') || trimmed.contains('\'') {
        return false;
    }

    // Parse the command to check for other flags
    let Ok(tokens) = super::shell_quote::try_parse_shell_command(trimmed, None) else {
        return false;
    };

    let mut found_help = false;

    // Only allow alphanumeric tokens (besides --help); `/^[a-zA-Z0-9]+$/`.
    // Entries that are not strings (operators, globs, comments) are skipped.
    for token in &tokens {
        let ParseEntry::String(token) = token else {
            continue;
        };
        if token.starts_with('-') {
            if token == "--help" {
                found_help = true;
            } else {
                return false;
            }
        } else if token.is_empty() || !token.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return false;
        }
    }

    found_help
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitter_preserves_quoted_operators_and_splits_top_level_compounds() {
        assert_eq!(
            split_command_with_operators("printf 'a|b' && git status; echo done"),
            ["printf 'a|b'", "&&", "git status", ";", "echo done"]
        );
        assert_eq!(
            split_command_deprecated("printf 'a|b' && git status; echo done"),
            ["printf 'a|b'", "git status", "echo done"]
        );
    }

    #[test]
    fn redirect_comment_subshell_and_unsupported_operator_matrix_matches_cc_2_1_88() {
        let fixtures: &[(&str, &[&str], &[&str])] = &[
            ("echo x > out", &["echo x", ">", "out"], &["echo x"]),
            (
                "echo x > /dev/null 2>&1",
                &["echo x", ">", "/dev/null 2", ">&", "1"],
                &["echo x"],
            ),
            (
                "echo x &> out",
                &["echo x", "&", ">", "out"],
                &["echo x", "&"],
            ),
            (
                "echo $(printf x; rm file)",
                &["echo $", "(", "printf x", ";", "rm file", ")"],
                &["echo $", "(", "printf x", "rm file", ")"],
            ),
            (
                "(cd a && pwd) || true",
                &["(", "cd a", "&&", "pwd", ")", "||", "true"],
                &["(", "cd a", "pwd", ")", "true"],
            ),
            (
                "echo hi # x && rm file",
                &["echo hi", "# x && rm file"],
                &["echo hi", "# x && rm file"],
            ),
            (
                "find . -exec echo {} \\; | head",
                &["find . -exec echo {} ;", "|", "head"],
                &["find . -exec echo {} ;", "head"],
            ),
            (
                "printf x |& cat",
                &["printf x", "|&", "cat"],
                &["printf x", "|&", "cat"],
            ),
            (
                "printf x & sleep 1",
                &["printf x", "&", "sleep 1"],
                &["printf x", "&", "sleep 1"],
            ),
            ("echo > &1", &["echo", ">", "&", "1"], &["echo"]),
        ];
        for (command, with_operators, deprecated) in fixtures {
            assert_eq!(
                split_command_with_operators(command),
                *with_operators,
                "with operators: {command:?}"
            );
            assert_eq!(
                split_command_deprecated(command),
                *deprecated,
                "deprecated: {command:?}"
            );
        }
    }

    /// Whitespace here is JS `\s` (shell-quote's word boundary, CC's
    /// `/[\s'"]/` static-target test and its `.trim()` calls): a BOM splits
    /// words and makes a redirect target dynamic, NEL is word content (so a
    /// trailing `2\u{85}` is not a descriptor to strip), and the parts around
    /// a redirect are trimmed before they are tested (`:278-280`). Expected
    /// values are CC 2.1.88's `splitCommandWithOperators` /
    /// `splitCommand_DEPRECATED` run under Bun.
    #[test]
    fn split_whitespace_matches_official_js_class() {
        let fixtures: &[(&str, &[&str], &[&str])] = &[
            (
                "echo x > out\u{feff}put",
                &["echo x", ">", "out put"],
                &["echo x", "out put"],
            ),
            (
                "echo x > out\u{85}put",
                &["echo x", ">", "out\u{85}put"],
                &["echo x"],
            ),
            (
                "echo\u{feff}hi there",
                &["echo hi there"],
                &["echo hi there"],
            ),
            (
                "echo\u{85}hi there",
                &["echo\u{85}hi there"],
                &["echo\u{85}hi there"],
            ),
            ("echo x > \\ foo", &["echo x", ">", " foo"], &["echo x"]),
            ("echo x >  foo\\ ", &["echo x", ">", "foo "], &["echo x"]),
            ("echo x \u{feff}# c", &["echo x", "# c"], &["echo x", "# c"]),
            (
                "cat a \u{feff}2 > out",
                &["cat a 2", ">", "out"],
                &["cat a"],
            ),
            ("echo x >&\u{feff}1", &["echo x", ">&", "1"], &["echo x"]),
            (
                "cat a 2\u{85} > out",
                &["cat a 2\u{85}", ">", "out"],
                &["cat a 2\u{85}"],
            ),
            ("echo x > & \\ 1", &["echo x", ">", "&", " 1"], &["echo x"]),
            ("cat a \\ 2 > out", &["cat a  2", ">", "out"], &["cat a "]),
        ];
        assert_eq!(
            fixtures
                .iter()
                .map(|(command, _, _)| (
                    *command,
                    split_command_with_operators(command),
                    split_command_deprecated(command)
                ))
                .collect::<Vec<_>>(),
            fixtures
                .iter()
                .map(|(command, with_operators, deprecated)| (
                    *command,
                    with_operators.iter().map(|part| part.to_string()).collect(),
                    deprecated.iter().map(|part| part.to_string()).collect()
                ))
                .collect::<Vec<(&str, Vec<String>, Vec<String>)>>()
        );
    }

    /// CC `isCommandList` (`commands.ts:586`) trims the part after `>&` with
    /// `.trim()`: NEL stays, so `1\u{85}` is not a descriptor and the list
    /// is unsafe; a BOM before the descriptor splits words instead. Expected
    /// values are CC 2.1.88's `isUnsafeCompoundCommand_DEPRECATED` and
    /// `splitCommand_DEPRECATED` run under Bun.
    #[test]
    fn compound_descriptor_trim_matches_official_js_class() {
        let cases: [(&str, bool, &[&str]); 3] = [
            (
                "echo a >&1\u{85}; echo b",
                true,
                &["echo a", "1\u{85}", "echo b"],
            ),
            ("echo a >&1; echo b", false, &["echo a", "echo b"]),
            ("echo a >&\u{feff}1; echo b", false, &["echo a", "echo b"]),
        ];
        assert_eq!(
            cases.map(|(command, _, _)| (
                command,
                is_unsafe_compound_command_deprecated(command),
                split_command_deprecated(command)
            )),
            cases.map(|(command, unsafe_compound, parts)| (
                command,
                unsafe_compound,
                parts
                    .iter()
                    .map(|part| part.to_string())
                    .collect::<Vec<_>>()
            ))
        );
    }

    /// CC `isUnsafeCompoundCommand_DEPRECATED` (`commands.ts:609-624`) is
    /// unsafe only when shell-quote fails to parse or when several commands
    /// are no plain list (`isCommandList`, `:538-603`); a trailing backslash
    /// parses as an escaped nothing, which the split keeps as a trailing
    /// space. Expected values are CC 2.1.88's `splitCommandWithOperators`,
    /// `splitCommand_DEPRECATED` and `isUnsafeCompoundCommand_DEPRECATED` run
    /// under Bun.
    #[test]
    fn compound_safety_and_trailing_backslash_match_official_shell_quote_parse() {
        let cases: [(&str, &[&str], &[&str], bool); 11] = [
            (
                "cat x && rm -rf y \\",
                &["cat x", "&&", "rm -rf y "],
                &["cat x", "rm -rf y "],
                false,
            ),
            ("rm -rf x\\", &["rm -rf x"], &["rm -rf x"], false),
            ("\\", &[""], &[], false),
            ("rm -rf x \\", &["rm -rf x "], &["rm -rf x "], false),
            (
                "echo a \\ && ls",
                &["echo a  ", "&&", "ls"],
                &["echo a  ", "ls"],
                false,
            ),
            (
                "(echo hi)",
                &["(", "echo hi", ")"],
                &["(", "echo hi", ")"],
                true,
            ),
            (
                "echo ${a b} && rm x",
                &["echo ${a b} && rm x"],
                &["echo ${a b} && rm x"],
                true,
            ),
            (
                "echo \"unterminated",
                &["echo \"unterminated"],
                &["echo \"unterminated"],
                false,
            ),
            (
                "echo a; echo b",
                &["echo a", ";", "echo b"],
                &["echo a", "echo b"],
                false,
            ),
            (
                "echo a & echo b",
                &["echo a", "&", "echo b"],
                &["echo a", "&", "echo b"],
                true,
            ),
            (
                "echo a >&1; echo b",
                &["echo a", ">&", "1", ";", "echo b"],
                &["echo a", "echo b"],
                false,
            ),
        ];
        let owned = |parts: &[&str]| {
            parts
                .iter()
                .map(|part| part.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            cases.map(|(command, _, _, _)| (
                command,
                split_command_with_operators(command),
                split_command_deprecated(command),
                is_unsafe_compound_command_deprecated(command)
            )),
            cases.map(|(command, with_operators, deprecated, unsafe_compound)| (
                command,
                owned(with_operators),
                owned(deprecated),
                unsafe_compound
            ))
        );
    }

    /// CC `needsQuoting` (`commands.ts:1181`) quotes on `/\s/`: a BOM is
    /// quoted when the command is rebuilt, NEL is not, so a NEL word keeps a
    /// `#` that `quote()` would have escaped. Expected values are CC 2.1.88's
    /// `extractOutputRedirections` run under Bun.
    #[test]
    fn rebuilt_command_quotes_only_js_whitespace() {
        let cases = [
            ("echo \u{85} > out", "echo \u{85}"),
            ("echo \"a\u{feff}b\" > out", "echo 'a\u{feff}b'"),
            ("echo \"a\u{85}b\" > out", "echo a\u{85}b"),
            ("echo \"a\u{85}#\" > out", "echo a\u{85}#"),
            ("echo \"a\u{feff}#\" > out", "echo 'a\u{feff}#'"),
        ];
        assert_eq!(
            cases.map(|(command, _)| (
                command,
                extract_output_redirections(command).command_without_redirections
            )),
            cases.map(|(command, rebuilt)| (command, rebuilt.to_string()))
        );
    }

    #[test]
    fn heredoc_extraction_restoration_matches_cc_command_boundaries() {
        let command = "cat <<'EOF' && echo done\nbody; $(literal)\nEOF\nprintf tail";
        assert_eq!(
            split_command_with_operators(command),
            [
                "cat <<'EOF'\nbody; $(literal)\nEOF",
                "&&",
                "echo done",
                "printf tail",
            ]
        );
        assert_eq!(
            split_command_deprecated(command),
            [
                "cat <<'EOF'\nbody; $(literal)\nEOF",
                "echo done",
                "printf tail",
            ]
        );
    }

    /// Expected values are CC 2.1.88's `splitCommandWithOperators`,
    /// `splitCommand_DEPRECATED`, `isUnsafeCompoundCommand_DEPRECATED` and
    /// `extractOutputRedirections` run under Bun, on a pick of every shape
    /// (comments, placeholders shell-quote left behind, `\(`, continuations,
    /// single heredocs, redirections, special parameters, unmatched quotes)
    /// from a seeded random run of 500,000 commands, and on the heredoc rows
    /// of `heredoc.rs`'s oracle (`heredoc-2.1.88/extract.jsonl`, under Node
    /// and Bun, several heredocs per command included). The random salts of
    /// `generatePlaceholders` and heredoc placeholders that CC leaves in a
    /// part are written as `<salt>`.
    #[test]
    fn shell_quote_consumers_match_official_oracle_corpus() {
        let salt = regex::Regex::new(
            r"(SINGLE_QUOTE|DOUBLE_QUOTE|NEW_LINE|ESCAPED_OPEN_PAREN|ESCAPED_CLOSE_PAREN|HEREDOC_\d+)_[0-9a-f]{16}__",
        )
        .unwrap();
        let norm = |s: &str| salt.replace_all(s, "${1}_<salt>__").into_owned();
        let corpus = [
            include_str!("../../../tests/fixtures/oracles/bash-commands-2.1.88/consumers.jsonl"),
            include_str!("../../../tests/fixtures/oracles/heredoc-2.1.88/extract.jsonl"),
        ];
        let mismatches = corpus
            .iter()
            .flat_map(|file| file.lines())
            .filter_map(|line| {
                let full: serde_json::Value = serde_json::from_str(line).unwrap();
                let row = serde_json::json!({
                    "s": full["s"],
                    "split": full["split"],
                    "dep": full["dep"],
                    "unsafe": full["unsafe"],
                    "redir": full["redir"],
                });
                let s = row["s"].as_str().unwrap();
                let redir = extract_output_redirections(s);
                let actual = serde_json::json!({
                    "s": s,
                    "split": split_command_with_operators(s).iter().map(|part| norm(part)).collect::<Vec<_>>(),
                    "dep": split_command_deprecated(s).iter().map(|part| norm(part)).collect::<Vec<_>>(),
                    "unsafe": is_unsafe_compound_command_deprecated(s),
                    "redir": {
                        "commandWithoutRedirections": norm(&redir.command_without_redirections),
                        "redirections": redir.redirections.iter().map(|r| serde_json::json!({
                            "target": norm(&r.target),
                            "operator": r.operator,
                        })).collect::<Vec<_>>(),
                        "hasDangerousRedirection": redir.has_dangerous_redirection,
                    },
                });
                (actual != row).then(|| (row, actual))
            })
            .collect::<Vec<_>>();
        assert_eq!(mismatches, Vec::new());
    }

    /// CC puts heredocs back with JS `replaceAll` (`heredoc.ts:693-703`), so
    /// the body's `$$` is `$`, `$&` is the placeholder itself and `` $` `` the
    /// part before it; `$1` and `$<n>` stay. Expected values are CC 2.1.88's
    /// `splitCommandWithOperators` and `extractOutputRedirections` under Bun,
    /// with the random placeholder salt written as `<salt>`.
    #[test]
    fn heredoc_restore_expands_js_replacement_patterns_as_official() {
        let salt = regex::Regex::new(r"(HEREDOC_\d+)_[0-9a-f]{16}__").unwrap();
        let norm = |s: &str| salt.replace_all(s, "${1}_<salt>__").into_owned();
        let cases = [
            (
                "cat <<EOF\na $$ b $& c $` d\nEOF",
                vec!["cat <<EOF\na $ b __HEREDOC_0_<salt>__ c cat  d\nEOF"],
                "cat <<EOF\na $ b __HEREDOC_0_<salt>__ c cat  d\nEOF",
            ),
            (
                "echo x && cat <<EOF > out\n$$\nEOF",
                vec!["echo x", "&&", "cat <<EOF\n$\nEOF", ">", "out"],
                "echo x && cat <<EOF\n$\nEOF",
            ),
            (
                "cat <<\"EOF\"\n$$$$ $1 $<n>\nEOF",
                vec!["cat <<\"EOF\"\n$$ $1 $<n>\nEOF"],
                "cat <<\"EOF\"\n$$ $1 $<n>\nEOF",
            ),
        ];
        assert_eq!(
            cases
                .iter()
                .map(|(command, _, _)| (
                    split_command_with_operators(command)
                        .iter()
                        .map(|part| norm(part))
                        .collect::<Vec<_>>(),
                    norm(&extract_output_redirections(command).command_without_redirections),
                ))
                .collect::<Vec<_>>(),
            cases
                .iter()
                .map(|(_, parts, rebuilt)| (
                    parts
                        .iter()
                        .map(|part| part.to_string())
                        .collect::<Vec<_>>(),
                    rebuilt.to_string(),
                ))
                .collect::<Vec<_>>()
        );
    }

    /// shell-quote's chunker skips an unmatched quote, so the `&&` after it
    /// still splits the command; a line continuation is joined first.
    /// Expected values are CC 2.1.88's `splitCommand_DEPRECATED` under Bun.
    #[test]
    fn unmatched_quote_and_continuation_split_as_official() {
        assert_eq!(
            split_command_deprecated("echo 'x && rm file"),
            ["echo 'x", "rm file"]
        );
        assert_eq!(split_command_deprecated("ec\\\nho ok"), ["echo ok"]);
    }

    #[test]
    fn output_redirection_matrix_matches_cc_2_1_88_legacy_owner() {
        let simple = extract_output_redirections("echo x 2>err >out");
        assert_eq!(simple.command_without_redirections, "echo x 2> err");
        assert_eq!(
            simple.redirections,
            [
                super::super::parsed_command::OutputRedirection {
                    target: "err".to_string(),
                    operator: ">".to_string(),
                },
                super::super::parsed_command::OutputRedirection {
                    target: "out".to_string(),
                    operator: ">".to_string(),
                },
            ]
        );
        assert!(!simple.has_dangerous_redirection);

        for (command, without, target) in [
            ("echo x >!out", "echo x", "out"),
            ("echo x >|out", "echo x", "out"),
            ("echo x >>&! out", "echo x", "out"),
            ("(echo x) > out", "echo x", "out"),
            (
                "echo $(printf x > inner) > outer",
                "echo $(printf x > inner)",
                "outer",
            ),
            ("echo x > \\\n/etc/passwd", "echo x", "/etc/passwd"),
        ] {
            let extracted = extract_output_redirections(command);
            assert_eq!(
                extracted.command_without_redirections, without,
                "{command:?}"
            );
            assert_eq!(extracted.redirections.len(), 1, "{command:?}");
            assert_eq!(extracted.redirections[0].target, target, "{command:?}");
            assert!(!extracted.has_dangerous_redirection, "{command:?}");
        }

        for command in [
            "echo x > '$HOME/literal'",
            "echo x > $HOME/out",
            "echo x > ~/out",
            "echo x > *.log",
            "echo x > `pwd`/out",
        ] {
            let extracted = extract_output_redirections(command);
            assert!(extracted.redirections.is_empty(), "{command:?}");
            assert!(extracted.has_dangerous_redirection, "{command:?}");
        }

        let heredoc = extract_output_redirections("cat <<'EOF' > out\n$HOME > hidden\nEOF");
        assert_eq!(
            heredoc.command_without_redirections,
            "cat <<'EOF'\n$HOME > hidden\nEOF"
        );
        assert_eq!(heredoc.redirections[0].target, "out");
    }

    /// CC `extractOutputRedirections` (`commands.ts:634-790`) rebuilds the
    /// command from shell-quote words, so quotes and escapes are gone
    /// (`'rm'` is `rm`), with or without a redirection. It skips empty words
    /// (`:735`), reads a descriptor after `trim()` (`:869-870`, `:1107`),
    /// keeps whatever entry follows an unhandled descriptor redirection
    /// (`:1131-1137`), keeps `<` when no delimiter follows `< <`
    /// (`:1269-1276`, `:1333`), and spaces `x$(…)` apart unless text follows
    /// the `)` (`detectCommandSubstitution`, `:1143-1168`). Expected values are
    /// CC 2.1.88's `extractOutputRedirections` run under Bun.
    #[test]
    fn extract_output_redirections_rebuilds_words_as_official() {
        let cases: [(&str, &str, Vec<(&str, &str)>, bool); 39] = [
            ("'rm' -rf x", "rm -rf x", vec![], false),
            ("r''m -rf x", "rm -rf x", vec![], false),
            ("\"rm\" -rf x", "rm -rf x", vec![], false),
            ("r\\m -rf x", "rm -rf x", vec![], false),
            ("git 'push' origin", "git push origin", vec![], false),
            (
                "echo hi && 'rm' -rf x",
                "echo hi && rm -rf x",
                vec![],
                false,
            ),
            ("echo '' x", "echo x", vec![], false),
            ("echo '' x > out", "echo x", vec![("out", ">")], false),
            ("echo x$(date)", "echo x$ (date)", vec![], false),
            (
                "echo x$(date) > out",
                "echo x$ (date)",
                vec![("out", ">")],
                false,
            ),
            (
                "echo $(date) > out",
                "echo $(date)",
                vec![("out", ">")],
                false,
            ),
            ("a=$(date) > out", "a=$(date)", vec![("out", ">")], false),
            (
                "echo x$(date)y > out",
                "echo x$(date)y",
                vec![("out", ">")],
                false,
            ),
            ("cat < < ''", "cat < <", vec![], false),
            ("cat < < '' > out", "cat < <", vec![("out", ">")], false),
            ("echo x 2> ;", "echo x 2> ;", vec![], false),
            ("echo x 2> ''", "echo x 2> >", vec![], false),
            (
                "echo x 2> '' > out",
                "echo x 2> >",
                vec![("out", ">")],
                false,
            ),
            ("echo ' 2'> out", "echo 2> out", vec![("out", ">")], false),
            (
                "echo x ' 2'>&1 > out",
                "echo x ' 2'",
                vec![("out", ">")],
                false,
            ),
            ("echo x ' 2'>&1", "echo x ' 2' 1", vec![], false),
            (
                "echo \"a b\" > out",
                "echo 'a b'",
                vec![("out", ">")],
                false,
            ),
            (
                "echo \"a;b\" > out",
                "echo \"a;b\"",
                vec![("out", ">")],
                false,
            ),
            ("echo > out", "echo", vec![("out", ">")], false),
            ("> out", "> out", vec![("out", ">")], false),
            (
                "echo hi > /dev/null",
                "echo hi",
                vec![("/dev/null", ">")],
                false,
            ),
            ("echo x 2>&1", "echo x 2>&1", vec![], false),
            (
                "echo x 2>err >out",
                "echo x 2> err",
                vec![("err", ">"), ("out", ">")],
                false,
            ),
            ("echo 'a  b'", "echo 'a  b'", vec![], false),
            (
                "grep foo file.txt > out.txt",
                "grep foo file.txt",
                vec![("out.txt", ">")],
                false,
            ),
            ("echo é😀 > out", "echo é😀", vec![("out", ">")], false),
            (
                "echo x >> out 2>> err",
                "echo x 2>> err",
                vec![("out", ">>"), ("err", ">>")],
                false,
            ),
            ("(echo hi) > out", "echo hi", vec![("out", ">")], false),
            (
                "echo x > out; echo y",
                "echo x ; echo y",
                vec![("out", ">")],
                false,
            ),
            (
                "cat <<'EOF' > out\nhi\nEOF",
                "cat <<'EOF'\nhi\nEOF",
                vec![("out", ">")],
                false,
            ),
            (
                "echo 'it'\"'\"'s' > out",
                "echo it's",
                vec![("out", ">")],
                false,
            ),
            ("echo a\\ b > out", "echo 'a b'", vec![("out", ">")], false),
            ("echo ${", "echo ${", vec![], true),
            ("echo \\\n > out", "echo", vec![("out", ">")], false),
        ];
        let actual = cases
            .iter()
            .map(|(command, ..)| {
                let extracted = extract_output_redirections(command);
                (
                    *command,
                    extracted.command_without_redirections,
                    extracted
                        .redirections
                        .into_iter()
                        .map(|redirection| (redirection.target, redirection.operator))
                        .collect::<Vec<_>>(),
                    extracted.has_dangerous_redirection,
                )
            })
            .collect::<Vec<_>>();
        let expected = cases
            .iter()
            .map(|(command, rebuilt, redirections, dangerous)| {
                (
                    *command,
                    rebuilt.to_string(),
                    redirections
                        .iter()
                        .map(|(target, operator)| (target.to_string(), operator.to_string()))
                        .collect::<Vec<_>>(),
                    *dangerous,
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);
    }

    #[test]
    fn help_command_matches_official_restrictions() {
        assert!(is_help_command("python module --help"));
        assert!(!is_help_command("python -m module --help"));
        assert!(!is_help_command("python 'module' --help"));
        assert!(!is_help_command("./python --help"));
    }

    /// CC `isHelpCommand` trims and tokenizes on JS `\s`: a BOM separates and
    /// is trimmed, NEL is part of a token. Expected values are CC 2.1.88 run
    /// under Bun.
    #[test]
    fn help_command_whitespace_matches_official_js_class() {
        let cases = [
            ("foo\u{feff}--help", true),
            ("\u{feff}foo --help\u{feff}", true),
            ("foo\u{85}--help", false),
            ("foo --help\u{85}", false),
        ];
        assert_eq!(
            cases.map(|(command, _)| (command, is_help_command(command))),
            cases
        );
    }
}
