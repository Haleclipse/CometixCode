//! Maps to: CC `utils/sanitization.ts`.
//!
//! Unicode sanitization against hidden-character attacks: ASCII smuggling and
//! hidden prompt injection, where tag characters, format controls, private-use
//! code points and noncharacters carry instructions a user does not see and a
//! model reads (HackerOne report #3086545, against an MCP implementation).
//! Reference:
//! <https://embracethered.com/blog/posts/2024/hiding-and-finding-text-with-unicode-tags/>

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;
use unicode_normalization::UnicodeNormalization as _;

/// CC's method 1, the `Cf`, `Co` and `Cn` categories, and method 2, explicit
/// ranges for engines without property classes. The ranges are all in the
/// categories, so one class strips both.
static DANGEROUS_CHARACTERS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"[\p{Cf}\p{Co}\p{Cn}\u{200B}-\u{200F}\u{202A}-\u{202E}\u{2066}-\u{2069}\u{FEFF}\u{E000}-\u{F8FF}]",
    )
    .expect("fixed source pattern")
});

/// Maps to: CC `sanitization.ts:25-65` `partiallySanitizeUnicode`. `Err` is
/// the error CC throws for a text that took ten rounds, even if the last one
/// changed nothing.
pub fn partially_sanitize_unicode(prompt: &str) -> Result<String, String> {
    const MAX_ITERATIONS: usize = 10;
    let mut current = prompt.to_string();
    let mut previous = String::new();
    let mut iterations = 0;

    // Sanitize until nothing changes or the limit is reached
    while current != previous && iterations < MAX_ITERATIONS {
        previous = current;
        // NFKC normalization handles composed character sequences
        let normalized = previous.nfkc().collect::<String>();
        current = DANGEROUS_CHARACTERS
            .replace_all(&normalized, "")
            .into_owned();
        iterations += 1;
    }

    // "If we hit max iterations, crash loudly."
    if iterations >= MAX_ITERATIONS {
        let units = prompt.encode_utf16().take(100).collect::<Vec<_>>();
        return Err(format!(
            "Unicode sanitization reached maximum iterations ({MAX_ITERATIONS}) for input: {}",
            String::from_utf16_lossy(&units)
        ));
    }
    Ok(current)
}

/// Maps to: CC `sanitization.ts:67-91` `recursivelySanitizeUnicode`: every
/// string of the value, object keys included.
pub fn recursively_sanitize_unicode(value: Value) -> Result<Value, String> {
    Ok(match value {
        Value::String(text) => Value::String(partially_sanitize_unicode(&text)?),
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(recursively_sanitize_unicode)
                .collect::<Result<_, _>>()?,
        ),
        Value::Object(entries) => {
            let mut sanitized = serde_json::Map::new();
            for (key, value) in entries {
                sanitized.insert(
                    partially_sanitize_unicode(&key)?,
                    recursively_sanitize_unicode(value)?,
                );
            }
            Value::Object(sanitized)
        }
        other => other,
    })
}
