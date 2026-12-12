//! Maps to: CC `skills/bundled/loremIpsum.ts`: `lorem-ipsum` (internal
//! audience only), filler text of about the requested number of tokens for
//! long-context testing: random sentences of one-token words.

use crate::skills::bundled_skills::{BundledSkillDefinition, register_bundled_skill};
use crate::types::message::UserContent;
use crate::utils::build_profile::{InternalCapability, has_internal_capability};
use crate::utils::string_utils::JsTrim as _;

/// Maps to: CC `ONE_TOKEN_WORDS` (`:3-200`).
// Verified 1-token words (tested via API token counting)
// All common English words confirmed to tokenize as single tokens
const ONE_TOKEN_WORDS: &[&str] = &[
    // Articles & pronouns
    "the", "a", "an", "I", "you", "he", "she", "it", "we", "they", "me", "him", "her", "us", "them",
    "my", "your", "his", "its", "our", "this", "that", "what", "who", // Common verbs
    "is", "are", "was", "were", "be", "been", "have", "has", "had", "do", "does", "did", "will",
    "would", "can", "could", "may", "might", "must", "shall", "should", "make", "made", "get",
    "got", "go", "went", "come", "came", "see", "saw", "know", "take", "think", "look", "want",
    "use", "find", "give", "tell", "work", "call", "try", "ask", "need", "feel", "seem", "leave",
    "put", // Common nouns & adjectives
    "time", "year", "day", "way", "man", "thing", "life", "hand", "part", "place", "case", "point",
    "fact", "good", "new", "first", "last", "long", "great", "little", "own", "other", "old",
    "right", "big", "high", "small", "large", "next", "early", "young", "few", "public", "bad",
    "same", "able", // Prepositions & conjunctions
    "in", "on", "at", "to", "for", "of", "with", "from", "by", "about", "like", "through", "over",
    "before", "between", "under", "since", "without", "and", "or", "but", "if", "than", "because",
    "as", "until", "while", "so", "though", "both", "each", "when", "where", "why", "how",
    // Common adverbs
    "not", "now", "just", "more", "also", "here", "there", "then", "only", "very", "well", "back",
    "still", "even", "much", "too", "such", "never", "again", "most", "once", "off", "away",
    "down", "out", "up", // Tech/common words
    "test", "code", "data", "file", "line", "text", "word", "number", "system", "program", "set",
    "run", "value", "name", "type", "state", "end", "start",
];

/// `Math.floor(Math.random() * n)`.
fn random_below(n: usize) -> usize {
    (crate::utils::auth::math_random() * n as f64).floor() as usize
}

/// Maps to: CC `generateLoremIpsum` (`:202-232`): sentences of 10 to 20
/// words, each word one token, ended by `. ` after the sentence's last word
/// or the last token; after a sentence, a paragraph break one time in five
/// while tokens remain; the whole trimmed.
fn generate_lorem_ipsum(target_tokens: u64) -> String {
    let mut tokens = 0;
    let mut result = String::new();

    while tokens < target_tokens {
        // Sentence: 10-20 words
        let sentence_length = 10 + random_below(11);
        let mut words_in_sentence = 0;

        let mut i = 0;
        while i < sentence_length && tokens < target_tokens {
            let word = ONE_TOKEN_WORDS[random_below(ONE_TOKEN_WORDS.len())];
            result.push_str(word);
            tokens += 1;
            words_in_sentence += 1;

            if i == sentence_length - 1 || tokens >= target_tokens {
                result.push_str(". ");
            } else {
                result.push(' ');
            }
            i += 1;
        }

        // Paragraph break every 5-8 sentences (roughly 20% chance per sentence)
        if words_in_sentence > 0
            && crate::utils::auth::math_random() < 0.2
            && tokens < target_tokens
        {
            result.push_str("\n\n");
        }
    }

    result.js_trim().to_string()
}

/// Maps to: CC `registerLoremIpsumSkill` (`:234-282`).
pub fn register_lorem_ipsum_skill() {
    if !has_internal_capability(InternalCapability::Commands) {
        return;
    }

    register_bundled_skill(BundledSkillDefinition {
        argument_hint: Some("[token_count]"),
        user_invocable: true,
        ..BundledSkillDefinition::new(
            "lorem-ipsum",
            "Generate filler text for long context testing. Specify token count as argument (e.g., /lorem-ipsum 50000). Outputs approximately the requested number of tokens. Ant-only.",
            get_prompt_for_command,
        )
    });
}

/// CC `:245-280`: `parseInt(args)`; arguments that parse to nothing or to
/// no positive count are refused, none at all ask for 10,000 tokens, and
/// more than 500,000 are capped with a note ahead of the text.
fn get_prompt_for_command(
    args: &str,
    _context: &crate::tool::ToolUseContext,
) -> anyhow::Result<Vec<UserContent>> {
    let parsed = crate::utils::string_utils::js_parse_int(args, None);

    if !args.is_empty() && (parsed.is_nan() || parsed <= 0.0) {
        return Ok(vec![UserContent::Text(
            "Invalid token count. Please provide a positive number (e.g., /lorem-ipsum 10000)."
                .to_string()
                .into(),
        )]);
    }

    // `parsed || 10000`: NaN and 0 are falsy.
    let target_tokens = if parsed.is_nan() || parsed == 0.0 {
        10000.0
    } else {
        parsed
    };

    // Cap at 500k tokens for safety
    let capped_tokens = target_tokens.min(500_000.0);

    if capped_tokens < target_tokens {
        return Ok(vec![UserContent::Text(
            format!(
                "Requested {} tokens, but capped at 500,000 for safety.\n\n{}",
                ryu_js::Buffer::new().format(target_tokens),
                generate_lorem_ipsum(capped_tokens as u64)
            )
            .into(),
        )]);
    }

    let lorem_text = generate_lorem_ipsum(capped_tokens as u64);

    // Just dump the lorem ipsum text into the conversation
    Ok(vec![UserContent::Text(lorem_text.into())])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// CC 2.1.88's internal-audience skills, from
    /// `tests/fixtures/oracles/generators/bs5_ant_skills_oracle.mjs`.
    const ORACLE: &str =
        include_str!("../../../tests/fixtures/oracles/ant-skills-2.1.88/ant.jsonl");

    fn oracle() -> Vec<Value> {
        ORACLE
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect()
    }

    /// `filler`'s shape as CC's generator makes it: every word one of
    /// [`ONE_TOKEN_WORDS`]; sentences of 10 to 20 words, the last one
    /// possibly shorter; each ended by a period; a paragraph break only
    /// right after a sentence's `. `; nothing trailing.
    fn assert_lorem_shape(filler: &str) {
        assert!(
            filler.ends_with('.'),
            "{}",
            &filler[filler.len().saturating_sub(40)..]
        );
        assert_eq!(filler.js_trim(), filler);
        for (at, _) in filler.match_indices("\n\n") {
            assert!(
                filler[..at].ends_with(". "),
                "a break at {at} not after a sentence"
            );
        }
        let known: std::collections::HashSet<&str> = ONE_TOKEN_WORDS.iter().copied().collect();
        let flat = filler.replace("\n\n", "");
        let sentences: Vec<&str> = flat.trim_end_matches('.').split(". ").collect();
        for (i, sentence) in sentences.iter().enumerate() {
            let words: Vec<&str> = sentence.split(' ').collect();
            assert!(words.iter().all(|word| known.contains(word)), "{sentence}");
            let last = i + 1 == sentences.len();
            assert!(
                words.len() <= 20 && (words.len() >= 10 || last),
                "{} words: {sentence}",
                words.len()
            );
        }
    }

    /// The words CC's 500,000-token run used, which is all of its list.
    fn cc_words(oracle: &[Value]) -> Vec<String> {
        oracle
            .iter()
            .find_map(|row| row.get("lorem_words"))
            .and_then(Value::as_array)
            .expect("the word record")
            .iter()
            .map(|word| word.as_str().unwrap().to_string())
            .collect()
    }

    /// Over a 500,000-word run of CC's generator (`:202-232`): every word of
    /// its list used; every sentence length from 10 to 20 met; a paragraph
    /// break after about one sentence in five (`Math.random() < 0.2` after
    /// each but the last) — at some 33,000 sentences, [0.18, 0.22] is about
    /// nine standard deviations wide.
    fn assert_lorem_statistics(filler: &str, cc_words: &[String]) {
        let used: std::collections::BTreeSet<&str> = filler
            .split_whitespace()
            .map(|word| word.trim_end_matches('.'))
            .collect();
        assert_eq!(used.into_iter().collect::<Vec<_>>(), cc_words);
        let flat = filler.replace("\n\n", "");
        let sentences: Vec<&str> = flat.trim_end_matches('.').split(". ").collect();
        let lengths: std::collections::BTreeSet<usize> = sentences[..sentences.len() - 1]
            .iter()
            .map(|sentence| sentence.split(' ').count())
            .collect();
        assert_eq!(lengths, (10..=20).collect());
        let ratio = filler.matches("\n\n").count() as f64 / (sentences.len() - 1) as f64;
        assert!((0.18..=0.22).contains(&ratio), "{ratio}");
    }

    /// CC `:245-280`: `parseInt`'s refusals give CC's text; otherwise the
    /// filler has the requested number of words (10,000 by default), capped
    /// at 500,000 behind CC's note, the requested count printed as a JS
    /// number.
    #[test]
    fn lorem_ipsum_answers_each_argument_as_cc_does() {
        let oracle = oracle();
        let cc_words = cc_words(&oracle);
        let mut cases = 0;
        let mut long_runs = 0;
        for case in oracle.iter().filter(|row| row["skill"] == "lorem-ipsum") {
            cases += 1;
            let args = case["args"].as_str().unwrap();
            let blocks = get_prompt_for_command(args, &Default::default()).unwrap();
            let [UserContent::Text(text)] = blocks.as_slice() else {
                panic!("{blocks:?}");
            };
            if let Some(expected) = case["text"].as_str() {
                assert_eq!(text, expected, "{args:?}");
                continue;
            }
            let (prefix, filler) = match case["prefix"].as_str() {
                Some(_) => {
                    let (prefix, filler) = text.split_once("\n\n").unwrap();
                    (Some(prefix), filler)
                }
                None => (None, text.as_str()),
            };
            assert_eq!(prefix, case["prefix"].as_str(), "{args:?}");
            let words = filler.split_whitespace().count();
            assert_eq!(Some(words as u64), case["words"].as_u64(), "{args:?}");
            assert_lorem_shape(filler);
            if words == 500_000 {
                long_runs += 1;
                assert_lorem_statistics(filler, &cc_words);
            }
        }
        assert_eq!(cases, 18);
        // `500000` and the four capped requests.
        assert_eq!(long_runs, 5);
    }

    /// CC `ONE_TOKEN_WORDS` (`:3-200`) is not exported; the oracle records
    /// every word a 500,000-token run of CC's generator used, which is all of
    /// them.
    #[test]
    fn the_word_list_is_cc_s() {
        let mut words: Vec<&str> = ONE_TOKEN_WORDS.to_vec();
        words.sort_unstable();
        words.dedup();
        assert_eq!(words.len(), ONE_TOKEN_WORDS.len(), "a word twice");
        assert_eq!(words, cc_words(&oracle()));
    }
}
