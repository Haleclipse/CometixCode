//! Maps to: CC `utils/displayTags.ts`.

/// Maps to CC `utils/displayTags.ts:15-28` `stripDisplayTags`.
pub fn strip_display_tags(text: &str) -> String {
    let result = strip_display_tags_allow_empty(text);
    if result.is_empty() {
        text.to_string()
    } else {
        result
    }
}

/// Maps to CC `utils/displayTags.ts:36-38` `stripDisplayTagsAllowEmpty`.
pub fn strip_display_tags_allow_empty(text: &str) -> String {
    static PATTERN: std::sync::LazyLock<regress::Regex> = std::sync::LazyLock::new(|| {
        regress::Regex::new(r"<([a-z][\w-]*)(?:\s[^>]*)?>[\s\S]*?</\1>\n?")
            .expect("constant display-tag pattern")
    });
    remove_matches(&PATTERN, text)
}

/// Maps to: CC `utils/displayTags.ts:41-50` `stripIdeContextTags`. User-authored
/// HTML must survive resubmission.
pub fn strip_ide_context_tags(text: &str) -> String {
    static PATTERN: std::sync::LazyLock<regress::Regex> = std::sync::LazyLock::new(|| {
        regress::Regex::new(r"<(ide_opened_file|ide_selection)(?:\s[^>]*)?>[\s\S]*?</\1>\n?")
            .expect("constant IDE context pattern")
    });
    remove_matches(&PATTERN, text)
}

/// `text.replace(pattern, '').trim()` for a global JS pattern (regress runs
/// it with JS semantics, `\s` included), with JS `trim`. An empty replacement
/// over these patterns needs none of `string_utils::js_regex_replace_all`'s
/// UTF-16 round trip, and titles are stripped per list row.
fn remove_matches(pattern: &regress::Regex, text: &str) -> String {
    use crate::utils::string_utils::JsTrim;
    let mut result = String::new();
    let mut end = 0;
    for matched in pattern.find_iter(text) {
        result.push_str(&text[end..matched.range.start]);
        end = matched.range.end;
    }
    result.push_str(&text[end..]);
    result.js_trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_ide_context_tags_matches_official_resubmit_filter() {
        assert_eq!(
            strip_ide_context_tags(
                "<ide_selection path=\"a\">one\ntwo</ide_selection>\n<code>keep</code>"
            ),
            "<code>keep</code>"
        );
        assert_eq!(
            strip_ide_context_tags("<ide_opened_file>x</ide_selection>"),
            "<ide_opened_file>x</ide_selection>"
        );
        assert_eq!(
            strip_ide_context_tags("<ide_opened_file>x</ide_opened_file>\n"),
            ""
        );
    }
    #[test]
    fn strip_display_tags_matches_official_backreference_and_fallback() {
        assert_eq!(
            strip_display_tags("<fooBar>internal</fooBar>\nvisible"),
            "visible"
        );
        assert_eq!(
            strip_display_tags("<foo a=\"x\">hidden</foo> visible"),
            "visible"
        );
        assert_eq!(strip_display_tags("<foo>only</foo>"), "<foo>only</foo>");
        assert_eq!(strip_display_tags_allow_empty("<foo>only</foo>"), "");
        assert_eq!(
            strip_display_tags("<foo>keep</bar> tail"),
            "<foo>keep</bar> tail"
        );
        assert_eq!(
            strip_display_tags("<Foo>keep</Foo> tail"),
            "<Foo>keep</Foo> tail"
        );
    }

    /// Session-title shapes: IDE blocks with their newline, several blocks in
    /// a row, `_` in a tag name, capitalized and mismatched tags kept.
    #[test]
    fn display_tag_stripping_matches_official_backreferenced_regex_shape() {
        assert_eq!(
            strip_display_tags_allow_empty(
                "<ide_opened_file>/tmp/a.rs</ide_opened_file>\nResume this"
            ),
            "Resume this"
        );
        assert_eq!(
            strip_display_tags_allow_empty("<hook>one</hook>\n<tick>two</tick>\nReal title"),
            "Real title"
        );
        assert_eq!(strip_display_tags_allow_empty("<hook>one</hook>"), "");
        assert_eq!(strip_display_tags("<hook>one</hook>"), "<hook>one</hook>");
        assert_eq!(
            strip_display_tags_allow_empty("<Button>keep user prose</Button>"),
            "<Button>keep user prose</Button>"
        );
        assert_eq!(
            strip_display_tags_allow_empty("<ide_opened_file>keep mismatched</ide_selection>"),
            "<ide_opened_file>keep mismatched</ide_selection>"
        );
    }
}
