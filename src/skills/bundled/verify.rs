//! Maps to: CC `skills/bundled/verify.ts`: `verify` (internal audience
//! only), which has the model check a change by running the app. Its body
//! and description come from `verify/SKILL.md`; its two example files are
//! extracted beside it on first use.

use std::sync::LazyLock;

use super::verify_content::{SKILL_FILES, SKILL_MD};
use crate::skills::bundled_skills::{BundledSkillDefinition, register_bundled_skill};
use crate::types::message::UserContent;
use crate::utils::build_profile::{InternalCapability, has_internal_capability};
use crate::utils::string_utils::JsTrim as _;

/// CC `:5`: `parseFrontmatter(SKILL_MD)`, once, at module load.
static PARSED: LazyLock<crate::utils::frontmatter_parser::ParsedMarkdown> =
    LazyLock::new(|| crate::utils::frontmatter_parser::parse_frontmatter(SKILL_MD));

/// Maps to: CC `DESCRIPTION` (`:7-10`): the frontmatter's description when
/// it is a string.
static DESCRIPTION: LazyLock<&'static str> = LazyLock::new(|| {
    PARSED
        .frontmatter
        .get("description")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("Verify a code change does what it should by running the app.")
});

/// Maps to: CC `registerVerifySkill` (`:12-30`).
pub fn register_verify_skill() {
    if !has_internal_capability(InternalCapability::Commands) {
        return;
    }

    register_bundled_skill(BundledSkillDefinition {
        user_invocable: true,
        files: SKILL_FILES,
        ..BundledSkillDefinition::new("verify", *DESCRIPTION, get_prompt_for_command)
    });
}

/// CC `:22-28`: the body without its leading white space, then the
/// arguments as the user's request.
fn get_prompt_for_command(
    args: &str,
    _context: &crate::tool::ToolUseContext,
) -> anyhow::Result<Vec<UserContent>> {
    let mut parts = vec![PARSED.content.js_trim_start().to_string()];
    if !args.is_empty() {
        parts.push(format!("## User Request\n\n{args}"));
    }
    Ok(vec![UserContent::Text(parts.join("\n\n").into())])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::build_profile::BuildAudience;
    use crate::utils::test_env::AudienceOverrideGuard;
    use serde_json::Value;

    /// CC 2.1.88's internal-audience skills, from
    /// `tests/fixtures/oracles/generators/bs5_ant_skills_oracle.mjs`.
    const ORACLE: &str =
        include_str!("../../../tests/fixtures/oracles/ant-skills-2.1.88/ant.jsonl");
    const BASE_DIRECTORY: &str = "Base directory for this skill: <VERIFY_DIR>\n\n";

    fn cases() -> Vec<Value> {
        ORACLE
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|row| row["skill"] == "verify")
            .collect()
    }

    fn text(blocks: &[UserContent]) -> &str {
        match blocks {
            [UserContent::Text(text)] => text,
            other => panic!("{other:?}"),
        }
    }

    /// CC `:5-10`, `:22-28`: the body after SKILL.md's frontmatter, its
    /// leading white space trimmed, then the arguments as the user's request
    /// — CC's text after the registry's base-directory line.
    #[test]
    fn verify_prompt_is_cc_s_text() {
        let cases = cases();
        for case in &cases {
            let expected = case["text"].as_str().unwrap();
            let expected = expected
                .strip_prefix(BASE_DIRECTORY)
                .expect("the base directory");
            let blocks =
                get_prompt_for_command(case["args"].as_str().unwrap(), &Default::default())
                    .unwrap();
            assert!(text(&blocks) == expected, "{:?}", case["args"]);
        }
        assert_eq!(cases.len(), 2);
    }

    /// CC `:12-30` through `registerBundledSkill`: for the internal audience
    /// the skill registers, extracts its two example files on first use —
    /// the bytes CC extracts — and heads its prompt with their directory.
    #[test]
    fn verify_extracts_its_examples_and_names_their_directory() {
        let _audience = AudienceOverrideGuard::set(BuildAudience::AnthropicInternal);
        let _guard = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        register_verify_skill();
        let skills = crate::skills::bundled_skills::get_bundled_skills();
        let command = crate::commands::find_command("verify", &skills).expect("verify");
        let dir = crate::skills::bundled_skills::get_bundled_skill_extract_dir("verify");
        for case in &cases() {
            let blocks = (command.get_prompt_for_command.expect("a prompt command"))(
                command,
                case["args"].as_str().unwrap(),
                &Default::default(),
            )
            .unwrap();
            let expected = case["text"]
                .as_str()
                .unwrap()
                .replace("<VERIFY_DIR>", &dir.display().to_string());
            assert!(text(&blocks) == expected, "{:?}", case["args"]);
        }
        let extracted = ORACLE
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .find_map(|row| row.get("verify_files").cloned())
            .expect("CC's extracted files");
        let extracted = extracted.as_object().unwrap();
        assert_eq!(extracted.len(), SKILL_FILES.len());
        for (path, content) in extracted {
            assert_eq!(
                Some(std::fs::read_to_string(dir.join(path)).unwrap().as_str()),
                content.as_str(),
                "{path}"
            );
        }
    }
}
