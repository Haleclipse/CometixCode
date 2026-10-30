//! Shared shell permission rule matching utilities.
//! Maps to: CC `utils/permissions/shellRuleMatching.ts`.

use crate::utils::string_utils::{JsTrim, js_regex_replace_all};
use std::sync::LazyLock;

/// CC `:12-20`: null-byte sentinels standing for `\*` and `\\` while the
/// rest of a wildcard pattern is escaped.
const ESCAPED_STAR_PLACEHOLDER: &str = "\0ESCAPED_STAR\0";
const ESCAPED_BACKSLASH_PLACEHOLDER: &str = "\0ESCAPED_BACKSLASH\0";

fn source_regex(source: &str) -> regress::Regex {
    regress::Regex::new(source).expect("shellRuleMatching.ts regex")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellPermissionRule {
    Exact { command: String },
    Prefix { prefix: String },
    Wildcard { pattern: String },
}

/// Maps to CC `permissionRuleExtractPrefix(...)`: `/^(.+):\*$/`, whose `.`
/// stops at a line terminator, so `a\nb:*` is no prefix rule.
pub fn permission_rule_extract_prefix(permission_rule: &str) -> Option<&str> {
    static PREFIX_RULE: LazyLock<regress::Regex> = LazyLock::new(|| source_regex(r"^(.+):\*$"));
    let matched = PREFIX_RULE.find(permission_rule)?;
    matched.group(1).map(|prefix| &permission_rule[prefix])
}

/// Maps to CC `hasWildcards(...)`.
pub fn has_wildcards(pattern: &str) -> bool {
    if pattern.ends_with(":*") {
        return false;
    }
    let bytes = pattern.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte != b'*' {
            continue;
        }
        let mut backslash_count = 0usize;
        let mut cursor = index;
        while cursor > 0 && bytes[cursor - 1] == b'\\' {
            backslash_count += 1;
            cursor -= 1;
        }
        if backslash_count % 2 == 0 {
            return true;
        }
    }
    false
}

/// Maps to CC `matchWildcardPattern(...)` (`:90-155`). The pattern is
/// trimmed as JS `trim` does, escaped through placeholders and
/// GetSubstitution as written, and compiled as `new RegExp(…, 's'|'si')`:
/// no `u`, so it matches UTF-16 code units and `/i` folds by ECMAScript
/// Canonicalize (the Kelvin sign is not `k`, `ſ` is not `s`). Two known
/// differences from Node: regress's case tables are Unicode 17.0 and Node
/// 24's are 16.0, so U+A7CE/A7CF, U+A7D2/A7D3 and U+A7D4/A7D5 fold together
/// here only; and V8 throws on a source of 32,768 atoms, or on some thousands
/// of `*` depending on the stack (about 15,500 bare, about 7,000 as `a*`).
/// CC's `hasPermissionsToUseToolInner` only logs that error, so the tool's
/// content rules are skipped for the call and the mode and tool-wide rules
/// decide; regress (like Bun) evaluates such a source, which is stricter, and
/// refuses only past 65,535 loops, one per `*`, taken as no match.
pub fn match_wildcard_pattern(pattern: &str, command: &str, case_insensitive: bool) -> bool {
    static REGEX_SPECIAL: LazyLock<regress::Regex> =
        LazyLock::new(|| source_regex(r#"[.+?^${}()|[\]\\'"]"#));

    let trimmed_pattern = pattern.js_trim();

    // Process the pattern to handle escape sequences: \* and \\
    let mut processed = String::new();
    let mut chars = trimmed_pattern.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.peek().copied() {
                Some('*') => {
                    chars.next();
                    processed.push_str(ESCAPED_STAR_PLACEHOLDER);
                    continue;
                }
                Some('\\') => {
                    chars.next();
                    processed.push_str(ESCAPED_BACKSLASH_PLACEHOLDER);
                    continue;
                }
                _ => {}
            }
        }
        processed.push(ch);
    }

    let escaped = js_regex_replace_all(&processed, &REGEX_SPECIAL, r"\$&");
    let with_wildcards = escaped.replace('*', ".*");
    let mut regex_pattern = with_wildcards
        .replace(ESCAPED_STAR_PLACEHOLDER, r"\*")
        .replace(ESCAPED_BACKSLASH_PLACEHOLDER, r"\\");

    let unescaped_star_count = processed.matches('*').count();
    if regex_pattern.ends_with(" .*") && unescaped_star_count == 1 {
        regex_pattern.truncate(regex_pattern.len() - " .*".len());
        regex_pattern.push_str("( .*)?");
    }

    let flags = if case_insensitive { "si" } else { "s" };
    let source = format!("^{regex_pattern}$");
    let Ok(regex) = regress::Regex::from_unicode(source.encode_utf16().map(u32::from), flags)
    else {
        return false;
    };
    let command = command.encode_utf16().collect::<Vec<_>>();
    regex.find_from_ucs2(&command, 0).next().is_some()
}

/// Maps to CC `parsePermissionRule(...)`.
pub fn parse_permission_rule(permission_rule: &str) -> ShellPermissionRule {
    if let Some(prefix) = permission_rule_extract_prefix(permission_rule) {
        return ShellPermissionRule::Prefix {
            prefix: prefix.to_string(),
        };
    }
    if has_wildcards(permission_rule) {
        return ShellPermissionRule::Wildcard {
            pattern: permission_rule.to_string(),
        };
    }
    ShellPermissionRule::Exact {
        command: permission_rule.to_string(),
    }
}

/// Maps to CC `suggestionForExactCommand(toolName, command)`.
pub fn suggestion_for_exact_command(
    tool_name: &str,
    command: &str,
) -> Vec<crate::types::permissions::PermissionUpdate> {
    vec![crate::types::permissions::PermissionUpdate::AddRules {
        destination: crate::types::permissions::PermissionUpdateDestination::LocalSettings,
        behavior: crate::types::permissions::PermissionBehavior::Allow,
        rules: vec![crate::types::permissions::PermissionRuleValue::new(
            tool_name,
            Some(command.to_string()),
        )],
    }]
}

/// Maps to CC `suggestionForPrefix(toolName, prefix)`.
pub fn suggestion_for_prefix(
    tool_name: &str,
    prefix: &str,
) -> Vec<crate::types::permissions::PermissionUpdate> {
    vec![crate::types::permissions::PermissionUpdate::AddRules {
        destination: crate::types::permissions::PermissionUpdateDestination::LocalSettings,
        behavior: crate::types::permissions::PermissionBehavior::Allow,
        rules: vec![crate::types::permissions::PermissionRuleValue::new(
            tool_name,
            Some(format!("{prefix}:*")),
        )],
    }]
}

/// Query-level helper used by `permissions.rs` rule buckets.
pub fn permission_rule_content_matches(tool_name: &str, expected: &str, actual: &str) -> bool {
    if expected == actual {
        return true;
    }
    match parse_permission_rule(expected) {
        ShellPermissionRule::Exact { .. } => false,
        ShellPermissionRule::Prefix { prefix } => {
            !is_unsafe_shell_rule_match(tool_name, actual)
                && (actual == prefix || actual.starts_with(&format!("{prefix} ")))
        }
        ShellPermissionRule::Wildcard { pattern } => {
            !is_unsafe_shell_rule_match(tool_name, actual)
                && match_wildcard_pattern(&pattern, actual, false)
        }
    }
}

/// Maps to CC Bash/PowerShell safeguards that avoid applying broad shell rules
/// to unsplit compound commands.
fn is_unsafe_shell_rule_match(tool_name: &str, actual: &str) -> bool {
    if !matches!(tool_name, "Bash" | "PowerShell") {
        return false;
    }
    ["&&", "||", ";", "|", "&", "\n", "\r", "`", "$(", "${"]
        .iter()
        .any(|operator| actual.contains(operator))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_matching_matches_official_optional_trailing_arg() {
        assert!(match_wildcard_pattern("git *", "git", false));
        assert!(match_wildcard_pattern("git *", "git status", false));
        assert!(match_wildcard_pattern(
            r"echo \* *",
            "echo * literal",
            false
        ));
        assert!(!match_wildcard_pattern(
            r"echo \* *",
            "echo anything literal",
            false
        ));
    }

    /// `tests/fixtures/oracles/shell-rule-matching-2.1.88/cases.jsonl`, written
    /// by `tests/fixtures/oracles/generators/shell_rule_matching_oracle.mjs`
    /// from CC's `parsePermissionRule` and `matchWildcardPattern` under Node 24
    /// and Bun (identical): hand-written cases and 20,000 seeded random
    /// patterns with commands built from them, both case modes.
    #[test]
    fn rule_parsing_and_wildcard_matching_follow_the_node_and_bun_corpus() {
        let corpus =
            include_str!("../../../tests/fixtures/oracles/shell-rule-matching-2.1.88/cases.jsonl");
        let mut mismatches = Vec::new();
        for line in corpus.lines() {
            let case: serde_json::Value = serde_json::from_str(line).expect("corpus line");
            let text = |key: &str| case[key].as_str().expect("corpus field");
            if case.get("rule").is_some() {
                let parsed = case["parsed"]["value"].as_str().expect("parsed value");
                let expected = match case["parsed"]["type"].as_str().expect("parsed type") {
                    "prefix" => ShellPermissionRule::Prefix {
                        prefix: parsed.to_string(),
                    },
                    "wildcard" => ShellPermissionRule::Wildcard {
                        pattern: parsed.to_string(),
                    },
                    _ => ShellPermissionRule::Exact {
                        command: parsed.to_string(),
                    },
                };
                if parse_permission_rule(text("rule")) != expected {
                    mismatches.push(format!("rule {line}"));
                }
            } else {
                let case_insensitive = case["caseInsensitive"].as_bool().expect("case flag");
                let matches = case["matches"].as_bool().expect("matches");
                if match_wildcard_pattern(text("pattern"), text("command"), case_insensitive)
                    != matches
                {
                    mismatches.push(format!("wildcard {line}"));
                }
            }
        }
        assert!(
            mismatches.is_empty(),
            "{} mismatches:\n{}",
            mismatches.len(),
            mismatches.join("\n")
        );
    }

    #[test]
    fn shell_rule_content_matching_blocks_compound_commands_for_shell_tools() {
        assert!(permission_rule_content_matches(
            "Bash",
            "cargo:*",
            "cargo test"
        ));
        assert!(!permission_rule_content_matches(
            "Bash",
            "cargo:*",
            "cargo test && rm -rf target"
        ));
        assert!(permission_rule_content_matches(
            "Read",
            "src/*.rs",
            "src/main.rs"
        ));
    }

    #[test]
    fn suggestions_match_official_local_settings_allow_updates() {
        assert_eq!(
            suggestion_for_exact_command("Bash", "git status"),
            vec![crate::types::permissions::PermissionUpdate::AddRules {
                destination: crate::types::permissions::PermissionUpdateDestination::LocalSettings,
                behavior: crate::types::permissions::PermissionBehavior::Allow,
                rules: vec![crate::types::permissions::PermissionRuleValue::new(
                    "Bash",
                    Some("git status".to_string())
                )],
            }]
        );
        assert_eq!(
            suggestion_for_prefix("Bash", "git"),
            vec![crate::types::permissions::PermissionUpdate::AddRules {
                destination: crate::types::permissions::PermissionUpdateDestination::LocalSettings,
                behavior: crate::types::permissions::PermissionBehavior::Allow,
                rules: vec![crate::types::permissions::PermissionRuleValue::new(
                    "Bash",
                    Some("git:*".to_string())
                )],
            }]
        );
    }
}
