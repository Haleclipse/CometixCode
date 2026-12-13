//! Skill improvement post-sampling helpers.
//! Maps to: CC `utils/hooks/skillImprovement.ts`.
//!
//! This module ports the pure decision/prompt/parsing portions of the official
//! skill-improvement hook. The production side-channel LLM registration/apply
//! path remains gated until Skill runtime and safe API hook orchestration are
//! fully wired; no hook is registered and no network call is made by this file.

use crate::constants::query_source::QuerySource;
use crate::types::message::{AssistantContent, Message, UserContent};
use crate::utils::messages::extract_tag;
use serde::{Deserialize, Serialize};

/// Maps to: CC `TURN_BATCH_SIZE`.
pub const TURN_BATCH_SIZE: usize = 5;

/// Maps to: CC `SkillUpdate`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillUpdate {
    pub section: String,
    pub change: String,
    pub reason: String,
}

/// Minimal invoked-skill projection used by the helper.
/// Maps to entries returned by CC `getInvokedSkillsForAgent(null)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvokedSkillInfo {
    pub skill_name: String,
    pub skill_path: String,
    pub content: String,
}

/// Stateful gate used by CC `createSkillImprovementHook()`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SkillImprovementState {
    last_analyzed_count: usize,
    last_analyzed_index: usize,
}

impl SkillImprovementState {
    /// Maps to the `shouldRun(context)` closure inside
    /// CC `createSkillImprovementHook()`.
    pub fn should_run(
        &mut self,
        query_source: Option<&QuerySource>,
        messages: &[Message],
        project_skill: Option<&InvokedSkillInfo>,
    ) -> bool {
        if query_source.map(QuerySource::as_api_source) != Some("repl_main_thread") {
            return false;
        }
        if project_skill.is_none() {
            return false;
        }
        let user_count = messages
            .iter()
            .filter(|message| matches!(message, Message::User(_)))
            .count();
        if user_count.saturating_sub(self.last_analyzed_count) < TURN_BATCH_SIZE {
            return false;
        }
        self.last_analyzed_count = user_count;
        true
    }

    /// Maps to `const newMessages = context.messages.slice(lastAnalyzedIndex)`
    /// and index update inside CC `buildMessages(context)`.
    pub fn take_new_messages<'a>(&mut self, messages: &'a [Message]) -> &'a [Message] {
        let start = self.last_analyzed_index.min(messages.len());
        self.last_analyzed_index = messages.len();
        &messages[start..]
    }
}

/// Maps to: CC local `formatRecentMessages(messages)`.
pub fn format_recent_messages(messages: &[Message]) -> String {
    messages
        .iter()
        .filter_map(|message| match message {
            Message::User(user) => Some(("User", user_text_content(&user.content))),
            Message::Assistant(assistant) => {
                Some(("Assistant", assistant_text_content(&assistant.content)))
            }
            _ => None,
        })
        .map(|(role, content)| {
            let truncated = content.chars().take(500).collect::<String>();
            format!("{role}: {truncated}")
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn user_text_content(content: &[UserContent]) -> String {
    content
        .iter()
        .filter_map(|block| match block {
            UserContent::Text(text) | UserContent::MetaText(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn assistant_text_content(content: &[AssistantContent]) -> String {
    content
        .iter()
        .filter_map(|block| match block {
            AssistantContent::Text(text) => Some(text.as_str()),
            AssistantContent::Advisor { content, .. } => content.text(),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Maps to: CC local `findProjectSkill()` path predicate.
pub fn find_project_skill(skills: &[InvokedSkillInfo]) -> Option<InvokedSkillInfo> {
    skills
        .iter()
        .find(|skill| skill.skill_path.starts_with("projectSettings:"))
        .cloned()
}

/// Maps to the user message built by CC `buildMessages(context)`.
pub fn build_skill_improvement_prompt(
    project_skill: &InvokedSkillInfo,
    recent_messages: &[Message],
) -> String {
    format!(
        "You are analyzing a conversation where a user is executing a skill (a repeatable process).\n\
Your job: identify if the user's recent messages contain preferences, requests, or corrections that should be permanently added to the skill definition for future runs.\n\n\
<skill_definition>\n{}\n</skill_definition>\n\n\
<recent_messages>\n{}\n</recent_messages>\n\n\
Look for:\n\
- Requests to add, change, or remove steps: \"can you also ask me X\", \"please do Y too\", \"don't do Z\"\n\
- Preferences about how steps should work: \"ask me about energy levels\", \"note the time\", \"use a casual tone\"\n\
- Corrections: \"no, do X instead\", \"always use Y\", \"make sure to...\"\n\n\
Ignore:\n\
- Routine conversation that doesn't generalize (one-time answers, chitchat)\n\
- Things the skill already does\n\n\
Output a JSON array inside <updates> tags. Each item: {{\"section\": \"which step/section to modify or 'new step'\", \"change\": \"what to add/modify\", \"reason\": \"which user message prompted this\"}}.\n\
Output <updates>[]</updates> if no updates are needed.",
        project_skill.content,
        format_recent_messages(recent_messages)
    )
}

/// Maps to: CC `parseResponse(content)` for skill improvement detection.
pub fn parse_skill_updates_response(content: &str) -> Vec<SkillUpdate> {
    let Some(updates) = extract_tag(content, "updates") else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<SkillUpdate>>(&updates).unwrap_or_default()
}

/// Maps to: CC `applySkillImprovement(...)` file path construction.
pub fn skill_improvement_file_path(cwd: &std::path::Path, skill_name: &str) -> std::path::PathBuf {
    cwd.join(".claude")
        .join("skills")
        .join(skill_name)
        .join("SKILL.md")
}

/// Maps to the user message used by CC `applySkillImprovement(...)`.
pub fn build_apply_skill_improvement_prompt(
    current_content: &str,
    updates: &[SkillUpdate],
) -> String {
    let update_list = updates
        .iter()
        .map(|update| format!("- {}: {}", update.section, update.change))
        .collect::<Vec<_>>()
        .join("\n");

    format!(
        "You are editing a skill definition file. Apply the following improvements to the skill.\n\n\
<current_skill_file>\n{current_content}\n</current_skill_file>\n\n\
<improvements>\n{update_list}\n</improvements>\n\n\
Rules:\n\
- Integrate the improvements naturally into the existing structure\n\
- Preserve frontmatter (--- block) exactly as-is\n\
- Preserve the overall format and style\n\
- Do not remove existing content unless an improvement explicitly replaces it\n\
- Output the complete updated file inside <updated_file> tags"
    )
}

/// Safe file-write helper for the apply phase after a caller supplies an
/// already-generated updated file. This does not perform the side-channel LLM
/// query from CC `applySkillImprovement(...)`; that network path is deferred to
/// the Skill runtime/API-hook integration slice.
pub fn apply_skill_improvement_updated_file(
    cwd: &std::path::Path,
    skill_name: &str,
    response_text: &str,
) -> std::io::Result<Option<std::path::PathBuf>> {
    if skill_name.is_empty() {
        return Ok(None);
    }
    let Some(updated_content) = extract_tag(response_text, "updated_file") else {
        return Ok(None);
    };
    let path = skill_improvement_file_path(cwd, skill_name);
    std::fs::write(&path, updated_content)?;
    Ok(Some(path))
}
