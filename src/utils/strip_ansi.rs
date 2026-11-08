//! Maps to: npm `strip-ansi` 7.2.0 with its `ansi-regex` 6.2.2
//! (`node_modules/strip-ansi/index.js`, `node_modules/ansi-regex/index.js`;
//! the dependency `../rebuild` consumes, not a CC source file — same
//! classification as `utils/zod` and `utils/ignore`).

use std::sync::LazyLock;

/// `ansiRegex()`: an OSC sequence up to its first string terminator (BEL,
/// `ESC \` or U+009C), or a CSI-like sequence — ESC or U+009B, optional
/// intermediates, optional `;`/`:`-separated parameters of up to four digits,
/// then a final byte. JS `\d` is ASCII digits only.
static ANSI_REGEX: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(concat!(
        r"(?:\x1b\][\s\S]*?(?:\x07|\x1b\\|\x{9c}))",
        r"|",
        r"[\x1b\x{9b}][\[\]()#;?]*(?:[0-9]{1,4}(?:[;:][0-9]{0,4})*)?[0-9A-PR-TZcf-nq-uy=><~]",
    ))
    .expect("ansi-regex pattern")
});

/// `stripAnsi(string)`, with its fast path for text holding neither
/// introducer.
pub fn strip_ansi(string: &str) -> std::borrow::Cow<'_, str> {
    if !string.contains('\u{1b}') && !string.contains('\u{9b}') {
        return std::borrow::Cow::Borrowed(string);
    }
    ANSI_REGEX.replace_all(string, "")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `stripAnsi` itself on Node and Bun (identical) for each input.
    #[test]
    fn strips_like_the_npm_package() {
        let cases = [
            ("plain", "plain"),
            ("\u{1b}[31mred\u{1b}[0m text", "red text"),
            ("\u{1b}]8;;https://x.y\u{7}link\u{1b}]8;;\u{7}", "link"),
            ("\u{1b}]0;title\u{1b}\\after", "after"),
            ("\u{9b}1;2mcsi8bit", "csi8bit"),
            ("\u{1b}[38;5;200mx\u{1b}[39m", "x"),
            ("\u{1b}(Bkeep", "keep"),
            ("\u{1b}[?25hshow", "show"),
            ("\u{1b}[12345mfive digits", "mfive digits"),
            ("\u{1b}Mreverse", "reverse"),
            ("\u{1b}]unterminated osc", "nterminated osc"),
            ("a\u{1b}[1:2:3mb", "ab"),
        ];
        for (input, expected) in cases {
            assert_eq!(strip_ansi(input), expected, "{input:?}");
        }
    }
}
