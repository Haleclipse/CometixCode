//! Maps to: npm `ignore` 7.0.5 (`node_modules/ignore/index.js`, the dependency
//! `../rebuild` consumes, not a CC source file — same classification as
//! `utils/zod` and `utils/fuse`).
//!
//! CC calls `ignore()` at these ported sites —
//!
//!   - `utils/permissions/filesystem.ts:989` (`matchingRuleForInput`)
//!   - `skills/loadSkillsDir.ts:1012` (conditional skills)
//!   - `utils/claudemd.ts:1395` (conditional rules)
//!   - `hooks/fileSuggestions.ts:217` (`.ignore` / `.rgignore`)
//!
//! (and `utils/worktree.ts:423`, `.worktreeinclude`, not ported yet). Before
//! this module each site used the `ignore` crate's gitignore matcher, whose
//! semantics differ: it tests a path from the path upward and the first level
//! with a match wins, where node-ignore walks parent-first and an ignored
//! parent cannot be re-included; it folds case on a byte regex, ASCII only,
//! where node-ignore compiles `new RegExp(source, 'i')`; and `[!a]`, `\d`,
//! `?` on a non-ASCII character, descending ranges and the reported rule all
//! came out differently.
//!
//! The port keeps node-ignore's layers: the `REPLACERS` turn a pattern into an
//! ECMAScript regex source, each replacer's regex and callback as written in
//! the source; `regress` (an ECMAScript engine) compiles it with the `i` flag
//! and without `u`, over UTF-16 code units, as `new RegExp(str, 'i')` does;
//! `_t` tests a path parent-first with the `RuleManager.test` state machine.
//! The result caches (`_ignoreCache`, `_testCache`) only save work and are not
//! kept. node-ignore compiles a rule's regex on its first test and throws there
//! if the source is invalid (`[é-a]` survives `sanitizeRange`, which only looks
//! at `[0-z]`, and is a descending range); the regex is built up front here,
//! and the throw (`IgnoreError::InvalidRegex`) happens at that same first
//! test.

use crate::utils::string_utils::js_regex_replace_all_with;
use regress::{Match, Regex};
use std::sync::LazyLock;

fn js_regex(source: &str) -> Regex {
    Regex::with_flags(source, "").expect("node-ignore regex literal")
}

macro_rules! js_regexes {
    ($($name:ident = $source:expr;)*) => {
        $(static $name: LazyLock<Regex> = LazyLock::new(|| js_regex($source));)*
    };
}

js_regexes! {
    REGEX_TEST_BLANK_LINE = r"^\s+$";
    REGEX_INVALID_TRAILING_BACKSLASH = r"(?:[^\\]|^)\\$";
    REGEX_REPLACE_LEADING_EXCAPED_EXCLAMATION = r"^\\!";
    REGEX_REPLACE_LEADING_EXCAPED_HASH = r"^\\#";
    REGEX_SPLITALL_CRLF = r"\r?\n";
    REGEX_TEST_INVALID_PATH = r"^\.{0,2}\/|^\.{1,2}$";
    REGEX_REGEXP_RANGE = r"([0-z])-([0-z])";
    REGEX_REPLACE_TRAILING_WILDCARD = r"(^|\\\/)?\\\*$";
    // REPLACERS, in order. The BOM source is the regex escape, spelled out
    // so the file holds no invisible character: `^` `\` `u` `FEFF`.
    REPLACER_BOM = &format!("^\\{}FEFF", 'u');
    REPLACER_TRAILING_SPACES = r"((?:\\\\)*?)(\\?\s+)$";
    REPLACER_ESCAPED_SPACE = r"(\\+?)\s";
    REPLACER_METACHARACTERS = r"[\\$.|*+(){^]";
    REPLACER_QUESTION_MARK = r"(?!\\)\?";
    REPLACER_LEADING_SLASH = r"^\/";
    REPLACER_SLASH = r"\/";
    REPLACER_LEADING_DOUBLE_STAR = r"^\^*\\\*\\\*\\\/";
    REPLACER_STARTING = r"^(?=[^^])";
    STARTING_HAS_INNER_SLASH = r"\/(?!$)";
    REPLACER_TWO_GLOBSTARS = r"\\\/\\\*\\\*(?=\\\/|$)";
    REPLACER_INTERMEDIATE_WILDCARDS = r"(^|[^\\]+)(\\\*)+(?=.+)";
    ESCAPED_STAR = r"\\\*";
    REPLACER_UNESCAPE = r"\\\\\\(?=[$.|*+(){^])";
    REPLACER_DOUBLE_BACKSLASH = r"\\\\";
    REPLACER_RANGE = r"(\\)?\[([^\]/]*?)(\\*)($|\])";
    REPLACER_ENDING = r"(?:[^*])$";
    ENDS_WITH_SLASH = r"\/$";
}

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn group<'s>(string: &'s [u16], matched: &Match, index: usize) -> Option<&'s [u16]> {
    matched.group(index).map(|range| &string[range])
}

fn test(regex: &Regex, string: &[u16]) -> bool {
    regex.find_from_ucs2(string, 0).next().is_some()
}

/// `string.replace(regex, fn)` for a regex without the `g` flag.
fn replace_first(
    string: &[u16],
    regex: &Regex,
    replace: impl FnOnce(&Match) -> Vec<u16>,
) -> Vec<u16> {
    match regex.find_from_ucs2(string, 0).next() {
        Some(matched) => [
            &string[..matched.start()],
            &replace(&matched),
            &string[matched.end()..],
        ]
        .concat(),
        None => string.to_vec(),
    }
}

/// `string.replace(regex, fn)` for a regex with the `g` flag.
fn replace_all(string: &[u16], regex: &Regex, replace: impl FnMut(&Match) -> Vec<u16>) -> Vec<u16> {
    js_regex_replace_all_with(string, regex, replace)
}

fn concat(parts: &[&[u16]]) -> Vec<u16> {
    parts.concat()
}

/// `sanitizeRange`: a descending `[0-z]` range is removed.
fn sanitize_range(range: &[u16]) -> Vec<u16> {
    replace_all(range, &REGEX_REGEXP_RANGE, |matched| {
        let from = group(range, matched, 1).unwrap_or_default();
        let to = group(range, matched, 2).unwrap_or_default();
        if from.first() <= to.first() {
            range[matched.range()].to_vec()
        } else {
            Vec::new()
        }
    })
}

/// `cleanRangeBackSlash`: drop the odd trailing backslash.
fn clean_range_back_slash(slashes: &[u16]) -> &[u16] {
    &slashes[..slashes.len() - slashes.len() % 2]
}

/// `makeRegexPrefix(pattern)`: the `REPLACERS` applied in order, each callback
/// bound to the pattern (`startingReplacer` reads it as `this`). With
/// `gitignore_spec_classes` (see [`ignore_with_gitignore_spec_classes`]) the
/// range replacer negates `[!…]`/`[^…]` and a final pass turns `\` before an
/// ASCII letter or digit into that character.
fn make_regex_prefix(pattern: &[u16], gitignore_spec_classes: bool) -> Vec<u16> {
    let backslash = units("\\");
    // After the replacers a written `[\^a]` and `[^a]` look the same.
    let caret_may_be_escaped = pattern.windows(3).any(|window| window == units(r"[\^"));
    let mut prev = pattern.to_vec();

    prev = replace_first(&prev, &REPLACER_BOM, |_| Vec::new());
    let current = prev;
    prev = replace_first(&current, &REPLACER_TRAILING_SPACES, |matched| {
        let m1 = group(&current, matched, 1).unwrap_or_default();
        let m2 = group(&current, matched, 2).unwrap_or_default();
        let space = if m2.starts_with(&backslash) { " " } else { "" };
        concat(&[m1, &units(space)])
    });
    let current = prev;
    prev = replace_all(&current, &REPLACER_ESCAPED_SPACE, |matched| {
        let m1 = group(&current, matched, 1).unwrap_or_default();
        concat(&[&m1[..m1.len() - m1.len() % 2], &units(" ")])
    });
    let current = prev;
    prev = replace_all(&current, &REPLACER_METACHARACTERS, |matched| {
        concat(&[&backslash, &current[matched.range()]])
    });
    prev = replace_all(&prev, &REPLACER_QUESTION_MARK, |_| units("[^/]"));
    prev = replace_first(&prev, &REPLACER_LEADING_SLASH, |_| units("^"));
    prev = replace_all(&prev, &REPLACER_SLASH, |_| units(r"\/"));
    prev = replace_first(&prev, &REPLACER_LEADING_DOUBLE_STAR, |_| {
        units(r"^(?:.*\/)?")
    });
    prev = replace_first(&prev, &REPLACER_STARTING, |_| {
        if !test(&STARTING_HAS_INNER_SLASH, pattern) {
            units(r"(?:^|\/)")
        } else {
            units("^")
        }
    });
    let current = prev;
    prev = replace_all(&current, &REPLACER_TWO_GLOBSTARS, |matched| {
        if matched.start() + 6 < current.len() {
            units(r"(?:\/[^\/]+)*")
        } else {
            units(r"\/.+")
        }
    });
    let current = prev;
    prev = replace_all(&current, &REPLACER_INTERMEDIATE_WILDCARDS, |matched| {
        let p1 = group(&current, matched, 1).unwrap_or_default();
        let p2 = group(&current, matched, 2).unwrap_or_default();
        let unescaped = replace_all(p2, &ESCAPED_STAR, |_| units(r"[^\/]*"));
        concat(&[p1, &unescaped])
    });
    prev = replace_all(&prev, &REPLACER_UNESCAPE, |_| backslash.clone());
    prev = replace_all(&prev, &REPLACER_DOUBLE_BACKSLASH, |_| backslash.clone());
    let current = prev;
    prev = replace_all(&current, &REPLACER_RANGE, |matched| {
        let lead_escape = group(&current, matched, 1);
        let range = group(&current, matched, 2).unwrap_or_default();
        let end_escape = group(&current, matched, 3).unwrap_or_default();
        let close = group(&current, matched, 4).unwrap_or_default();
        if lead_escape == Some(backslash.as_slice()) {
            concat(&[
                &units(r"\["),
                range,
                clean_range_back_slash(end_escape),
                close,
            ])
        } else if close == units("]").as_slice() {
            if end_escape.len() % 2 == 0 {
                let negated = gitignore_spec_classes
                    .then(|| spec_negated_class_rest(range, end_escape, caret_may_be_escaped))
                    .flatten();
                match negated {
                    // wildmatch never lets a bracket match `/`; a lookahead
                    // keeps `\/` out of the class, where it could form a
                    // range with a leading `-`.
                    Some(rest) => concat(&[&units(r"(?!\/)[^"), rest, &units("]")]),
                    None => concat(&[&units("["), &sanitize_range(range), end_escape, &units("]")]),
                }
            } else {
                units("[]")
            }
        } else {
            units("[]")
        }
    });
    let current = prev;
    let prefix = replace_first(&current, &REPLACER_ENDING, |matched| {
        let matched_text = &current[matched.range()];
        if test(&ENDS_WITH_SLASH, matched_text) {
            concat(&[matched_text, &units("$")])
        } else {
            concat(&[matched_text, &units(r"(?=$|\/$)")])
        }
    });
    if gitignore_spec_classes {
        literal_alphanumeric_escapes(&prefix)
    } else {
        prefix
    }
}

/// For [`ignore_with_gitignore_spec_classes`]: the members after the `!`
/// (or the replacers' `\^`) of a bracket the spec reading negates, when the
/// negation can be written exactly. Anything wildmatch reads in a way this
/// cannot reproduce keeps node-ignore's reading, which adds nothing to the
/// union: no members left (`[!]`, `[!]]`), an escape (`[!a-\d]`), a POSIX
/// class (`[![:alpha:]]`), a range `sanitizeRange` would drop (`[!c-a]`,
/// where wildmatch still counts the first character), or a caret the pattern
/// may have escaped (`[\^a]`).
fn spec_negated_class_rest<'r>(
    range: &'r [u16],
    end_escape: &[u16],
    caret_may_be_escaped: bool,
) -> Option<&'r [u16]> {
    let rest = range.strip_prefix(units("!").as_slice()).or_else(|| {
        (!caret_may_be_escaped)
            .then(|| range.strip_prefix(units(r"\^").as_slice()))
            .flatten()
    })?;
    let exact = !rest.is_empty()
        && end_escape.is_empty()
        && !rest.contains(&u16::from(b'\\'))
        && !rest.contains(&u16::from(b'['))
        && sanitize_range(rest) == rest;
    exact.then_some(rest)
}

/// For [`ignore_with_gitignore_spec_classes`]: `\` before an ASCII letter or
/// digit becomes that character. node-ignore's own escapes all precede a
/// punctuation character, so only escapes written in the pattern change.
fn literal_alphanumeric_escapes(source: &[u16]) -> Vec<u16> {
    let backslash = u16::from(b'\\');
    let mut output = Vec::with_capacity(source.len());
    let mut index = 0;
    while index < source.len() {
        let unit = source[index];
        if unit == backslash && index + 1 < source.len() {
            let next = source[index + 1];
            if u8::try_from(next).is_ok_and(|byte| byte.is_ascii_alphanumeric()) {
                output.push(next);
            } else {
                output.extend([unit, next]);
            }
            index += 2;
        } else {
            output.push(unit);
            index += 1;
        }
    }
    output
}

/// `checkPattern`: a non-blank line that does not end in a lone backslash and
/// is not a `#` comment.
fn check_pattern(pattern: &str) -> bool {
    let pattern_units = units(pattern);
    !pattern.is_empty()
        && !test(&REGEX_TEST_BLANK_LINE, &pattern_units)
        && !test(&REGEX_INVALID_TRAILING_BACKSLASH, &pattern_units)
        && !pattern.starts_with('#')
}

/// `IgnoreRule`, with its `regex` (`MODE_IGNORE`) compiled up front.
#[derive(Debug)]
pub struct IgnoreRule {
    /// The pattern as added (`rule.pattern`), which CC maps back to its rule.
    pub pattern: String,
    pub negative: bool,
    /// The string handed to `new RegExp(…, 'i')`, compared with node-ignore's.
    #[cfg(test)]
    source: String,
    regex: Option<Regex>,
}

impl IgnoreRule {
    /// `createRule(pattern, ignoreCase)` and `IgnoreRule._make(MODE_IGNORE)`.
    fn new(pattern: &str, ignore_case: bool, gitignore_spec_classes: bool) -> Self {
        let mut body = units(pattern);
        let negative = pattern.starts_with('!');
        if negative {
            body.remove(0);
        }
        body = replace_first(&body, &REGEX_REPLACE_LEADING_EXCAPED_EXCLAMATION, |_| {
            units("!")
        });
        body = replace_first(&body, &REGEX_REPLACE_LEADING_EXCAPED_HASH, |_| units("#"));
        let prefix = make_regex_prefix(&body, gitignore_spec_classes);
        let source = replace_first(&prefix, &REGEX_REPLACE_TRAILING_WILDCARD, |matched| {
            // TRAILING_WILD_CARD_REPLACERS[MODE_IGNORE]
            let p1 = group(&prefix, matched, 1).unwrap_or_default();
            let head = if p1.is_empty() {
                units("[^/]*")
            } else {
                concat(&[p1, &units("[^/]+")])
            };
            concat(&[&head, &units(r"(?=$|\/$)")])
        });
        let flags = if ignore_case { "i" } else { "" };
        let regex = Regex::from_unicode(source.iter().map(|unit| u32::from(*unit)), flags).ok();
        Self {
            pattern: pattern.to_string(),
            negative,
            regex,
            #[cfg(test)]
            source: String::from_utf16_lossy(&source),
        }
    }

    /// `rule[MODE_IGNORE].test(path)`; node-ignore compiles the regex here,
    /// on the rule's first test, and throws if the source is invalid.
    fn matches(&self, path: &[u16]) -> Result<bool, IgnoreError> {
        let Some(regex) = self.regex.as_ref() else {
            return Err(IgnoreError::InvalidRegex(self.pattern.clone()));
        };
        Ok(test(regex, path))
    }
}

/// `TestResult`.
#[derive(Debug, Clone, Copy, Default)]
pub struct TestResult<'a> {
    pub ignored: bool,
    pub unignored: bool,
    pub rule: Option<&'a IgnoreRule>,
}

/// The errors `checkPath` throws under the default strict path check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathError {
    /// `TypeError: path must not be empty`
    Empty,
    /// ``RangeError: path should be a `path.relative()`d string, but got "…"``
    NotRelative(String),
}

impl std::fmt::Display for PathError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => f.write_str("path must not be empty"),
            Self::NotRelative(path) => write!(
                f,
                "path should be a `path.relative()`d string, but got \"{path}\""
            ),
        }
    }
}

impl std::error::Error for PathError {}

/// What `test`/`ignores`/`filter` throw: `checkPath`'s errors, the
/// `SyntaxError` of a rule whose regex source is invalid, raised when the
/// state machine first tests that rule, or a path past Rust's bounds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IgnoreError {
    Path(PathError),
    /// The rule's pattern as added.
    InvalidRegex(String),
    /// Rust-only: a path of more than [`MAX_PATH_DEPTH`] segments, thrown
    /// before any rule is tested, with the message of the `RangeError`
    /// node-ignore's one recursion per directory level throws once the
    /// engine's stack runs out (measured cold: Node 24 between 5,000 and
    /// 6,000 levels, Bun 1.4 between 30,000 and 40,000, both lower once
    /// warm). The bound is not that limit: see [`MAX_PATH_DEPTH`].
    TooDeep,
    /// Rust-only: a path longer than [`MAX_PATH_UNITS`] UTF-16 units. CC
    /// tests such a path when it is shallow.
    TooLong,
}

impl std::fmt::Display for IgnoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Path(error) => error.fmt(f),
            Self::InvalidRegex(pattern) => {
                write!(f, "Invalid regular expression for pattern {pattern:?}")
            }
            Self::TooDeep => f.write_str("Maximum call stack size exceeded"),
            Self::TooLong => write!(f, "path is longer than {MAX_PATH_UNITS} UTF-16 units"),
        }
    }
}

impl std::error::Error for IgnoreError {}

/// The most segments a path tested by [`Ignore::test`] may have. Testing
/// takes time proportional to the depth times the length (every parent is
/// matched), and no path with more segments can be opened through one path:
/// Windows' longest path, 32,767 units, holds at most 16,384 segments, and
/// macOS and Linux `PATH_MAX` far fewer. Between Node's stack limit (about
/// 5,000) and this bound Node's CC throws and Rust tests the path, as Bun's CC
/// does (listed under PORTING Honest seams).
pub const MAX_PATH_DEPTH: usize = 16_384;

/// The longest path, in UTF-16 units, [`Ignore::test`] tests: Windows'
/// longest path. It bounds the time a deep path of long segments takes.
pub const MAX_PATH_UNITS: usize = 32_767;

impl From<PathError> for IgnoreError {
    fn from(error: PathError) -> Self {
        Self::Path(error)
    }
}

/// What `add` takes: a string is split into lines (`/\r?\n/`, empty lines
/// dropped), an array adds each element as one pattern.
pub trait Patterns {
    fn for_each_pattern(self, add: &mut dyn FnMut(&str));
}

impl Patterns for &str {
    fn for_each_pattern(self, add: &mut dyn FnMut(&str)) {
        let string = units(self);
        let mut start = 0;
        for matched in REGEX_SPLITALL_CRLF.find_from_ucs2(&string, 0) {
            let line = String::from_utf16_lossy(&string[start..matched.start()]);
            if !line.is_empty() {
                add(&line);
            }
            start = matched.end();
        }
        let line = String::from_utf16_lossy(&string[start..]);
        if !line.is_empty() {
            add(&line);
        }
    }
}

impl Patterns for &String {
    fn for_each_pattern(self, add: &mut dyn FnMut(&str)) {
        self.as_str().for_each_pattern(add);
    }
}

impl<S: AsRef<str>> Patterns for &[S] {
    fn for_each_pattern(self, add: &mut dyn FnMut(&str)) {
        for pattern in self {
            add(pattern.as_ref());
        }
    }
}

impl<S: AsRef<str>> Patterns for &Vec<S> {
    fn for_each_pattern(self, add: &mut dyn FnMut(&str)) {
        self.as_slice().for_each_pattern(add);
    }
}

/// `Ignore`, constructed with the default options CC uses
/// (`ignorecase: true`, `allowRelativePaths: false`).
#[derive(Debug)]
pub struct Ignore {
    rules: Vec<IgnoreRule>,
    ignore_case: bool,
    gitignore_spec_classes: bool,
}

/// The `ignore()` factory with no options.
pub fn ignore() -> Ignore {
    Ignore {
        rules: Vec::new(),
        ignore_case: true,
        gitignore_spec_classes: false,
    }
}

/// DEVIATION(SECURITY), Rust-only: `ignore()` with two places read the way
/// the gitignore specification (git's wildmatch) reads them instead of
/// node-ignore: a `[!…]` or `[^…]` bracket negates (and, as every bracket in
/// wildmatch, never matches `/`), and a backslash before an ASCII letter or
/// digit is that literal character (`\d` is `d`). node-ignore takes `!` and
/// `^` as class members and passes `\d`, `\w`, `\s`, `\b`… through as regex
/// escapes. Permission deny and ask rules, which CC documents as following
/// the gitignore specification, are matched with this as well as with
/// `ignore()`. Listed under PORTING Honest seams.
pub(crate) fn ignore_with_gitignore_spec_classes() -> Ignore {
    Ignore {
        gitignore_spec_classes: true,
        ..ignore()
    }
}

impl Ignore {
    /// `add(pattern)`: valid patterns become rules in order.
    pub fn add(&mut self, patterns: impl Patterns) -> &mut Self {
        let ignore_case = self.ignore_case;
        let gitignore_spec_classes = self.gitignore_spec_classes;
        patterns.for_each_pattern(&mut |pattern| {
            if check_pattern(pattern) {
                self.rules.push(IgnoreRule::new(
                    pattern,
                    ignore_case,
                    gitignore_spec_classes,
                ));
            }
        });
        self
    }

    /// `ignores(path)`.
    pub fn ignores(&self, path: &str) -> Result<bool, IgnoreError> {
        let path = self.check_path(path)?;
        Ok(self.t(&path, false)?.ignored)
    }

    /// `test(path)`.
    pub fn test(&self, path: &str) -> Result<TestResult<'_>, IgnoreError> {
        let path = self.check_path(path)?;
        self.t(&path, true)
    }

    /// `filter(paths)`: the paths not ignored, failing on the first throw.
    pub fn filter(&self, paths: Vec<String>) -> Result<Vec<String>, IgnoreError> {
        let mut kept = Vec::with_capacity(paths.len());
        for path in paths {
            if !self.ignores(&path)? {
                kept.push(path);
            }
        }
        Ok(kept)
    }

    /// `_test`'s `checkPath.convert` and the strict `checkPath`.
    fn check_path(&self, original_path: &str) -> Result<String, PathError> {
        let path = convert(original_path);
        if path.is_empty() {
            return Err(PathError::Empty);
        }
        if is_not_relative(&path) {
            return Err(PathError::NotRelative(original_path.to_string()));
        }
        Ok(path)
    }

    /// `_t`: the parent directories first, outermost first, each as its
    /// non-empty slices joined with a trailing `/`; the first ignored one
    /// decides, else the path itself as given. node-ignore recurses once per
    /// directory level and evaluates the outermost parent first; this walks
    /// the levels in that order, so the depth of a path costs no stack, and
    /// the parents are prefixes of one encoding of the joined slices (CC
    /// throws a `RangeError` once the engine's stack runs out, which its tool
    /// executor reports as a failed call; Rust throws past [`MAX_PATH_DEPTH`]
    /// segments or [`MAX_PATH_UNITS`] units instead).
    fn t(&self, path: &str, check_unignored: bool) -> Result<TestResult<'_>, IgnoreError> {
        let slices = path
            .split('/')
            .filter(|slice| !slice.is_empty())
            .take(MAX_PATH_DEPTH + 1)
            .collect::<Vec<_>>();
        if slices.len() > MAX_PATH_DEPTH {
            return Err(IgnoreError::TooDeep);
        }
        let path_units = units(path);
        if path_units.len() > MAX_PATH_UNITS {
            return Err(IgnoreError::TooLong);
        }
        let mut parent = Vec::with_capacity(path_units.len());
        for slice in &slices[..slices.len().saturating_sub(1)] {
            parent.extend(slice.encode_utf16());
            parent.push(u16::from(b'/'));
            let result = self.rules_test(&parent, check_unignored)?;
            if result.ignored {
                return Ok(result);
            }
        }
        self.rules_test(&path_units, check_unignored)
    }

    /// `RuleManager.test(path, checkUnignored, MODE_IGNORE)` on the path's
    /// UTF-16 units.
    fn rules_test(
        &self,
        path: &[u16],
        check_unignored: bool,
    ) -> Result<TestResult<'_>, IgnoreError> {
        let mut ignored = false;
        let mut unignored = false;
        let mut matched_rule = None;
        for rule in &self.rules {
            let negative = rule.negative;
            if unignored == negative && ignored != unignored
                || negative && !ignored && !unignored && !check_unignored
            {
                continue;
            }
            if !rule.matches(path)? {
                continue;
            }
            ignored = !negative;
            unignored = negative;
            matched_rule = (!negative).then_some(rule);
        }
        Ok(TestResult {
            ignored,
            unignored,
            rule: matched_rule,
        })
    }
}

/// `checkPath.isNotRelative`; on Windows `setupWindows` adds drive-absolute
/// paths.
fn is_not_relative(path: &str) -> bool {
    let path_units = units(path);
    #[cfg(windows)]
    {
        static REGEX_TEST_WINDOWS_PATH_ABSOLUTE: LazyLock<Regex> =
            LazyLock::new(|| Regex::with_flags(r"^[a-z]:\/", "i").expect("node-ignore regex"));
        if test(&REGEX_TEST_WINDOWS_PATH_ABSOLUTE, &path_units) {
            return true;
        }
    }
    test(&REGEX_TEST_INVALID_PATH, &path_units)
}

/// `checkPath.convert`: identity, except `setupWindows`'s `makePosix` on
/// Windows (backslashes to slashes unless the path is a `\\?\` path or holds
/// a character Windows forbids in names).
fn convert(path: &str) -> String {
    #[cfg(windows)]
    {
        static LONG_PATH: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^\\\\\?\\"));
        static FORBIDDEN: LazyLock<Regex> = LazyLock::new(|| {
            Regex::with_flags(r#"["<>|\u0000-\u001F]+"#, "u").expect("node-ignore regex")
        });
        let path_units = units(path);
        if test(&LONG_PATH, &path_units) || FORBIDDEN.find(path).is_some() {
            return path.to_string();
        }
        return path.replace('\\', "/");
    }
    #[cfg(not(windows))]
    {
        path.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> serde_json::Value {
        serde_json::from_str(include_str!(
            "../../tests/fixtures/oracles/node-ignore-7.0.5/cases.json"
        ))
        .unwrap()
    }

    /// Node 24 and Bun output of `generators/node_ignore_oracle.mjs`: for each
    /// pattern, whether `checkPattern` keeps it, its negation and the exact
    /// string node-ignore hands to `new RegExp(…, 'i')`.
    #[test]
    fn replacers_produce_node_ignore_regex_sources() {
        let fixture = fixture();
        for row in fixture["patterns"].as_array().unwrap() {
            let pattern = row["pattern"].as_str().unwrap();
            let mut ig = ignore();
            ig.add(&[pattern][..]);
            match row["rule"].as_object() {
                None => assert!(ig.rules.is_empty(), "{pattern:?} should be dropped"),
                Some(expected) => {
                    assert_eq!(ig.rules.len(), 1, "{pattern:?}");
                    let rule = &ig.rules[0];
                    assert_eq!(rule.negative, expected["negative"] == true, "{pattern:?}");
                    assert_eq!(
                        Some(rule.source.as_str()),
                        expected["source"].as_str(),
                        "{pattern:?}"
                    );
                    assert_eq!(
                        rule.regex.is_none(),
                        expected["invalid"] == true,
                        "{pattern:?}"
                    );
                }
            }
        }
    }

    /// Every kept pattern on its own against every path (`test().ignored`),
    /// then the multi-pattern sets with `unignored` and the reported rule.
    #[test]
    fn test_matches_node_ignore_for_single_patterns_and_sets() {
        let fixture = fixture();
        let patterns = fixture["patterns"].as_array().unwrap();
        let paths = fixture["paths"]
            .as_array()
            .unwrap()
            .iter()
            .map(|path| path.as_str().unwrap())
            .collect::<Vec<_>>();
        for entry in fixture["single"].as_array().unwrap() {
            let pattern = patterns[entry[0].as_u64().unwrap() as usize]["pattern"]
                .as_str()
                .unwrap();
            let Some(hits) = entry[1].as_array() else {
                continue;
            };
            let hits = hits
                .iter()
                .map(|hit| hit.as_u64().unwrap() as usize)
                .collect::<Vec<_>>();
            let mut ig = ignore();
            ig.add(&[pattern][..]);
            for (index, path) in paths.iter().enumerate() {
                assert_eq!(
                    ig.test(path).unwrap().ignored,
                    hits.contains(&index),
                    "{pattern:?} vs {path:?}"
                );
            }
        }
        for set in fixture["sets"].as_array().unwrap() {
            let set_patterns = set["patterns"]
                .as_array()
                .unwrap()
                .iter()
                .map(|pattern| pattern.as_str().unwrap())
                .collect::<Vec<_>>();
            let path = set["path"].as_str().unwrap();
            let mut ig = ignore();
            ig.add(&set_patterns);
            let result = ig.test(path).unwrap();
            assert_eq!(
                result.ignored,
                set["ignored"] == true,
                "{set_patterns:?} {path}"
            );
            assert_eq!(
                result.unignored,
                set["unignored"] == true,
                "{set_patterns:?} {path}"
            );
            assert_eq!(
                result.rule.map(|rule| rule.pattern.as_str()),
                set["rule"].as_str(),
                "{set_patterns:?} {path}"
            );
        }
    }

    /// 3000 seeded random patterns over the characters the `REPLACERS` treat
    /// specially: kept or dropped, regex source, validity, and hits.
    #[test]
    fn random_patterns_match_node_ignore() {
        let fixture = fixture();
        let paths = fixture["fuzzPaths"]
            .as_array()
            .unwrap()
            .iter()
            .map(|path| path.as_str().unwrap())
            .collect::<Vec<_>>();
        for row in fixture["fuzz"].as_array().unwrap() {
            let pattern = row[0].as_str().unwrap();
            let mut ig = ignore();
            ig.add(&[pattern][..]);
            let Some(expected) = row[1].as_object() else {
                assert!(ig.rules.is_empty(), "{pattern:?} should be dropped");
                continue;
            };
            assert_eq!(ig.rules.len(), 1, "{pattern:?}");
            let rule = &ig.rules[0];
            assert_eq!(rule.negative, expected["negative"] == true, "{pattern:?}");
            assert_eq!(
                Some(rule.source.as_str()),
                expected["source"].as_str(),
                "{pattern:?}"
            );
            assert_eq!(
                rule.regex.is_none(),
                expected["invalid"] == true,
                "{pattern:?}"
            );
            let Some(hits) = expected["hits"].as_array() else {
                continue;
            };
            let hits = hits
                .iter()
                .map(|hit| hit.as_u64().unwrap() as usize)
                .collect::<Vec<_>>();
            for (index, path) in paths.iter().enumerate() {
                assert_eq!(
                    ig.test(path).unwrap().ignored,
                    hits.contains(&index),
                    "{pattern:?} vs {path:?}"
                );
            }
        }
    }

    /// `_t` on a path 1000 directories deep, on a 64 KiB stack that one
    /// recursion per level would overflow (the matchers are built and warmed
    /// first, so the small stack carries only the test): the outermost ignored
    /// parent decides (a file under it cannot be re-included), else the path
    /// itself. The expected values are node-ignore 7.0.5's under Node 24 and
    /// Bun 1.4 (the same at 5000 directories).
    #[test]
    fn deep_paths_are_tested_parent_first_without_recursion() {
        let deep = "a/".repeat(1000) + "b.txt";
        let matchers = [
            &["secrets"][..],
            &["a/a/a/", "!**/b.txt"][..],
            &["a/a/a/", "a/a/a/a/a/"][..],
            &["b.txt"][..],
            &["*.txt", "!b.txt"][..],
        ]
        .map(|patterns| {
            let mut ig = ignore();
            ig.add(patterns);
            ig.test("a/b.txt").unwrap();
            ig
        });

        let results = std::thread::scope(|scope| {
            std::thread::Builder::new()
                .stack_size(64 * 1024)
                .spawn_scoped(scope, || {
                    matchers.each_ref().map(|ig| {
                        let result = ig.test(&deep).unwrap();
                        (
                            result.ignored,
                            result.unignored,
                            result.rule.map(|rule| rule.pattern.clone()),
                        )
                    })
                })
                .unwrap()
                .join()
                .unwrap()
        });

        assert_eq!(
            results,
            [
                (false, false, None),
                (true, false, Some("a/a/a/".to_string())),
                (true, false, Some("a/a/a/".to_string())),
                (true, false, Some("b.txt".to_string())),
                (false, true, None),
            ]
        );
    }

    /// `_t`'s parents are the non-empty slices joined (`"b//"` has no parent
    /// `b/`), and they are tested with the caller's `checkUnignored`: `test`
    /// reaches the invalid negative rule at the parent `x/` and throws. Node
    /// and Bun give the same.
    #[test]
    fn parents_skip_empty_slices_and_keep_check_unignored() {
        let mut single = ignore();
        single.add(&["?"][..]);
        let mut negative = ignore();
        negative.add(&["!b", "![\u{e9}-a]"][..]);

        let result = single.test("b//").unwrap();

        assert_eq!((result.ignored, result.unignored), (false, false));
        assert!(result.rule.is_none());
        assert_eq!(
            negative.test("x/b").err(),
            Some(IgnoreError::InvalidRegex("![\u{e9}-a]".to_string()))
        );
    }

    /// A path of [`MAX_PATH_DEPTH`] segments, or of [`MAX_PATH_UNITS`] units,
    /// is tested; one more segment throws with V8's `RangeError` message and
    /// one more unit throws too, before any rule is tested (a rule that would
    /// match the first parent does not).
    #[test]
    fn paths_past_the_bounds_throw_instead_of_being_tested() {
        let mut ig = ignore();
        ig.add(&["a"][..]);
        let at_depth = "a/".repeat(MAX_PATH_DEPTH - 1) + "b";
        let past_depth = "a/".repeat(MAX_PATH_DEPTH) + "b";
        let at_length = "a/".to_string() + &"c".repeat(MAX_PATH_UNITS - 2);
        let past_length = at_length.clone() + "c";

        let deep = ig.test(&at_depth).unwrap();
        let long = ig.test(&at_length).unwrap();

        assert_eq!(
            (deep.ignored, deep.rule.map(|rule| rule.pattern.as_str())),
            (true, Some("a"))
        );
        assert_eq!(
            (long.ignored, long.rule.map(|rule| rule.pattern.as_str())),
            (true, Some("a"))
        );
        assert_eq!(ig.test(&past_depth).err(), Some(IgnoreError::TooDeep));
        assert_eq!(ig.test(&past_length).err(), Some(IgnoreError::TooLong));
        assert_eq!(
            IgnoreError::TooDeep.to_string(),
            "Maximum call stack size exceeded"
        );
    }

    /// `checkPath` under the strict default, with node-ignore's messages.
    #[test]
    fn check_path_matches_node_ignore_errors() {
        let mut ig = ignore();
        ig.add(&["x"][..]);
        for row in fixture()["errors"].as_array().unwrap() {
            let path = row["path"].as_str().unwrap();
            let error = ig.test(path).err().map(|error| match error {
                IgnoreError::Path(PathError::Empty) => format!("TypeError: {error}"),
                IgnoreError::Path(PathError::NotRelative(_)) => format!("RangeError: {error}"),
                IgnoreError::InvalidRegex(_) => format!("SyntaxError: {error}"),
                IgnoreError::TooDeep | IgnoreError::TooLong => format!("RangeError: {error}"),
            });
            assert_eq!(error.as_deref(), row["error"].as_str(), "{path:?}");
        }
    }

    /// The gitignore-spec reading, against `git check-ignore --no-index`
    /// (git 2.x, `core.ignorecase=false`, lowercase paths): `[!a]x` and
    /// `[^a]x` match `bx !x ^x dx 5x wx 1x` and not `ax`; `\dx` matches only
    /// `dx`, `[a\dz]y` `ay dy zy`, `\wx` `wx`, `\1x` `1x`; `[!a]` matches `b`
    /// and `x/q` (the directory `x`) but never across `/`.
    #[test]
    fn gitignore_spec_classes_match_git_check_ignore() {
        let paths = [
            "ax", "bx", "!x", "^x", "dx", "5x", "ay", "dy", "zy", "1y", "wx", "1x", "a", "b", "x/q",
        ];
        let table: [(&str, &[&str]); 7] = [
            ("[!a]x", &["bx", "!x", "^x", "dx", "5x", "wx", "1x"]),
            ("[^a]x", &["bx", "!x", "^x", "dx", "5x", "wx", "1x"]),
            ("\\dx", &["dx"]),
            ("[a\\dz]y", &["ay", "dy", "zy"]),
            ("\\wx", &["wx"]),
            ("\\1x", &["1x"]),
            ("[!a]", &["b", "x/q"]),
        ];
        for (pattern, expected) in table {
            let mut ig = ignore_with_gitignore_spec_classes();
            ig.add(&[pattern][..]);
            let matched = paths
                .iter()
                .copied()
                .filter(|path| ig.ignores(path).unwrap())
                .collect::<Vec<_>>();
            assert_eq!(matched, expected, "{pattern:?}");
        }
    }

    /// Brackets the spec reading cannot negate exactly keep node-ignore's
    /// reading, so the deny/ask union never matches what neither git nor CC
    /// does (git `check-ignore`: `[\^a]x` → `^x ax`, `[!]]x` → `ax`,
    /// `foo[!]` → nothing, `[!c-a]x` → `bx ax`, `[!a-\d]x` → nothing,
    /// `[![:alpha:]]x` → `1x`); the exact ones follow git, and a bracket
    /// never matches `/`.
    #[test]
    fn gitignore_spec_negation_is_exact_or_absent() {
        let paths = [
            "ax", "bx", "cx", "dx", "-x", "^x", "!x", "1x", "a]x", "]x", "#]x", "fooa", "foo!",
            "/x",
        ];
        let reads = |pattern: &str, spec: bool| {
            let mut ig = if spec {
                ignore_with_gitignore_spec_classes()
            } else {
                ignore()
            };
            ig.add(&[pattern][..]);
            paths
                .iter()
                .copied()
                .filter(|path| !path.starts_with('/') && ig.ignores(path).unwrap())
                .collect::<Vec<_>>()
        };
        for pattern in [
            "[\\^a]x",
            "[!]]x",
            "foo[!]",
            "[!c-a]x",
            "[!a-\\d]x",
            "[![:alpha:]]x",
        ] {
            assert_eq!(reads(pattern, true), reads(pattern, false), "{pattern:?}");
        }
        // git over these paths: `[^-a]x` → `bx cx dx ^x !x 1x ]x`,
        // `[!a-c]x` → `dx -x ^x !x 1x ]x`.
        assert_eq!(
            reads("[^-a]x", true),
            ["bx", "cx", "dx", "^x", "!x", "1x", "]x"]
        );
        assert_eq!(reads("[!a-c]x", true), ["dx", "-x", "^x", "!x", "1x", "]x"]);
        let mut slash = ignore_with_gitignore_spec_classes();
        slash.add(&["a[!b]c"][..]);
        assert!(!slash.ignores("a/c").unwrap());
    }

    /// A class range around `ı` (U+0131) is valid or not by its code units, as
    /// in JS: `[ž-ı]` is descending and throws, `[ı-ž]` holds `ž` (Node and
    /// Bun match `žx`).
    #[test]
    fn class_range_validity_follows_code_units() {
        let mut descending = ignore();
        descending.add(&["[ž-ı]x"][..]);
        assert!(matches!(
            descending.test("žx"),
            Err(IgnoreError::InvalidRegex(_))
        ));
        let mut ascending = ignore();
        ascending.add(&["[ı-ž]x"][..]);
        assert!(ascending.ignores("žx").unwrap());
    }

    /// A rule whose regex source is invalid throws when the state machine
    /// first tests it, as node-ignore's lazy `new RegExp` does; a rule the
    /// state machine skips does not.
    #[test]
    fn invalid_rule_throws_on_first_test() {
        let mut ig = ignore();
        ig.add(&["[é-a]x"][..]);
        assert_eq!(
            ig.test("ax").err(),
            Some(IgnoreError::InvalidRegex("[é-a]x".to_string()))
        );
        // `ignores` skips a negative rule while nothing is ignored.
        let mut negative = ignore();
        negative.add(&["![é-a]x"][..]);
        assert_eq!(negative.ignores("ax"), Ok(false));
        assert!(negative.test("ax").is_err());
    }

    /// `add(string)` splits lines on `\r?\n` and drops empty ones; an array
    /// adds each element unsplit.
    #[test]
    fn add_splits_strings_but_not_arrays() {
        let mut lines = ignore();
        lines.add("a\r\nb\n\n#c\nd");
        assert_eq!(
            lines
                .rules
                .iter()
                .map(|rule| rule.pattern.as_str())
                .collect::<Vec<_>>(),
            ["a", "b", "d"]
        );
        let mut array = ignore();
        array.add(&["a\nb"][..]);
        assert_eq!(array.rules.len(), 1);
    }
}
