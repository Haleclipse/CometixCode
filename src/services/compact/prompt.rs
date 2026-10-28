//! Compaction prompts and summary formatting.
//! Maps to CC `services/compact/prompt.ts`.

use crate::utils::string_utils::{JsTrim, js_regex_replace, js_regex_replace_all};
use std::sync::LazyLock;

const COMPACT_PROMPT_TEMPLATE: &str = include_str!("base_compact_prompt.txt");

/// Maps to CC `getCompactPrompt(...)`.
pub fn get_compact_prompt(custom_instructions: Option<&str>) -> String {
    let custom = custom_instructions
        .filter(|instructions| !instructions.trim().is_empty())
        .map(|instructions| format!("\n\nAdditional Instructions:\n{instructions}"))
        .unwrap_or_default();
    COMPACT_PROMPT_TEMPLATE.replace("\n{{CUSTOM_INSTRUCTIONS}}", &custom)
}

/// Maps to CC prompt.ts#getPartialCompactPrompt. Template text is copied from CC 2.1.88.
pub fn get_partial_compact_prompt(
    custom_instructions: Option<&str>,
    direction: crate::types::message::PartialCompactDirection,
) -> String {
    let template = match direction {
        crate::types::message::PartialCompactDirection::From => {
            include_str!("partial_compact_from_prompt.txt")
        }
        crate::types::message::PartialCompactDirection::UpTo => {
            include_str!("partial_compact_up_to_prompt.txt")
        }
    };
    let custom = custom_instructions
        .filter(|text| !text.trim().is_empty())
        .map(|text| format!("\n\nAdditional Instructions:\n{text}"))
        .unwrap_or_default();
    template.replace("{{CUSTOM_INSTRUCTIONS}}", &custom)
}

/// Maps to CC `formatCompactSummary(...)`.
/// CC `prompt.ts:311-335`. The summary is model output, so its text goes in
/// as a string replaceValue as in CC: `$&`, `` $` ``, `$'` and `$$` in it are
/// expanded.
pub fn format_compact_summary(summary: &str) -> String {
    let mut formatted_summary = js_regex_replace(summary, &ANALYSIS_SECTION, "");

    if let Some(summary_match) = SUMMARY_CAPTURE.find(&formatted_summary) {
        let content = summary_match
            .group(1)
            .map(|range| formatted_summary[range].to_owned())
            .unwrap_or_default();
        formatted_summary = js_regex_replace(
            &formatted_summary,
            &SUMMARY_SECTION,
            &format!("Summary:\n{}", content.js_trim()),
        );
    }

    formatted_summary = js_regex_replace_all(&formatted_summary, &BLANK_LINES, "\n\n");
    formatted_summary.js_trim().to_owned()
}

// CC `prompt.ts:316, 322, 326, 332`.
static ANALYSIS_SECTION: LazyLock<regress::Regex> =
    LazyLock::new(|| regress::Regex::new(r"<analysis>[\s\S]*?<\/analysis>").expect("source regex"));
static SUMMARY_CAPTURE: LazyLock<regress::Regex> =
    LazyLock::new(|| regress::Regex::new(r"<summary>([\s\S]*?)<\/summary>").expect("source regex"));
static SUMMARY_SECTION: LazyLock<regress::Regex> =
    LazyLock::new(|| regress::Regex::new(r"<summary>[\s\S]*?<\/summary>").expect("source regex"));
static BLANK_LINES: LazyLock<regress::Regex> =
    LazyLock::new(|| regress::Regex::new(r"\n\n+").expect("source regex"));

/// Maps to CC `getCompactUserSummaryMessage(...)`.
pub fn get_compact_user_summary_message(
    summary: &str,
    suppress_follow_up_questions: bool,
    transcript_path: Option<&str>,
    recent_messages_preserved: bool,
) -> String {
    let mut base = format!(
        "This session is being continued from a previous conversation that ran out of context. The summary below covers the earlier portion of the conversation.\n\n{}",
        format_compact_summary(summary)
    );
    if let Some(path) = transcript_path.filter(|path| !path.is_empty()) {
        base.push_str("\n\nIf you need specific details from before compaction (like exact code snippets, error messages, or content you generated), read the full transcript at: ");
        base.push_str(path);
    }
    if recent_messages_preserved {
        base.push_str("\n\nRecent messages are preserved verbatim.");
    }
    if suppress_follow_up_questions {
        base.push_str(
            "\nContinue the conversation from where it left off without asking the user any further questions. Resume directly — do not acknowledge the summary, do not recap what was happening, do not preface with \"I'll continue\" or similar. Pick up the last task as if the break never happened.",
        );
    }
    base
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_prompt_matches_official_no_tools_and_custom_instruction_shape() {
        let prompt = get_compact_prompt(Some("Focus on Rust changes"));
        assert!(prompt.starts_with("CRITICAL: Respond with TEXT ONLY."));
        assert!(prompt.contains("Additional Instructions:\nFocus on Rust changes"));
        assert!(prompt.ends_with("Tool calls will be rejected and you will fail the task."));
    }

    #[test]
    fn compact_summary_strips_analysis_and_formats_summary_like_official() {
        assert_eq!(
            format_compact_summary(
                "<analysis>draft</analysis>\n\n<summary>\nUseful context\n</summary>"
            ),
            "Summary:\nUseful context"
        );
    }

    /// Expected values from CC `formatCompactSummary` under Node and Bun: the
    /// summary text is a string replaceValue, `trim` is JS's, and each
    /// replace without `g` takes the first match only.
    #[test]
    fn compact_summary_follows_official_replace_semantics() {
        assert_eq!(
            format_compact_summary(
                "<analysis>draft</analysis>\n\n\n<summary>\n  Use $& and $' and $$ and $`.\n</summary>\n\n\n\nTail\u{feff}"
            ),
            "Summary:\nUse <summary>\n  Use $& and $' and $$ and $`.\n</summary> and \n\nTail\u{feff} and $ and \n\n.\n\nTail"
        );
        assert_eq!(
            format_compact_summary("pre <summary>\u{85}a\u{85}</summary> post"),
            "pre Summary:\n\u{85}a\u{85} post"
        );
        assert_eq!(
            format_compact_summary("<summary>one</summary><summary>two</summary>"),
            "Summary:\none<summary>two</summary>"
        );
        assert_eq!(
            format_compact_summary("<analysis>a</analysis><analysis>b</analysis>"),
            "<analysis>b</analysis>"
        );
    }
    #[test]
    fn partial_prompt_matches_official_direction_and_instruction_order() {
        use crate::types::message::PartialCompactDirection;
        // CC prompt.ts:274-294, external text is copied verbatim to the two templates.
        let from =
            get_partial_compact_prompt(Some("  keep decisions  "), PartialCompactDirection::From);
        assert!(from.starts_with("CRITICAL: Respond with TEXT ONLY. Do NOT call any tools."));
        assert!(from.contains("RECENT portion of the conversation"));
        assert!(from.contains("\n\nAdditional Instructions:\n  keep decisions  \n\nREMINDER:"));
        let up = get_partial_compact_prompt(Some(" "), PartialCompactDirection::UpTo);
        assert!(
            up.contains("newer messages that build on this context will follow after your summary")
        );
        assert!(!up.contains("Additional Instructions:"));
        assert!(up.ends_with("Tool calls will be rejected and you will fail the task."));
    }
}
