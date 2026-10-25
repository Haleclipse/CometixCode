//! Heredoc extraction and restoration.
//!
//! Maps to: CC `utils/bash/heredoc.ts` (all of it). shell-quote reads `<<` as
//! two `<` redirections, so `commands.rs` extracts heredocs before it parses
//! and restores them after, and `bash_security.rs` hides the bodies of quoted
//! ones from its validators (`quoted_only`).
//!
//! The extraction runs on UTF-16 code units, as the JS string operations it
//! ports do (`indexOf`, `slice`, `split`, `length` and the regex, which has
//! no `u` flag): the indices of [`HeredocInfo`] are code-unit offsets, and the
//! placeholders are spliced in with `slice`'s clamping, so ranges that CC
//! splices out of order come out as CC's. Text goes back to a Rust string with
//! `String::from_utf16_lossy`; only such an out-of-order splice can cut a
//! surrogate pair, which JS would keep as a lone surrogate.

use std::sync::LazyLock;

const HEREDOC_PLACEHOLDER_PREFIX: &str = "__HEREDOC_";
const HEREDOC_PLACEHOLDER_SUFFIX: &str = "__";

const NEWLINE: u16 = b'\n' as u16;
const TAB: u16 = b'\t' as u16;
const BACKSLASH: u16 = b'\\' as u16;
const SINGLE_QUOTE: u16 = b'\'' as u16;
const DOUBLE_QUOTE: u16 = b'"' as u16;
const HASH: u16 = b'#' as u16;

/// Maps to CC `generatePlaceholderSalt()` (`heredoc.ts:35-39`): 8 random
/// bytes as hex, so a command cannot contain a placeholder literally.
fn generate_placeholder_salt() -> String {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).expect("OS randomness for the heredoc placeholder salt");
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Maps to CC `HEREDOC_START_PATTERN` (`heredoc.ts:68-70`). Group 1 is the
/// dash, group 2 the quote of a quoted delimiter and group 3 its word (a
/// leading backslash included, which is literal inside quotes), group 4 the
/// word of an unquoted one (a leading backslash consumed as an escape).
static HEREDOC_START_PATTERN: LazyLock<regress::Regex> = LazyLock::new(|| {
    regress::Regex::new(r#"(?<!<)<<(?!<)(-)?[ \t]*(?:(['"])(\\?\w+)\2|\\?(\w+))"#)
        .expect("valid heredoc start regex")
});

/// Maps to CC `HeredocInfo` (`heredoc.ts:72-85`). The indices are UTF-16
/// code-unit offsets into the command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeredocInfo {
    /// The `<<` operator and delimiter, then the newline before the content
    /// through the closing delimiter.
    pub full_text: String,
    /// The delimiter word, without quotes.
    pub delimiter: String,
    pub operator_start_index: usize,
    /// The end of the operator (exclusive); text on the same line after it
    /// stays in the command.
    pub operator_end_index: usize,
    /// The newline before the content.
    pub content_start_index: usize,
    /// The end of the closing delimiter line (exclusive).
    pub content_end_index: usize,
}

/// Maps to CC `HeredocExtractionResult` (`heredoc.ts:87-92`). `heredocs` keeps
/// the insertion order of CC's `Map`: the last heredoc in the command first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeredocExtractionResult {
    pub processed_command: String,
    pub heredocs: indexmap::IndexMap<String, HeredocInfo>,
}

/// The incremental quote and comment scanner of `extractHeredocs`
/// (`heredoc.ts:186-276`, `advanceScan`): the state just before `pos`. Quote
/// tracking is comment-blind; any physical newline ends a comment, inside
/// quotes too.
#[derive(Default)]
struct Scan {
    pos: usize,
    in_single_quote: bool,
    in_double_quote: bool,
    in_comment: bool,
    /// Inside `"…"`: the previous unit was a backslash.
    dq_escape_next: bool,
    /// Unquoted: the length of the backslash run ending at `pos - 1`.
    pending_backslashes: usize,
}

impl Scan {
    fn advance(&mut self, command: &[u16], target: usize) {
        for &ch in &command[self.pos..target] {
            if ch == NEWLINE {
                self.in_comment = false;
            }
            if self.in_single_quote {
                if ch == SINGLE_QUOTE {
                    self.in_single_quote = false;
                }
                continue;
            }
            if self.in_double_quote {
                if self.dq_escape_next {
                    self.dq_escape_next = false;
                    continue;
                }
                if ch == BACKSLASH {
                    self.dq_escape_next = true;
                    continue;
                }
                if ch == DOUBLE_QUOTE {
                    self.in_double_quote = false;
                }
                continue;
            }
            if ch == BACKSLASH {
                self.pending_backslashes += 1;
                continue;
            }
            let escaped = self.pending_backslashes % 2 == 1;
            self.pending_backslashes = 0;
            if escaped {
                continue;
            }
            if ch == SINGLE_QUOTE {
                self.in_single_quote = true;
            } else if ch == DOUBLE_QUOTE {
                self.in_double_quote = true;
            } else if !self.in_comment && ch == HASH {
                self.in_comment = true;
            }
        }
        self.pos = target;
    }
}

/// A heredoc `extractHeredocs` keeps, in code units of the command.
struct HeredocMatch {
    delimiter: std::ops::Range<usize>,
    operator_start_index: usize,
    operator_end_index: usize,
    content_start_index: usize,
    content_end_index: usize,
}

/// JS `String.prototype.slice(start, end)` with non-negative bounds.
fn js_slice(units: &[u16], start: usize, end: usize) -> &[u16] {
    let end = end.min(units.len());
    let start = start.min(end);
    &units[start..end]
}

/// JS `match(/…/g).length` for a two-unit literal: non-overlapping matches.
fn count_non_overlapping(haystack: &[u16], needle: [u16; 2]) -> usize {
    let mut count = 0;
    let mut index = 0;
    while index + 1 < haystack.len() {
        if haystack[index..index + 2] == needle {
            count += 1;
            index += 2;
        } else {
            index += 1;
        }
    }
    count
}

/// `line.replace(/^\t*/, '')`.
fn strip_leading_tabs(line: &[u16]) -> &[u16] {
    let tabs = line.iter().take_while(|&&unit| unit == TAB).count();
    &line[tabs..]
}

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// Maps to CC `extractHeredocs(command, options)` (`heredoc.ts:113-686`):
/// the command with each heredoc replaced by a salted placeholder (text on
/// the operator's line after it kept), and the placeholders. With
/// `quoted_only`, a heredoc whose delimiter is neither quoted nor escaped is
/// left in place, and so is any quoted one inside or overlapping its body.
/// Where it cannot extract safely the command comes back unchanged.
pub fn extract_heredocs(command: &str, quoted_only: bool) -> HeredocExtractionResult {
    let unchanged = || HeredocExtractionResult {
        processed_command: command.to_string(),
        heredocs: indexmap::IndexMap::new(),
    };

    // `:120-122`.
    if !command.contains("<<") {
        return unchanged();
    }
    // `:138-140`: `$'…'` and `$"…"` would desync the quote tracking.
    if command.contains("$'") || command.contains("$\"") {
        return unchanged();
    }
    let command_units = units(command);
    let first_heredoc_pos = command_units
        .windows(2)
        .position(|window| window == [u16::from(b'<'), u16::from(b'<')])
        .expect("command contains <<");
    // `:145-148`: a backtick before the first `<<`.
    if first_heredoc_pos > 0 && command_units[..first_heredoc_pos].contains(&u16::from(b'`')) {
        return unchanged();
    }
    // `:158-166`: an unclosed `((` before the first `<<`, which may be a
    // bit shift.
    if first_heredoc_pos > 0 {
        let before_heredoc = &command_units[..first_heredoc_pos];
        let open_arith = count_non_overlapping(before_heredoc, [u16::from(b'('); 2]);
        let close_arith = count_non_overlapping(before_heredoc, [u16::from(b')'); 2]);
        if open_arith > close_arith {
            return unchanged();
        }
    }

    let mut heredoc_matches = Vec::<HeredocMatch>::new();
    // `:171-184`: bodies of unquoted heredocs `quoted_only` skipped.
    let mut skipped_heredoc_ranges = Vec::<(usize, usize)>::new();
    let mut scan = Scan::default();

    for found in HEREDOC_START_PATTERN.find_from_ucs2(&command_units, 0) {
        let start_index = found.start();
        scan.advance(&command_units, start_index);

        // `:287-296`: inside quotes or a comment.
        if scan.in_single_quote || scan.in_double_quote || scan.in_comment {
            continue;
        }
        // `:303-305`: `\<<` is a literal `<` and then `<`.
        if scan.pending_backslashes % 2 == 1 {
            continue;
        }
        // `:311-323`: inside the body of a skipped unquoted heredoc.
        if skipped_heredoc_ranges
            .iter()
            .any(|&(content_start, content_end)| {
                start_index > content_start && start_index < content_end
            })
        {
            continue;
        }

        let full_match = &command_units[found.range()];
        let is_dash = found.group(1).is_some();
        let delimiter = found
            .group(3)
            .or_else(|| found.group(4))
            .expect("the heredoc regex captures a delimiter");
        let operator_end_index = found.end();

        // `:340-343`: the closing quote of a quoted delimiter.
        let quote_char = found.group(2).map(|quote| command_units[quote.start]);
        if quote_char.is_some_and(|quote| command_units[operator_end_index - 1] != quote) {
            continue;
        }

        // `:353-354`.
        let is_escaped_delimiter = full_match.contains(&BACKSLASH);
        let is_quoted_or_escaped = quote_char.is_some() || is_escaped_delimiter;

        // `:371-376`: the delimiter word ends at a bash metacharacter.
        if let Some(&next_char) = command_units.get(operator_end_index)
            && !b" \t\n|&;()<>"
                .iter()
                .any(|&meta| u16::from(meta) == next_char)
        {
            continue;
        }

        // `:399-436`: the first newline outside quotes ends the logical
        // line; the body starts after it.
        let mut first_newline_offset = None;
        {
            let mut in_single_quote = false;
            let mut in_double_quote = false;
            let mut k = operator_end_index;
            while k < command_units.len() {
                let ch = command_units[k];
                if in_single_quote {
                    if ch == SINGLE_QUOTE {
                        in_single_quote = false;
                    }
                    k += 1;
                    continue;
                }
                if in_double_quote {
                    if ch == BACKSLASH {
                        k += 2;
                        continue;
                    }
                    if ch == DOUBLE_QUOTE {
                        in_double_quote = false;
                    }
                    k += 1;
                    continue;
                }
                if ch == NEWLINE {
                    first_newline_offset = Some(k - operator_end_index);
                    break;
                }
                let backslash_count = command_units[operator_end_index..k]
                    .iter()
                    .rev()
                    .take_while(|&&unit| unit == BACKSLASH)
                    .count();
                if backslash_count % 2 == 1 {
                    k += 1;
                    continue;
                }
                if ch == SINGLE_QUOTE {
                    in_single_quote = true;
                } else if ch == DOUBLE_QUOTE {
                    in_double_quote = true;
                }
                k += 1;
            }
        }
        // `:439-441`: no body.
        let Some(first_newline_offset) = first_newline_offset else {
            continue;
        };

        // `:455-473`: a backslash-newline continuation on the operator's
        // line.
        let same_line_content =
            &command_units[operator_end_index..operator_end_index + first_newline_offset];
        let trailing_backslashes = same_line_content
            .iter()
            .rev()
            .take_while(|&&unit| unit == BACKSLASH)
            .count();
        if trailing_backslashes % 2 == 1 {
            continue;
        }

        // `:475-525`: the closing delimiter, alone on its line (`<<-` strips
        // leading tabs first). A line that starts with the delimiter and goes
        // on with a closer or metacharacter may close early in bash.
        let content_start_index = operator_end_index + first_newline_offset;
        let after_newline = &command_units[content_start_index + 1..];
        let content_lines = after_newline.split(|&unit| unit == NEWLINE);
        let delimiter_units = &command_units[delimiter.clone()];
        let mut closing_line_end = None;
        let mut line_start = content_start_index + 1;
        for line in content_lines {
            let line_end = line_start + line.len();
            let compared = if is_dash {
                strip_leading_tabs(line)
            } else {
                line
            };
            if compared == delimiter_units {
                closing_line_end = Some(line_end);
                break;
            }
            let eof_check_line = compared;
            if eof_check_line.len() > delimiter_units.len()
                && eof_check_line.starts_with(delimiter_units)
            {
                let char_after_delimiter = eof_check_line[delimiter_units.len()];
                if b")}`|&;(<>"
                    .iter()
                    .any(|&closer| u16::from(closer) == char_after_delimiter)
                {
                    closing_line_end = None;
                    break;
                }
            }
            line_start = line_end + 1;
        }

        // `:537-554`: an unquoted heredoc under `quoted_only` only records
        // its body, to the end of the input when it never closes.
        if quoted_only && !is_quoted_or_escaped {
            skipped_heredoc_ranges.push((
                content_start_index,
                closing_line_end.unwrap_or(command_units.len()),
            ));
            continue;
        }

        // `:557-564`.
        let Some(content_end_index) = closing_line_end else {
            continue;
        };

        // `:587-598`: a body overlapping a skipped one.
        if skipped_heredoc_ranges
            .iter()
            .any(|&(skipped_start, skipped_end)| {
                content_start_index < skipped_end && skipped_start < content_end_index
            })
        {
            continue;
        }

        heredoc_matches.push(HeredocMatch {
            delimiter,
            operator_start_index: start_index,
            operator_end_index,
            content_start_index,
            content_end_index,
        });
    }

    // `:619-621`.
    if heredoc_matches.is_empty() {
        return unchanged();
    }

    // `:626-641`: drop a heredoc whose operator is inside another's body.
    let mut top_level_heredocs = heredoc_matches
        .iter()
        .enumerate()
        .filter(|&(index, candidate)| {
            !heredoc_matches
                .iter()
                .enumerate()
                .any(|(other_index, other)| {
                    other_index != index
                        && candidate.operator_start_index > other.content_start_index
                        && candidate.operator_start_index < other.content_end_index
                })
        })
        .map(|(_, candidate)| candidate)
        .collect::<Vec<_>>();
    if top_level_heredocs.is_empty() {
        return unchanged();
    }

    // `:654-659`: heredocs sharing a body start (one line).
    let content_start_positions = top_level_heredocs
        .iter()
        .map(|heredoc| heredoc.content_start_index)
        .collect::<std::collections::HashSet<_>>();
    if content_start_positions.len() < top_level_heredocs.len() {
        return unchanged();
    }

    // `:663`: replaced from the end; JS `sort` is stable, as `sort_by` is.
    top_level_heredocs.sort_by(|a, b| b.content_end_index.cmp(&a.content_end_index));

    let salt = generate_placeholder_salt();
    let mut processed_command = command_units.clone();
    let mut heredocs = indexmap::IndexMap::new();
    let total = top_level_heredocs.len();
    for (index, heredoc) in top_level_heredocs.into_iter().enumerate() {
        let placeholder_index = total - 1 - index;
        let placeholder = format!(
            "{HEREDOC_PLACEHOLDER_PREFIX}{placeholder_index}_{salt}{HEREDOC_PLACEHOLDER_SUFFIX}"
        );
        // `:608-611`: the operator, then the newline through the closing
        // line, all taken from the original command.
        let mut full_text =
            command_units[heredoc.operator_start_index..heredoc.operator_end_index].to_vec();
        full_text.extend_from_slice(
            &command_units[heredoc.content_start_index..heredoc.content_end_index],
        );
        // `:681-685`, on the command as replaced so far.
        let mut next = js_slice(&processed_command, 0, heredoc.operator_start_index).to_vec();
        next.extend(placeholder.encode_utf16());
        next.extend_from_slice(js_slice(
            &processed_command,
            heredoc.operator_end_index,
            heredoc.content_start_index,
        ));
        next.extend_from_slice(js_slice(
            &processed_command,
            heredoc.content_end_index,
            usize::MAX,
        ));
        processed_command = next;
        heredocs.insert(
            placeholder,
            HeredocInfo {
                full_text: String::from_utf16_lossy(&full_text),
                delimiter: String::from_utf16_lossy(&command_units[heredoc.delimiter.clone()]),
                operator_start_index: heredoc.operator_start_index,
                operator_end_index: heredoc.operator_end_index,
                content_start_index: heredoc.content_start_index,
                content_end_index: heredoc.content_end_index,
            },
        );
    }

    HeredocExtractionResult {
        processed_command: String::from_utf16_lossy(&processed_command),
        heredocs,
    }
}

/// Maps to CC `restoreHeredocs(parts, heredocs)` and its helper
/// `restoreHeredocsInString` (`heredoc.ts:693-720`). Each placeholder is put
/// back with JS `replaceAll`, whose replacement string expands `$$`, `$&`,
/// `` $` `` and `$'` (a heredoc body's `$$` comes back as `$`), in the order
/// of the map: the last heredoc in the command first.
pub fn restore_heredocs(
    parts: Vec<String>,
    heredocs: &indexmap::IndexMap<String, HeredocInfo>,
) -> Vec<String> {
    if heredocs.is_empty() {
        return parts;
    }
    parts
        .into_iter()
        .map(|mut part| {
            for (placeholder, info) in heredocs {
                part =
                    crate::utils::string_utils::js_replace_all(&part, placeholder, &info.full_text);
            }
            part
        })
        .collect()
}

/// The heredoc start of [`line_scan_heredoc_extraction`]: `<<` or `<<-`, then
/// a quoted, escaped or bare word.
static LINE_SCAN_HEREDOC_START: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r#"<<(-)?[ \t]*(?:'((?:\\)?[A-Za-z0-9_]+)'|\"((?:\\)?[A-Za-z0-9_]+)\"|\\([A-Za-z0-9_]+)|([A-Za-z0-9_]+))"#,
    )
    .expect("valid heredoc start regex")
});

/// Whether `target` is outside quotes and comments, scanning from the start
/// with backslash escapes outside single quotes.
fn line_scan_is_unquoted_position(command: &str, target: usize) -> bool {
    let mut single = false;
    let mut double = false;
    let mut comment = false;
    let mut escaped = false;
    for character in command[..target].chars() {
        if character == '\n' {
            comment = false;
        }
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
        if character == '#' && !single && !double {
            comment = true;
        }
    }
    !single && !double && !comment
}

/// The newline after the operator's line and the end of the first line after
/// it that is the delimiter (leading tabs stripped for `<<-`).
fn line_scan_closing_delimiter_range(
    command: &str,
    operator_end: usize,
    delimiter: &str,
    strip_tabs: bool,
) -> Option<(usize, usize)> {
    let line_end = command[operator_end..].find('\n')? + operator_end;
    let mut cursor = line_end + 1;
    while cursor <= command.len() {
        let end = command[cursor..]
            .find('\n')
            .map(|offset| cursor + offset)
            .unwrap_or(command.len());
        let line = &command[cursor..end];
        let comparable = if strip_tabs {
            line.trim_start_matches('\t')
        } else {
            line
        };
        if comparable == delimiter {
            return Some((line_end, end));
        }
        if end == command.len() {
            break;
        }
        cursor = end + 1;
    }
    None
}

/// DEVIATION(SECURITY), Rust-only, for the rule segments of
/// `bash_permissions.rs#rule_segments`: a second reading of where the
/// heredocs are, the one this crate used before [`extract_heredocs`] followed
/// `heredoc.ts`. It takes each `<<` outside quotes and comments (scanned from
/// the start), takes the operator's physical line as the line the body
/// follows, closes the body at the first line that is the delimiter, keeps
/// the heredocs whose operators are outside the others' bodies, and gives up
/// where two share a line. On inputs where `heredoc.ts` reads the bounds
/// wrong (a skipped heredoc whose body holds a `<<`, a quote that runs over
/// the operator's line, a delimiter with a space) the two readings put
/// different text in the bodies, and in 15 commands of a 512,672-command run
/// bash ran an `rm` or a `git push` that only this reading left outside a
/// body. Both readings' segments are matched; this one decides nothing else.
/// Indices are UTF-16 code units, as [`HeredocInfo`]'s are.
pub(crate) fn line_scan_heredoc_extraction(command: &str) -> HeredocExtractionResult {
    let unchanged = || HeredocExtractionResult {
        processed_command: command.to_string(),
        heredocs: indexmap::IndexMap::new(),
    };
    if !command.contains("<<") || command.contains("$'") || command.contains("$\"") {
        return unchanged();
    }
    let first = command.find("<<").unwrap_or_default();
    if command[..first].contains('`') {
        return unchanged();
    }
    let before_first = &command[..first];
    if before_first.matches("((").count() > before_first.matches("))").count() {
        return unchanged();
    }

    // (operator start, operator end, content start, content end, delimiter),
    // byte offsets.
    let mut matches = Vec::<(usize, usize, usize, usize, String)>::new();
    let mut search = 0usize;
    while let Some(captures) = LINE_SCAN_HEREDOC_START.captures(&command[search..]) {
        let matched = captures.get(0).expect("whole heredoc match");
        let start = search + matched.start();
        let end = search + matched.end();
        search = end;
        if command[..start].ends_with('<')
            || command[end..].starts_with('<')
            || !line_scan_is_unquoted_position(command, start)
        {
            continue;
        }
        let Some(delimiter) = captures
            .get(2)
            .or_else(|| captures.get(3))
            .or_else(|| captures.get(4))
            .or_else(|| captures.get(5))
        else {
            continue;
        };
        let Some((content_start, content_end)) = line_scan_closing_delimiter_range(
            command,
            end,
            delimiter.as_str(),
            captures.get(1).is_some(),
        ) else {
            continue;
        };
        matches.push((
            start,
            end,
            content_start,
            content_end,
            delimiter.as_str().to_string(),
        ));
        search = content_end;
    }
    let content_ranges = matches
        .iter()
        .map(|&(operator_start, _, start, end, _)| (operator_start, start, end))
        .collect::<Vec<_>>();
    matches.retain(|&(candidate, ..)| {
        !content_ranges.iter().any(|&(operator_start, start, end)| {
            candidate != operator_start && candidate > start && candidate < end
        })
    });
    let distinct_content_starts = matches
        .iter()
        .map(|&(_, _, content_start, ..)| content_start)
        .collect::<std::collections::HashSet<_>>();
    if matches.is_empty() || distinct_content_starts.len() != matches.len() {
        return unchanged();
    }

    matches.sort_by_key(|&(_, _, _, content_end, _)| std::cmp::Reverse(content_end));
    let salt = generate_placeholder_salt();
    let utf16 = |offset: usize| command[..offset].encode_utf16().count();
    let mut processed_command = command.to_string();
    let mut heredocs = indexmap::IndexMap::new();
    let total = matches.len();
    for (index, (start, end, content_start, content_end, delimiter)) in
        matches.into_iter().enumerate()
    {
        let placeholder = format!(
            "{HEREDOC_PLACEHOLDER_PREFIX}{}_{salt}{HEREDOC_PLACEHOLDER_SUFFIX}",
            total - 1 - index
        );
        processed_command = format!(
            "{}{}{}{}",
            &processed_command[..start],
            placeholder,
            &processed_command[end..content_start],
            &processed_command[content_end..]
        );
        heredocs.insert(
            placeholder,
            HeredocInfo {
                full_text: format!(
                    "{}{}",
                    &command[start..end],
                    &command[content_start..content_end]
                ),
                delimiter,
                operator_start_index: utf16(start),
                operator_end_index: utf16(end),
                content_start_index: utf16(content_start),
                content_end_index: utf16(content_end),
            },
        );
    }
    HeredocExtractionResult {
        processed_command,
        heredocs,
    }
}

/// Maps to CC `containsHeredoc(command)` (`heredoc.ts:731-733`): whether the
/// heredoc start pattern occurs, well-formed or not.
pub fn contains_heredoc(command: &str) -> bool {
    HEREDOC_START_PATTERN
        .find_from_ucs2(&units(command), 0)
        .next()
        .is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `processed_command` with the salt of each placeholder written as
    /// `<salt>`.
    fn normalized(result: &HeredocExtractionResult) -> String {
        let salt = regex::Regex::new(r"__HEREDOC_(\d+)_[0-9a-f]{16}__").unwrap();
        salt.replace_all(&result.processed_command, "__HEREDOC_${1}_<salt>__")
            .into_owned()
    }

    /// Expected values are CC 2.1.88's `extractHeredocs` (both modes) and
    /// `containsHeredoc`, under Node 24.12 and Bun 1.4.2 (equal on every row),
    /// with the placeholder salt written as `<salt>` and indices in UTF-16
    /// code units. The rows are a pick of 436,394 commands that agreed on all
    /// of them: every `<<` command of the earlier corpora (T10a-3, T10a-6's
    /// four, T10a-7's many-`#` one) and the T10b-1 heredoc corpus
    /// (`tests/fixtures/oracles/generators/t10b1_heredoc_corpus.py`); every
    /// 300th, and the three shortest of each output shape (heredocs found in
    /// each mode, whether each mode changed the command, `containsHeredoc`,
    /// the unsafe-compound answer, and the quoting and `<<-` in the command).
    #[test]
    fn extract_heredocs_matches_official_oracle_corpus() {
        let salt = regex::Regex::new(r"(HEREDOC_\d+)_[0-9a-f]{16}__").unwrap();
        let norm = |s: &str| salt.replace_all(s, "${1}_<salt>__").into_owned();
        let extraction = |result: HeredocExtractionResult| {
            serde_json::json!({
                "p": norm(&result.processed_command),
                "h": result.heredocs.iter().map(|(placeholder, info)| serde_json::json!([
                    norm(placeholder),
                    info.full_text,
                    info.delimiter,
                    info.operator_start_index,
                    info.operator_end_index,
                    info.content_start_index,
                    info.content_end_index,
                ])).collect::<Vec<_>>(),
            })
        };
        let corpus = include_str!("../../../tests/fixtures/oracles/heredoc-2.1.88/extract.jsonl");
        let mut rows = 0;
        let mismatches = corpus
            .lines()
            .filter_map(|line| {
                rows += 1;
                let row: serde_json::Value = serde_json::from_str(line).unwrap();
                let s = row["s"].as_str().unwrap();
                let actual = serde_json::json!({
                    "x": extraction(extract_heredocs(s, false)),
                    "q": extraction(extract_heredocs(s, true)),
                    "has": contains_heredoc(s),
                });
                let expected =
                    serde_json::json!({ "x": row["x"], "q": row["q"], "has": row["has"] });
                (actual != expected).then(|| (s.to_string(), expected, actual))
            })
            .collect::<Vec<_>>();
        assert_eq!(mismatches, Vec::new());
        assert_eq!(rows, 2630);
    }

    #[test]
    fn quoted_only_hides_quoted_bodies_and_keeps_unquoted_ones() {
        let cases = [
            ("cat <<'EOF'\n$(id)\nEOF", "cat __HEREDOC_0_<salt>__"),
            ("cat <<EOF\n$(id)\nEOF", "cat <<EOF\n$(id)\nEOF"),
            (
                "cat <<-'EOF'\n\tbody\n\tEOF\necho done",
                "cat __HEREDOC_0_<salt>__\necho done",
            ),
            (
                "cat <<'EOF'; echo same\nbody\nEOF",
                "cat __HEREDOC_0_<salt>__; echo same",
            ),
            // A quoted marker inside an unquoted body is no heredoc.
            (
                "cat <<EOF\n<<'SAFE'\n$(id)\nSAFE\nEOF",
                "cat <<EOF\n<<'SAFE'\n$(id)\nSAFE\nEOF",
            ),
            // An unquoted heredoc before a quoted one on a later line: CC
            // skips the first and still extracts the second.
            (
                "cat <<EOF\n$(id)\nEOF\ncat <<'B'\nbody\nB",
                "cat <<EOF\n$(id)\nEOF\ncat __HEREDOC_0_<salt>__",
            ),
        ];
        assert_eq!(
            cases.map(|(command, _)| normalized(&extract_heredocs(command, true))),
            cases.map(|(_, expected)| expected.to_string())
        );
    }

    #[test]
    fn extract_and_restore_heredocs_round_trip() {
        let command = "cat <<'EOF' && echo done\nbody; $(literal)\nEOF\nprintf tail";
        let extraction = extract_heredocs(command, false);
        assert_eq!(extraction.heredocs.len(), 1);
        assert_eq!(
            normalized(&extraction),
            "cat __HEREDOC_0_<salt>__ && echo done\nprintf tail"
        );
        let placeholder = extraction.heredocs.keys().next().unwrap();
        assert_eq!(
            restore_heredocs(vec![format!("cat {placeholder}")], &extraction.heredocs),
            ["cat <<'EOF'\nbody; $(literal)\nEOF"]
        );
        assert!(contains_heredoc(command));
        assert!(!contains_heredoc("cat <<< x"));
    }
}
