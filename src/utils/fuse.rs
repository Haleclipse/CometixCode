//! Maps to: fuse.js v7 (the dependency `../rebuild` consumes, not a CC source
//! file — same classification as `utils/zod`).
//!
//! CC lists `"fuse.js": "^7.0.0"` in `package.json` and imports it at three
//! sites —
//!
//!   - `hooks/unifiedSuggestions.ts:174-192` (MCP resources + agents)
//!   - `utils/suggestions/commandSuggestions.ts:53-76` (slash commands)
//!   - `components/LogSelector.tsx:301-306` (session logs)
//!
//! so the Rust equivalent is one module the three call sites share, exactly as
//! the three TS sites share one import. Before this module existed each site
//! had grown its own `fuse_like_score`, which is how they drifted apart:
//! `commandSuggestions` honoured the per-key weights, `LogSelector` matched
//! `ignoreLocation`, and `unifiedSuggestions` had neither.
//!
//! Names follow the library rather than this codebase, so the mapping can be
//! checked against `node_modules/fuse.js/dist/fuse.mjs`: [`BitapSearch`]
//! (:730), [`BitapSearch::search_in`] (`searchIn`, :792), [`search`]
//! (:536-717), [`create_pattern_alphabet`] (:719), [`compute_score_1`]
//! (`computeScore$1`, :477), [`BitapSearch::compute_score`] (`computeScore`,
//! :1417), and the `location` / `distance` / `threshold` / `ignoreLocation`
//! options.
//!
//! # What is reproduced
//!
//! The search a string query runs, line for line: `searchIn`'s whole-field
//! short circuit, the pattern split into `MAX_BITS` chunks searched one by one
//! (a hit in any chunk matches; the scores are averaged), and per chunk the
//! bitap search itself — every exact occurrence lowering the threshold, then
//! one pass per error level over a window the binary search narrows, with
//! `finalScore` taking the last hit's score whether or not it was accepted,
//! floored at 0.001. As in JavaScript it works on UTF-16 code units and 32-bit
//! words, and an unset array slot reads as 0 under the bit operators. Over the
//! matches, `computeScore`'s weighted geometric product with the
//! `Number.EPSILON` substitution and the field-length norm, using the
//! **configured** key weights: a string query runs `_searchObjectList`
//! (:1690) over `this._myIndex.keys`, which `createIndex` builds with
//! `keys.map(createKey)` (:460) (the normalizing `KeyStore`, :92-112, serves
//! only logical queries).
//!
//! Left out because no call site reaches it: `isCaseSensitive` (always false),
//! `findAllMatches`, and the match mask behind `includeMatches` /
//! `minMatchCharLength` — none of the three sites sets them, so `search`
//! never computes matches and a hit never loses its `isMatch` to an empty
//! index list. Expected values: `tests/fixtures/oracles/fuse-7.0.0/`.
//!
//! Lowercasing follows each runtime's own Unicode tables — Rust's standard
//! library, Node's ICU and Bun's are three different Unicode versions — so a
//! letter cased only in the newest one (U+A7D2 and its neighbours) folds here
//! where Node or Bun leaves it alone. Node and Bun already disagree on such
//! letters, so there is no single behaviour to match.

use crate::utils::string_utils::{JsTrim, utf16_index_of};
use std::collections::HashMap;

/// Fuse's bitap search returns `Math.max(0.001, finalScore)` (`:704`).
const BITAP_MIN_SCORE: f64 = 0.001;

/// Fuse's `MAX_BITS` (`:534`): the bitap state is one 32-bit word, so a longer
/// pattern is searched in chunks of this many UTF-16 units.
const MAX_BITS: usize = 32;

/// Maps to the Fuse options the call sites set (`FuzzyOptions` /
/// `AdvancedOptions`). The `keys` table needs no entry here: each
/// [`FuseKey`] carries its configured weight, used as it is.
#[derive(Clone, Copy, Debug)]
pub struct FuseOptions {
    /// Fuse `threshold` (default 0.6): where the match algorithm gives up.
    pub threshold: f64,
    /// Fuse `location` (default 0): roughly where the pattern is expected.
    pub location: usize,
    /// Fuse `distance` (default 100): how far from `location` a match may sit
    /// before it scores as a complete mismatch. `commandSuggestions.ts:57`
    /// spells this out at 100 so a hit inside a description can still land.
    pub distance: f64,
    /// Fuse `ignoreLocation` (default false). When true, `location` and
    /// `distance` drop out of the score entirely (`computeScore$1`, :488-490).
    pub ignore_location: bool,
}

impl Default for FuseOptions {
    /// Fuse's own defaults.
    fn default() -> Self {
        Self {
            threshold: 0.6,
            location: 0,
            distance: 100.0,
            ignore_location: false,
        }
    }
}

/// Maps to one entry of Fuse's `keys` option, `{ name, weight }`.
///
/// Fuse resolves `name` against the item to read the text out; every call site
/// here already holds that text, so `value` stands where the resolved `name`
/// would be. `weight` is the raw configured weight, which is the one Fuse
/// scores with. An array-valued key (`commandSuggestions`'s `partKey`,
/// `aliasKey`, `descriptionKey`, `:41-49`) is one entry per element, each with
/// that key's weight.
#[derive(Clone, Copy, Debug)]
pub struct FuseKey<'a> {
    pub value: &'a str,
    pub weight: f64,
}

impl<'a> FuseKey<'a> {
    pub fn new(value: &'a str, weight: f64) -> Self {
        Self { value, weight }
    }
}

/// Maps to Fuse's field-length norm (`norm()`, `fuse.mjs:283-309`):
/// `1 / numTokens^(0.5 * fieldNormWeight)` with the default
/// `fieldNormWeight: 1`, rounded to three decimals as Fuse does to keep its
/// index small.
///
/// "The shorter the field, the higher the weight" — the same hit counts for
/// more in a two-word name than buried in a sentence.
fn field_norm(value: &str) -> f64 {
    // Fuse splits on `/[^ ]+/g`, i.e. runs of non-space, so tabs and newlines
    // are not separators here.
    let token_count = value.split(' ').filter(|token| !token.is_empty()).count();
    let token_count = token_count.max(1) as f64;
    let norm = 1.0 / token_count.powf(0.5);
    (norm * 1000.0).round() / 1000.0
}

/// Maps to `computeScore$1(pattern, { errors, currentLocation,
/// expectedLocation, distance, ignoreLocation })` (`fuse.mjs:477-500`):
///
/// ```js
/// const accuracy = errors / pattern.length
/// if (ignoreLocation) return accuracy
/// const proximity = Math.abs(expectedLocation - currentLocation)
/// if (!distance) return proximity ? 1.0 : accuracy
/// return accuracy + proximity / distance
/// ```
fn compute_score_1(
    pattern_len: usize,
    errors: usize,
    current_location: usize,
    expected_location: usize,
    options: &FuseOptions,
) -> f64 {
    let accuracy = errors as f64 / pattern_len as f64;
    if options.ignore_location {
        return accuracy;
    }
    let proximity = (expected_location as f64 - current_location as f64).abs();
    if options.distance == 0.0 {
        return if proximity != 0.0 { 1.0 } else { accuracy };
    }
    accuracy + proximity / options.distance
}

/// Maps to `createPatternAlphabet(pattern)` (`fuse.mjs:719-728`): for each
/// code unit, the bits of the positions it holds, the first unit highest.
fn create_pattern_alphabet(pattern: &[u16]) -> HashMap<u16, u32> {
    let len = pattern.len();
    let mut mask = HashMap::new();
    for (i, unit) in pattern.iter().enumerate() {
        *mask.entry(*unit).or_insert(0) |= 1u32 << (len - i - 1);
    }
    mask
}

/// Maps to `search(text, pattern, patternAlphabet, options)`
/// (`fuse.mjs:536-717`) with `findAllMatches`, `minMatchCharLength` and
/// `includeMatches` at their defaults, so no match mask is built. Returns
/// `{ isMatch, score }`; `location` is the chunk's, `options.location` plus
/// its start index.
///
/// JavaScript's `<<`, `|` and `&` work on 32-bit integers and read a missing
/// array slot as 0; `u32` with zero-filled vectors gives the same bits.
fn search(
    text: &[u16],
    pattern: &[u16],
    pattern_alphabet: &HashMap<u16, u32>,
    location: usize,
    options: &FuseOptions,
) -> (bool, f64) {
    debug_assert!(!pattern.is_empty() && pattern.len() <= MAX_BITS);
    let pattern_len = pattern.len();
    let text_len = text.len();
    // Handle the case when location > text.length.
    let expected_location = location.min(text_len);
    // Highest score beyond which we give up.
    let mut current_threshold = options.threshold;
    // Get all exact matches, here for speed up.
    let mut best_location = expected_location;
    while let Some(index) = utf16_index_of(text, pattern, best_location) {
        let score = compute_score_1(pattern_len, 0, index, expected_location, options);
        current_threshold = current_threshold.min(score);
        best_location = index + pattern_len;
    }

    // Reset the best location (`-1`).
    let mut best_location: Option<usize> = None;
    let mut last_bit_arr: Vec<u32> = Vec::new();
    let mut final_score = 1.0_f64;
    let mut bin_max = pattern_len + text_len;
    let mask = 1u32 << (pattern_len - 1);

    for i in 0..pattern_len {
        // Scan for the best match; each iteration allows for one more error.
        // A binary search decides how far from the expected location this
        // error level may stray.
        let mut bin_min = 0usize;
        let mut bin_mid = bin_max;
        while bin_min < bin_mid {
            let score = compute_score_1(
                pattern_len,
                i,
                expected_location + bin_mid,
                expected_location,
                options,
            );
            if score <= current_threshold {
                bin_min = bin_mid;
            } else {
                bin_max = bin_mid;
            }
            bin_mid = (bin_max - bin_min) / 2 + bin_min;
        }
        // Use the result from this iteration as the maximum for the next.
        bin_max = bin_mid;

        let mut start = (expected_location as isize - bin_mid as isize + 1).max(1) as usize;
        let finish = (expected_location + bin_mid).min(text_len) + pattern_len;

        let mut bit_arr = vec![0u32; finish + 2];
        bit_arr[finish + 1] = (1u32 << i).wrapping_sub(1);

        let mut j = finish;
        while j >= start {
            let current_location = j - 1;
            // `text.charAt` past the end is "", which no alphabet holds.
            let char_match = text
                .get(current_location)
                .and_then(|unit| pattern_alphabet.get(unit))
                .copied()
                .unwrap_or(0);

            // First pass: exact match.
            bit_arr[j] = ((bit_arr[j + 1] << 1) | 1) & char_match;

            // Subsequent passes: fuzzy match.
            if i != 0 {
                let last = |index: usize| last_bit_arr.get(index).copied().unwrap_or(0);
                bit_arr[j] |= ((last(j + 1) | last(j)) << 1) | 1 | last(j + 1);
            }

            if bit_arr[j] & mask != 0 {
                final_score =
                    compute_score_1(pattern_len, i, current_location, expected_location, options);
                // This match will almost certainly be better than any
                // existing match. But check anyway.
                if final_score <= current_threshold {
                    current_threshold = final_score;
                    best_location = Some(current_location);
                    // Already passed `loc`, downhill from here on in.
                    if current_location <= expected_location {
                        break;
                    }
                    // When passing `bestLocation`, don't exceed our current
                    // distance from `expectedLocation`.
                    start = (2 * expected_location as isize - current_location as isize).max(1)
                        as usize;
                }
            }
            j -= 1;
        }

        // No hope for a (better) match at greater error levels.
        let score = compute_score_1(
            pattern_len,
            i + 1,
            expected_location,
            expected_location,
            options,
        );
        if score > current_threshold {
            break;
        }
        last_bit_arr = bit_arr;
    }

    // Exact matches (a score of 0) count as "almost" exact.
    (best_location.is_some(), final_score.max(BITAP_MIN_SCORE))
}

/// One `MAX_BITS`-wide piece of the pattern and where it starts (`addChunk`,
/// `fuse.mjs:763-769`).
struct Chunk {
    pattern: Vec<u16>,
    alphabet: HashMap<u16, u32>,
    start_index: usize,
}

/// Maps to Fuse's `BitapSearch` (`fuse.mjs:730`): a pattern compiled once, then
/// tested against many texts.
pub struct BitapSearch {
    pattern: String,
    chunks: Vec<Chunk>,
    options: FuseOptions,
}

impl BitapSearch {
    /// Maps to `new BitapSearch(pattern, options)` (`fuse.mjs:731-790`): the
    /// lowercased pattern cut into `MAX_BITS` chunks, the last one taken from
    /// the end so it is full width; an empty pattern has none.
    pub fn new(pattern: &str, options: FuseOptions) -> Self {
        let pattern = pattern.to_lowercase();
        let units = pattern.encode_utf16().collect::<Vec<_>>();
        let mut chunks = Vec::new();
        let mut add_chunk = |pattern: &[u16], start_index: usize| {
            chunks.push(Chunk {
                pattern: pattern.to_vec(),
                alphabet: create_pattern_alphabet(pattern),
                start_index,
            });
        };
        let len = units.len();
        if len > MAX_BITS {
            let remainder = len % MAX_BITS;
            let end = len - remainder;
            let mut i = 0;
            while i < end {
                add_chunk(&units[i..i + MAX_BITS], i);
                i += MAX_BITS;
            }
            if remainder != 0 {
                let start_index = len - MAX_BITS;
                add_chunk(&units[start_index..], start_index);
            }
        } else if len > 0 {
            add_chunk(&units, 0);
        }
        Self {
            pattern,
            chunks,
            options,
        }
    }

    /// Maps to `BitapSearch.searchIn(text)` (`fuse.mjs:792-859`), which returns
    /// `{ isMatch, score }`; `None` here is `isMatch: false`.
    ///
    /// Fuse's only unconditional zero is `this.pattern === text` (:800), the
    /// **whole field**. Anything else goes through [`search`] per chunk: a
    /// hit in any chunk matches, and the score is the chunks' mean — every
    /// one floored at 0.001 (:704), so a substring at offset 0 scores 0.001,
    /// not 0, and a lone description word starting with the query cannot rank
    /// like a whole-field match.
    pub fn search_in(&self, text: &str) -> Option<f64> {
        let text = text.to_lowercase();
        if text == self.pattern {
            return Some(0.0);
        }
        let text = text.encode_utf16().collect::<Vec<_>>();
        let mut total_score = 0.0;
        let mut has_matches = false;
        for chunk in &self.chunks {
            let (is_match, score) = search(
                &text,
                &chunk.pattern,
                &chunk.alphabet,
                self.options.location + chunk.start_index,
                &self.options,
            );
            if is_match {
                has_matches = true;
            }
            total_score += score;
        }
        has_matches.then(|| total_score / self.chunks.len() as f64)
    }

    /// Maps to `computeScore(results, ...)` (`fuse.mjs:1417`) applied to one
    /// item's keys:
    ///
    /// ```js
    /// totalScore *= Math.pow(
    ///   score === 0 && weight ? Number.EPSILON : score,
    ///   (weight || 1) * (ignoreFieldNorm ? 1 : norm)
    /// )
    /// ```
    ///
    /// Three details carry the behaviour, and getting any of them wrong
    /// inverts the ranking:
    ///
    /// - the weight is an **exponent**, not a linear scale. Scaling linearly
    ///   caps a light key's best possible score at `1 - w/max`, so a literal
    ///   hit on a description would lose to a merely fuzzy hit on a heavier
    ///   key. As an exponent the weight sharpens the good end without imposing
    ///   a floor.
    /// - a perfect 0 becomes `EPSILON` first. Raising a literal 0 to any power
    ///   is still 0, which would make every perfect hit indistinguishable;
    ///   `EPSILON^w` keeps them ordered by weight while staying far below any
    ///   inexact match.
    /// - only matched keys are multiplied, mirroring Fuse iterating
    ///   `result.matches`. Matching more keys is therefore strictly better.
    ///
    /// The weights are the configured ones as they are: a string search's
    /// `result.matches` carry `this._myIndex.keys` (:1690-1745), built by
    /// `createKey` without normalizing.
    ///
    /// `keys` comes in the order Fuse matches them: key by key, and an array
    /// key's elements last to first (`FuseIndex._addObject` pops them off a
    /// stack, :394-431), since the product is taken in that order. A blank
    /// value is not indexed (`isBlank`, :416, :434) and so never matches.
    pub fn compute_score(&self, keys: &[FuseKey<'_>]) -> Option<f64> {
        let mut total_score = 1.0_f64;
        let mut matched = false;
        for key in keys {
            if key.value.js_trim().is_empty() {
                continue;
            }
            let Some(score) = self.search_in(key.value) else {
                continue;
            };
            matched = true;
            let base = if score == 0.0 { f64::EPSILON } else { score };
            total_score *= base.powf(key.weight * field_norm(key.value));
        }
        matched.then_some(total_score)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `OPTIONS` in `generators/fuse_bitap_oracle.mjs`, by index.
    fn oracle_options(index: u64) -> FuseOptions {
        let defaults = FuseOptions::default();
        match index {
            0 => FuseOptions {
                threshold: 0.3,
                location: 0,
                distance: 100.0,
                ..defaults
            },
            1 => FuseOptions {
                threshold: 0.6,
                ..defaults
            },
            2 => FuseOptions {
                threshold: 0.3,
                ignore_location: true,
                ..defaults
            },
            3 => FuseOptions {
                threshold: 0.6,
                distance: 0.0,
                ..defaults
            },
            4 => FuseOptions {
                threshold: 0.4,
                location: 5,
                distance: 10.0,
                ..defaults
            },
            other => panic!("no oracle options #{other}"),
        }
    }

    /// Every case in `tests/fixtures/oracles/fuse-7.0.0/cases.jsonl`, which
    /// `generators/fuse_bitap_oracle.mjs` draws from the fuse.js CC ships:
    /// typos, transpositions, prefixes, patterns past `MAX_BITS`, CJK and
    /// surrogate pairs, under the three call sites' options and two branches
    /// none of them takes. "bitap" lines are `searchIn` alone and agree to the
    /// bit; "keys" lines go through `computeScore`, whose `Math.pow` V8 and
    /// JavaScriptCore round apart in the last bits, so they agree within
    /// 1e-12.
    #[test]
    fn search_matches_the_fuse_oracle() {
        let cases = include_str!("../../tests/fixtures/oracles/fuse-7.0.0/cases.jsonl");
        let mut failures = Vec::new();
        for (index, line) in cases.lines().enumerate() {
            let case: serde_json::Value = serde_json::from_str(line).expect("an oracle line");
            let pattern = case["p"].as_str().expect("a pattern");
            let search = BitapSearch::new(pattern, oracle_options(case["o"].as_u64().unwrap()));
            let expected = case["s"].as_f64();
            let (actual, exact) = match case["k"].as_str() {
                Some("bitap") => (search.search_in(case["t"].as_str().unwrap()), true),
                Some("keys") => {
                    // KEYS in the generator: name 3, parts 2, title 1, words
                    // 0.5 — array elements last to first, as Fuse matches.
                    let doc = &case["d"];
                    let strings = |key: &str| {
                        doc[key]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|value| value.as_str().unwrap())
                            .collect::<Vec<_>>()
                    };
                    let parts = strings("parts");
                    let words = strings("words");
                    let mut keys = vec![FuseKey::new(doc["name"].as_str().unwrap(), 3.0)];
                    keys.extend(parts.iter().rev().map(|part| FuseKey::new(part, 2.0)));
                    keys.push(FuseKey::new(doc["title"].as_str().unwrap(), 1.0));
                    keys.extend(words.iter().rev().map(|word| FuseKey::new(word, 0.5)));
                    (search.compute_score(&keys), false)
                }
                other => panic!("unknown case kind {other:?}"),
            };
            let agrees = match (actual, expected) {
                (None, None) => true,
                (Some(actual), Some(expected)) if exact => actual == expected,
                (Some(actual), Some(expected)) => {
                    (actual - expected).abs() <= 1e-12 * expected.abs()
                }
                _ => false,
            };
            if !agrees {
                failures.push(format!("line {}: {line} -> {actual:?}", index + 1));
            }
        }
        assert!(
            failures.is_empty(),
            "{} of {} cases differ from fuse.js:\n{}",
            failures.len(),
            cases.lines().count(),
            failures[..failures.len().min(20)].join("\n")
        );
    }
}
