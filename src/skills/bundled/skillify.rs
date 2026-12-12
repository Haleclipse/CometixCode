//! Maps to: CC `skills/bundled/skillify.ts`: `skillify` (internal audience
//! only), which turns the session's repeatable process into a skill: its
//! prompt carries the session memory summary and the user's messages since
//! the last compaction, then interviews the user and writes a SKILL.md.

use crate::skills::bundled_skills::{BundledSkillDefinition, register_bundled_skill};
use crate::types::message::{Message, UserContent};
use crate::utils::build_profile::{InternalCapability, has_internal_capability};
use crate::utils::string_utils::JsTrim as _;

/// Maps to: CC `extractUserMessages` (`:6-20`): each user message's text —
/// its text blocks joined by newlines (string content is one text block
/// here) — kept when not blank after a JS trim.
fn extract_user_messages(messages: &[Message]) -> Vec<String> {
    messages
        .iter()
        .filter_map(|message| match message {
            Message::User(user) => Some(
                user.content
                    .iter()
                    .filter_map(|block| match block {
                        UserContent::Text(text) | UserContent::MetaText(text) => {
                            Some(text.as_str())
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            _ => None,
        })
        .filter(|text| !text.js_trim().is_empty())
        .collect()
}

/// Maps to: CC `SKILLIFY_PROMPT` (`:22-156`).
const SKILLIFY_PROMPT: &str = r#"# Skillify {{userDescriptionBlock}}

You are capturing this session's repeatable process as a reusable skill.

## Your Session Context

Here is the session memory summary:
<session_memory>
{{sessionMemory}}
</session_memory>

Here are the user's messages during this session. Pay attention to how they steered the process, to help capture their detailed preferences in the skill:
<user_messages>
{{userMessages}}
</user_messages>

## Your Task

### Step 1: Analyze the Session

Before asking any questions, analyze the session to identify:
- What repeatable process was performed
- What the inputs/parameters were
- The distinct steps (in order)
- The success artifacts/criteria (e.g. not just "writing code," but "an open PR with CI fully passing") for each step
- Where the user corrected or steered you
- What tools and permissions were needed
- What agents were used
- What the goals and success artifacts were

### Step 2: Interview the User

You will use the AskUserQuestion to understand what the user wants to automate. Important notes:
- Use AskUserQuestion for ALL questions! Never ask questions via plain text.
- For each round, iterate as much as needed until the user is happy.
- The user always has a freeform "Other" option to type edits or feedback -- do NOT add your own "Needs tweaking" or "I'll provide edits" option. Just offer the substantive choices.

**Round 1: High level confirmation**
- Suggest a name and description for the skill based on your analysis. Ask the user to confirm or rename.
- Suggest high-level goal(s) and specific success criteria for the skill.

**Round 2: More details**
- Present the high-level steps you identified as a numbered list. Tell the user you will dig into the detail in the next round.
- If you think the skill will require arguments, suggest arguments based on what you observed. Make sure you understand what someone would need to provide.
- If it's not clear, ask if this skill should run inline (in the current conversation) or forked (as a sub-agent with its own context). Forked is better for self-contained tasks that don't need mid-process user input; inline is better when the user wants to steer mid-process.
- Ask where the skill should be saved. Suggest a default based on context (repo-specific workflows → repo, cross-repo personal workflows → user). Options:
  - **This repo** (`.claude/skills/<name>/SKILL.md`) — for workflows specific to this project
  - **Personal** (`~/.claude/skills/<name>/SKILL.md`) — follows you across all repos

**Round 3: Breaking down each step**
For each major step, if it's not glaringly obvious, ask:
- What does this step produce that later steps need? (data, artifacts, IDs)
- What proves that this step succeeded, and that we can move on?
- Should the user be asked to confirm before proceeding? (especially for irreversible actions like merging, sending messages, or destructive operations)
- Are any steps independent and could run in parallel? (e.g., posting to Slack and monitoring CI at the same time)
- How should the skill be executed? (e.g. always use a Task agent to conduct code review, or invoke an agent team for a set of concurrent steps)
- What are the hard constraints or hard preferences? Things that must or must not happen?

You may do multiple rounds of AskUserQuestion here, one round per step, especially if there are more than 3 steps or many clarification questions. Iterate as much as needed.

IMPORTANT: Pay special attention to places where the user corrected you during the session, to help inform your design.

**Round 4: Final questions**
- Confirm when this skill should be invoked, and suggest/confirm trigger phrases too. (e.g. For a cherrypick workflow you could say: Use when the user wants to cherry-pick a PR to a release branch. Examples: 'cherry-pick to release', 'CP this PR', 'hotfix.')
- You can also ask for any other gotchas or things to watch out for, if it's still unclear.

Stop interviewing once you have enough information. IMPORTANT: Don't over-ask for simple processes!

### Step 3: Write the SKILL.md

Create the skill directory and file at the location the user chose in Round 2.

Use this format:

```markdown
---
name: {{skill-name}}
description: {{one-line description}}
allowed-tools:
  {{list of tool permission patterns observed during session}}
when_to_use: {{detailed description of when Claude should automatically invoke this skill, including trigger phrases and example user messages}}
argument-hint: "{{hint showing argument placeholders}}"
arguments:
  {{list of argument names}}
context: {{inline or fork -- omit for inline}}
---

# {{Skill Title}}
Description of skill

## Inputs
- `$arg_name`: Description of this input

## Goal
Clearly stated goal for this workflow. Best if you have clearly defined artifacts or criteria for completion.

## Steps

### 1. Step Name
What to do in this step. Be specific and actionable. Include commands when appropriate.

**Success criteria**: ALWAYS include this! This shows that the step is done and we can move on. Can be a list.

IMPORTANT: see the next section below for the per-step annotations you can optionally include for each step.

...
```

**Per-step annotations**:
- **Success criteria** is REQUIRED on every step. This helps the model understand what the user expects from their workflow, and when it should have the confidence to move on.
- **Execution**: `Direct` (default), `Task agent` (straightforward subagents), `Teammate` (agent with true parallelism and inter-agent communication), or `[human]` (user does it). Only needs specifying if not Direct.
- **Artifacts**: Data this step produces that later steps need (e.g., PR number, commit SHA). Only include if later steps depend on it.
- **Human checkpoint**: When to pause and ask the user before proceeding. Include for irreversible actions (merging, sending messages), error judgment (merge conflicts), or output review.
- **Rules**: Hard rules for the workflow. User corrections during the reference session can be especially useful here.

**Step structure tips:**
- Steps that can run concurrently use sub-numbers: 3a, 3b
- Steps requiring the user to act get `[human]` in the title
- Keep simple skills simple -- a 2-step skill doesn't need annotations on every step

**Frontmatter rules:**
- `allowed-tools`: Minimum permissions needed (use patterns like `Bash(gh:*)` not `Bash`)
- `context`: Only set `context: fork` for self-contained skills that don't need mid-process user input.
- `when_to_use` is CRITICAL -- tells the model when to auto-invoke. Start with "Use when..." and include trigger phrases. Example: "Use when the user wants to cherry-pick a PR to a release branch. Examples: 'cherry-pick to release', 'CP this PR', 'hotfix'."
- `arguments` and `argument-hint`: Only include if the skill takes parameters. Use `$name` in the body for substitution.

### Step 4: Confirm and Save

Before writing the file, output the complete SKILL.md content as a yaml code block in your response so the user can review it with proper syntax highlighting. Then ask for confirmation using AskUserQuestion with a simple question like "Does this SKILL.md look good to save?" — do NOT use the body field, keep the question concise.

After writing, tell the user:
- Where the skill was saved
- How to invoke it: `/{{skill-name}} [arguments]`
- That they can edit the SKILL.md directly to refine it
"#;

/// Maps to: CC `registerSkillifySkill` (`:158-197`).
pub fn register_skillify_skill() {
    if !has_internal_capability(InternalCapability::Commands) {
        return;
    }

    register_bundled_skill(BundledSkillDefinition {
        allowed_tools: &[
            "Read",
            "Write",
            "Edit",
            "Glob",
            "Grep",
            "AskUserQuestion",
            "Bash(mkdir:*)",
        ],
        user_invocable: true,
        disable_model_invocation: true,
        argument_hint: Some("[description of the process you want to capture]"),
        ..BundledSkillDefinition::new(
            "skillify",
            "Capture this session's repeatable process into a skill. Call at end of the process you want to capture with an optional description.",
            get_prompt_for_command,
        )
    });
}

/// CC `:179-195`: the template's three placeholders filled in turn, each
/// by `String.prototype.replace` — its first occurrence in the text so far,
/// the value's `$&`, `` $` ``, `$'` and `$$` patterns expanded
/// ([`js_replace`](crate::utils::string_utils::js_replace)).
fn get_prompt_for_command(
    args: &str,
    context: &crate::tool::ToolUseContext,
) -> anyhow::Result<Vec<UserContent>> {
    use crate::utils::string_utils::js_replace;

    let session_memory =
        crate::services::session_memory::session_memory_utils::get_session_memory_content()?
            .unwrap_or_else(|| "No session memory available.".to_string());
    let user_messages = extract_user_messages(
        &crate::utils::messages::get_messages_after_compact_boundary(&context.messages),
    );

    let user_description_block = if args.is_empty() {
        String::new()
    } else {
        format!("The user described this process as: \"{args}\"")
    };

    let prompt = js_replace(SKILLIFY_PROMPT, "{{sessionMemory}}", &session_memory);
    let prompt = js_replace(
        &prompt,
        "{{userMessages}}",
        &user_messages.join("\n\n---\n\n"),
    );
    let prompt = js_replace(&prompt, "{{userDescriptionBlock}}", &user_description_block);

    Ok(vec![UserContent::Text(prompt.into())])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{TEST_ENV_LOCK, TempProjectDir};
    use serde_json::Value;

    /// CC 2.1.88's internal-audience skills, from
    /// `tests/fixtures/oracles/generators/bs5_ant_skills_oracle.mjs`.
    const ORACLE: &str =
        include_str!("../../../tests/fixtures/oracles/ant-skills-2.1.88/ant.jsonl");

    /// A message spec of the oracle, built with this port's constructors as
    /// the generator builds it with CC's.
    fn message(spec: &Value) -> Message {
        use crate::utils::messages::{
            create_assistant_message, create_user_message, create_user_message_with_meta,
        };
        let text = |key: &str| spec[key].as_str().unwrap().to_string();
        if spec.get("user").is_some() {
            Message::User(create_user_message(text("user")))
        } else if spec.get("user_meta").is_some() {
            Message::User(create_user_message_with_meta(text("user_meta"), true))
        } else if let Some(blocks) = spec.get("user_blocks").and_then(Value::as_array) {
            let mut user = create_user_message(String::new());
            user.content = blocks
                .iter()
                .map(|block| UserContent::Text(block.as_str().unwrap().to_string().into()))
                .collect();
            Message::User(user)
        } else if spec.get("user_image").is_some() {
            let mut user = create_user_message(String::new());
            user.content = vec![UserContent::Image {
                media_type: "image/png".to_string(),
                data: "iVBORw0KGgo=".to_string(),
            }];
            Message::User(user)
        } else if spec.get("user_tool_result").is_some() {
            let mut user = create_user_message(String::new());
            user.content = vec![UserContent::ToolResult(crate::types::message::ToolResult {
                tool_use_id: crate::types::ids::ToolUseId("toolu_1".to_string()),
                content: text("user_tool_result"),
                is_error: false,
                content_blocks: Vec::new(),
                tool_use_result: None,
            })];
            Message::User(user)
        } else if spec.get("assistant").is_some() {
            Message::Assistant(create_assistant_message(text("assistant")))
        } else if spec.get("compact_boundary").is_some() {
            Message::System(crate::types::message::SystemMessage::compact_boundary(None))
        } else {
            panic!("unknown message {spec}")
        }
    }

    /// CC `:179-195`: each case's prompt is CC's text — the session memory
    /// (or CC's stand-in when there is no file, an empty file being empty),
    /// the user's messages since the last compaction, the description; each
    /// filled with `String.prototype.replace`, so a value's `$` patterns
    /// expand and a later placeholder can be met inside an earlier value.
    /// An unreachable memory (a file in place of its directory, no read
    /// permission) is no memory; one unreadable for another reason (a
    /// directory in its place) fails the prompt, as CC's rejects.
    #[cfg(unix)]
    #[test]
    fn skillify_prompt_is_cc_s_text() {
        use std::os::unix::fs::PermissionsExt as _;
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _project = TempProjectDir::with_files(&[]);
        let memory_path = crate::utils::permissions::filesystem::get_session_memory_path();
        let memory_dir = memory_path.parent().unwrap().to_path_buf();
        // Root reads a mode-000 file.
        let unreadable_applies = unsafe { libc::geteuid() } != 0;
        let cases: Vec<Value> = ORACLE
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|row| row["skill"] == "skillify")
            .collect();
        let mut run = 0;
        for case in &cases {
            let name = case["case"].as_str().unwrap();
            let memory = &case["memory"];
            if memory.get("unreadable").is_some() && !unreadable_applies {
                continue;
            }
            run += 1;
            let _ = std::fs::remove_dir_all(&memory_dir);
            let _ = std::fs::remove_file(&memory_dir);
            if let Some(content) = memory.as_str() {
                std::fs::create_dir_all(&memory_dir).unwrap();
                std::fs::write(&memory_path, content).unwrap();
            } else if memory["dir"] == true {
                std::fs::create_dir_all(&memory_path).unwrap();
            } else if memory["under_file"] == true {
                std::fs::create_dir_all(memory_dir.parent().unwrap()).unwrap();
                std::fs::write(&memory_dir, "").unwrap();
            } else if let Some(content) = memory["unreadable"].as_str() {
                std::fs::create_dir_all(&memory_dir).unwrap();
                std::fs::write(&memory_path, content).unwrap();
                std::fs::set_permissions(&memory_path, std::fs::Permissions::from_mode(0o000))
                    .unwrap();
            }
            let context = crate::tool::ToolUseContext::default().with_messages(
                case["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(message)
                    .collect(),
            );
            let result = get_prompt_for_command(case["args"].as_str().unwrap(), &context);
            if memory.get("unreadable").is_some() {
                std::fs::set_permissions(&memory_path, std::fs::Permissions::from_mode(0o600))
                    .unwrap();
            }
            if case["rejects"] == true {
                assert!(result.is_err(), "{name}");
                continue;
            }
            let blocks = result.unwrap();
            let [UserContent::Text(text)] = blocks.as_slice() else {
                panic!("{name}: {blocks:?}");
            };
            assert!(Some(text.as_str()) == case["text"].as_str(), "{name}");
        }
        assert_eq!(cases.len(), 7);
        assert_eq!(run, if unreadable_applies { 7 } else { 6 });
    }
}
