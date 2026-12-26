//! Maps to: npm `diff` (jsdiff) 8.0.3, the dependency CC consumes, not a CC
//! source file (same classification as `utils/fuse.rs` and `utils/zod`). The
//! module takes the project's name because `utils/diff.rs` is CC's own
//! `utils/diff.ts`.
//!
//! - `diff_tokens` is the Myers core every tokenizer shares:
//!   `libesm/diff/base.js` `diff`/`diffWithOptionsObj` (`:2-138`),
//!   `addToPath` (`:139-153`), `extractCommon` (`:154-170`) and the ordering
//!   half of `buildValues` (`:212-224`). `utils/diff.rs`'s line diff and
//!   the color-diff word diff, `components/structured_diff.rs`
//!   `word_diff_strings` (`diffArrays`, `libesm/diff/array.js`: tokens as
//!   given), run on it.
//! - `diff_words_with_space` is `libesm/diff/word.js:282-296`, as
//!   `components/StructuredDiff/Fallback.tsx:209-218` calls it.
//! - `tokenize_lines` and `diff_lines` are `libesm/diff/line.js`; the line
//!   diff under `utils/diff.rs`'s `structuredPatch` uses the same tokens,
//!   and `commands/insights.ts` calls `diffLines`.
//!
//! Only what CC passes exists here: no `oneChangePerToken`, `comparator`,
//! `ignoreCase` (Fallback passes `false`), `maxEditLength` or callback mode.
//! Tokens compare with `===`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A jsdiff component before `buildValues` gives it a `value`: `count` tokens
/// kept (neither flag), added or removed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Component {
    pub count: usize,
    pub added: bool,
    pub removed: bool,
}

/// A component with its `previousComponent` link (`base.js:144`, `:150`).
#[derive(Debug)]
struct LinkedComponent {
    component: Component,
    previous: Option<Arc<LinkedComponent>>,
}

/// One `bestPath` entry (`base.js:40`).
#[derive(Clone, Debug)]
struct Path {
    old_pos: isize,
    last_component: Option<Arc<LinkedComponent>>,
}

/// Maps to: `addToPath` (`base.js:139-153`) without `oneChangePerToken`: a
/// step of the last component's kind extends it, any other starts one.
fn add_to_path(path: &Path, added: bool, removed: bool, old_pos_inc: isize) -> Path {
    let last_component = match &path.last_component {
        Some(last) if last.component.added == added && last.component.removed == removed => {
            LinkedComponent {
                component: Component {
                    count: last.component.count + 1,
                    added,
                    removed,
                },
                previous: last.previous.clone(),
            }
        }
        last => LinkedComponent {
            component: Component {
                count: 1,
                added,
                removed,
            },
            previous: last.clone(),
        },
    };
    Path {
        old_pos: path.old_pos + old_pos_inc,
        last_component: Some(Arc::new(last_component)),
    }
}

/// Maps to: `extractCommon` (`base.js:154-170`) without `oneChangePerToken`.
fn extract_common(
    base_path: &mut Path,
    new_tokens: &[&str],
    old_tokens: &[&str],
    diagonal_path: isize,
) -> isize {
    let new_len = new_tokens.len() as isize;
    let old_len = old_tokens.len() as isize;
    let mut old_pos = base_path.old_pos;
    let mut new_pos = old_pos - diagonal_path;
    let mut common_count = 0;
    while new_pos + 1 < new_len
        && old_pos + 1 < old_len
        && old_tokens[(old_pos + 1) as usize] == new_tokens[(new_pos + 1) as usize]
    {
        new_pos += 1;
        old_pos += 1;
        common_count += 1;
    }
    if common_count > 0 {
        base_path.last_component = Some(Arc::new(LinkedComponent {
            component: Component {
                count: common_count,
                added: false,
                removed: false,
            },
            previous: base_path.last_component.take(),
        }));
    }
    base_path.old_pos = old_pos;
    new_pos
}

/// Maps to: `buildValues`' reversal of the linked list into order
/// (`base.js:215-223`).
fn components_in_order(mut last_component: Option<Arc<LinkedComponent>>) -> Vec<Component> {
    let mut components = Vec::new();
    while let Some(component) = last_component {
        components.push(component.component);
        last_component = component.previous.clone();
    }
    components.reverse();
    components
}

/// Maps to: the synchronous `diffWithOptionsObj` (`base.js:20-138`) over
/// tokens already tokenized and `removeEmpty`-filtered, returning the
/// components in order. `None` is jsdiff's `undefined`: `timeout`
/// (`options.timeout`, `:38-39`) passed before both ends were reached.
pub(crate) fn diff_tokens(
    old_tokens: &[&str],
    new_tokens: &[&str],
    timeout: Option<Duration>,
) -> Option<Vec<Component>> {
    let new_len = new_tokens.len() as isize;
    let old_len = old_tokens.len() as isize;
    let max_edit_length = new_len + old_len;
    let started = Instant::now();

    // `:40-46`: seed editLength 0 with the common prefix.
    let mut seed = Path {
        old_pos: -1,
        last_component: None,
    };
    let new_pos = extract_common(&mut seed, new_tokens, old_tokens, 0);
    if seed.old_pos + 1 >= old_len && new_pos + 1 >= new_len {
        return Some(components_in_order(seed.last_component));
    }

    // `bestPath` is an array indexed by diagonal, negative ones included.
    let mut best_path = HashMap::<isize, Path>::from([(0, seed)]);
    // `:64` `-Infinity` / `Infinity`.
    let mut min_diagonal_to_consider = isize::MIN;
    let mut max_diagonal_to_consider = isize::MAX;
    let mut edit_length = 1isize;
    // `:131`.
    while edit_length <= max_edit_length
        && timeout.is_none_or(|timeout| started.elapsed() <= timeout)
    {
        // `execEditLength` (`:66-113`).
        let mut diagonal_path = min_diagonal_to_consider.max(-edit_length);
        while diagonal_path <= max_diagonal_to_consider.min(edit_length) {
            let remove_path = best_path.remove(&(diagonal_path - 1));
            let add_path = best_path.get(&(diagonal_path + 1)).cloned();
            let can_add = add_path.as_ref().is_some_and(|path| {
                let add_path_new_pos = path.old_pos - diagonal_path;
                0 <= add_path_new_pos && add_path_new_pos < new_len
            });
            let can_remove = remove_path
                .as_ref()
                .is_some_and(|path| path.old_pos + 1 < old_len);
            if !can_add && !can_remove {
                best_path.remove(&diagonal_path);
                diagonal_path += 2;
                continue;
            }

            // `:91-96`: branch from the path farthest along the old tokens.
            let mut base_path = match (&remove_path, &add_path) {
                (Some(remove), Some(add))
                    if can_remove && can_add && remove.old_pos < add.old_pos =>
                {
                    add_to_path(add, true, false, 0)
                }
                (Some(remove), _) if can_remove => add_to_path(remove, false, true, 1),
                (_, Some(add)) if can_add => add_to_path(add, true, false, 0),
                _ => unreachable!("one of the two paths can move"),
            };
            let new_pos = extract_common(&mut base_path, new_tokens, old_tokens, diagonal_path);
            if base_path.old_pos + 1 >= old_len && new_pos + 1 >= new_len {
                return Some(components_in_order(base_path.last_component));
            }
            if base_path.old_pos + 1 >= old_len {
                max_diagonal_to_consider = max_diagonal_to_consider.min(diagonal_path - 1);
            }
            if new_pos + 1 >= new_len {
                min_diagonal_to_consider = min_diagonal_to_consider.max(diagonal_path + 1);
            }
            best_path.insert(diagonal_path, base_path);
            diagonal_path += 2;
        }
        edit_length += 1;
    }
    None
}

/// Maps to: a jsdiff change object as `buildValues` fills it
/// (`base.js:226-250`). Its `count` is left out: no ported caller reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChangeObject {
    pub value: String,
    pub added: bool,
    pub removed: bool,
}

/// Maps to: `extendedWordChars` (`word.js:23`).
fn is_extended_word_char(ch: char) -> bool {
    matches!(
        ch,
        'a'..='z'
            | 'A'..='Z'
            | '0'..='9'
            | '_'
            | '\u{AD}'
            | '\u{C0}'..='\u{D6}'
            | '\u{D8}'..='\u{F6}'
            | '\u{F8}'..='\u{2C6}'
            | '\u{2C8}'..='\u{2D7}'
            | '\u{2DE}'..='\u{2FF}'
            | '\u{1E00}'..='\u{1EFF}'
    )
}

/// Maps to: `WordsWithSpaceDiff.tokenize` (`word.js:283-291`),
/// `/(\r?\n)|[W]+|[^\S\n\r]+|[^W]/ug`: a newline with its `\r` alone, a run
/// of word characters, a run of whitespace other than `\n` and `\r`, or one
/// other code point (a lone `\r` among them). The alternatives match at every
/// position, so the tokens rebuild the input and none is empty.
fn tokenize_words_with_space(value: &str) -> Vec<&str> {
    let is_inline_space =
        |ch: char| ch != '\n' && ch != '\r' && crate::utils::string_utils::is_js_whitespace(ch);
    let mut tokens = Vec::new();
    let mut rest = value;
    while let Some(first) = rest.chars().next() {
        let end = if rest.starts_with("\r\n") {
            2
        } else if first == '\n' {
            1
        } else if is_extended_word_char(first) {
            rest.find(|ch: char| !is_extended_word_char(ch))
                .unwrap_or(rest.len())
        } else if is_inline_space(first) {
            rest.find(|ch: char| !is_inline_space(ch))
                .unwrap_or(rest.len())
        } else {
            first.len_utf8()
        };
        tokens.push(&rest[..end]);
        rest = &rest[end..];
    }
    tokens
}

/// Maps to: `diffWordsWithSpace(oldStr, newStr, options)` (`word.js:294-296`)
/// through the base `diff` (`base.js:2-19`; `castInput` is the identity and
/// `removeEmpty` finds nothing to drop), `buildValues` with
/// `useLongestToken` false (`:209-211`, `:226-250`; `join` concatenates) and
/// the identity `postProcess` (`:204-208`). Fallback passes only
/// `{ ignoreCase: false }`: without a timeout the Myers loop always ends.
pub(crate) fn diff_words_with_space(old_str: &str, new_str: &str) -> Vec<ChangeObject> {
    let old_tokens = tokenize_words_with_space(old_str);
    let new_tokens = tokenize_words_with_space(new_str);
    let components = diff_tokens(&old_tokens, &new_tokens, None).unwrap_or_default();
    let mut new_pos = 0;
    let mut old_pos = 0;
    components
        .into_iter()
        .map(|component| {
            let value = if component.removed {
                let value = old_tokens[old_pos..old_pos + component.count].concat();
                old_pos += component.count;
                value
            } else {
                let value = new_tokens[new_pos..new_pos + component.count].concat();
                new_pos += component.count;
                if !component.added {
                    old_pos += component.count;
                }
                value
            };
            ChangeObject {
                value,
                added: component.added,
                removed: component.removed,
            }
        })
        .collect()
}

/// Maps to: `tokenize` (`line.js:44-65`) without `stripTrailingCr` or
/// `newlineIsToken`, which no caller passes: each line with its `\n` (a
/// `\r\n` stays whole, as the split separator `/(\n|\r\n)/` keeps it), the
/// last line without one, and no tokens for an empty string, so
/// `removeEmpty` finds nothing to drop.
pub(crate) fn tokenize_lines(value: &str) -> Vec<&str> {
    if value.is_empty() {
        return Vec::new();
    }
    let mut tokens = Vec::new();
    let mut start = 0;
    for (index, byte) in value.bytes().enumerate() {
        if byte == b'\n' {
            tokens.push(&value[start..=index]);
            start = index + 1;
        }
    }
    if start < value.len() {
        tokens.push(&value[start..]);
    }
    tokens
}

/// Maps to: `diffLines(oldStr, newStr)` (`line.js:36-38`) without options,
/// through the base `diff` (`base.js:2-19`): the components in order. Their
/// values are left out, as the caller, `commands/insights.ts:570-573`, reads
/// only `count`, `added` and `removed`; without a timeout the Myers loop
/// always ends.
pub(crate) fn diff_lines(old_str: &str, new_str: &str) -> Vec<Component> {
    diff_tokens(&tokenize_lines(old_str), &tokenize_lines(new_str), None).unwrap_or_default()
}
