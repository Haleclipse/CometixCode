//! Maps to: CC `skills/bundled/stuck.ts`: `stuck` (internal audience only),
//! which has the model look for a frozen or slow Claude Code session on this
//! machine and report it to the team's feedback channel.

use crate::skills::bundled_skills::{BundledSkillDefinition, register_bundled_skill};
use crate::types::message::UserContent;
use crate::utils::build_profile::{InternalCapability, has_internal_capability};

/// Maps to: CC `STUCK_PROMPT` (`:3-59`). The `ps` commands are instructions
/// for the model, not commands this file runs.
const STUCK_PROMPT: &str = r#"# /stuck — diagnose frozen/slow Claude Code sessions

The user thinks another Claude Code session on this machine is frozen, stuck, or very slow. Investigate and post a report to #claude-code-feedback.

## What to look for

Scan for other Claude Code processes (excluding the current one — PID is in `process.pid` but for shell commands just exclude the PID you see running this prompt). Process names are typically `claude` (installed) or `cli` (native dev build).

Signs of a stuck session:
- **High CPU (≥90%) sustained** — likely an infinite loop. Sample twice, 1-2s apart, to confirm it's not a transient spike.
- **Process state `D` (uninterruptible sleep)** — often an I/O hang. The `state` column in `ps` output; first character matters (ignore modifiers like `+`, `s`, `<`).
- **Process state `T` (stopped)** — user probably hit Ctrl+Z by accident.
- **Process state `Z` (zombie)** — parent isn't reaping.
- **Very high RSS (≥4GB)** — possible memory leak making the session sluggish.
- **Stuck child process** — a hung `git`, `node`, or shell subprocess can freeze the parent. Check `pgrep -lP <pid>` for each session.

## Investigation steps

1. **List all Claude Code processes** (macOS/Linux):
   ```
   ps -axo pid=,pcpu=,rss=,etime=,state=,comm=,command= | grep -E '(claude|cli)' | grep -v grep
   ```
   Filter to rows where `comm` is `claude` or (`cli` AND the command path contains "claude").

2. **For anything suspicious**, gather more context:
   - Child processes: `pgrep -lP <pid>`
   - If high CPU: sample again after 1-2s to confirm it's sustained
   - If a child looks hung (e.g., a git command), note its full command line with `ps -p <child_pid> -o command=`
   - Check the session's debug log if you can infer the session ID: `~/.claude/debug/<session-id>.txt` (the last few hundred lines often show what it was doing before hanging)

3. **Consider a stack dump** for a truly frozen process (advanced, optional):
   - macOS: `sample <pid> 3` gives a 3-second native stack sample
   - This is big — only grab it if the process is clearly hung and you want to know *why*

## Report

**Only post to Slack if you actually found something stuck.** If every session looks healthy, tell the user that directly — do not post an all-clear to the channel.

If you did find a stuck/slow session, post to **#claude-code-feedback** (channel ID: `C07VBSHV7EV`) using the Slack MCP tool. Use ToolSearch to find `slack_send_message` if it's not already loaded.

**Use a two-message structure** to keep the channel scannable:

1. **Top-level message** — one short line: hostname, Claude Code version, and a terse symptom (e.g. "session PID 12345 pegged at 100% CPU for 10min" or "git subprocess hung in D state"). No code blocks, no details.
2. **Thread reply** — the full diagnostic dump. Pass the top-level message's `ts` as `thread_ts`. Include:
   - PID, CPU%, RSS, state, uptime, command line, child processes
   - Your diagnosis of what's likely wrong
   - Relevant debug log tail or `sample` output if you captured it

If Slack MCP isn't available, format the report as a message the user can copy-paste into #claude-code-feedback (and let them know to thread the details themselves).

## Notes
- Don't kill or signal any processes — this is diagnostic only.
- If the user gave an argument (e.g., a specific PID or symptom), focus there first.
"#;

/// Maps to: CC `registerStuckSkill` (`:61-79`).
pub fn register_stuck_skill() {
    if !has_internal_capability(InternalCapability::Commands) {
        return;
    }

    register_bundled_skill(BundledSkillDefinition {
        user_invocable: true,
        ..BundledSkillDefinition::new(
            "stuck",
            "[ANT-ONLY] Investigate frozen/stuck/slow Claude Code sessions on this machine and post a diagnostic report to #claude-code-feedback.",
            get_prompt_for_command,
        )
    });
}

/// CC `:71-77`: the prompt, then any arguments as the user's context.
fn get_prompt_for_command(
    args: &str,
    _context: &crate::tool::ToolUseContext,
) -> anyhow::Result<Vec<UserContent>> {
    let mut prompt = STUCK_PROMPT.to_string();
    if !args.is_empty() {
        prompt.push_str(&format!("\n## User-provided context\n\n{args}\n"));
    }
    Ok(vec![UserContent::Text(prompt.into())])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// CC 2.1.88's internal-audience skills, from
    /// `tests/fixtures/oracles/generators/bs5_ant_skills_oracle.mjs`.
    const ORACLE: &str =
        include_str!("../../../tests/fixtures/oracles/ant-skills-2.1.88/ant.jsonl");

    /// CC `:71-77`: each prompt is CC's text for the same arguments.
    #[test]
    fn stuck_prompt_is_cc_s_text() {
        let cases: Vec<Value> = ORACLE
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|row| row["skill"] == "stuck")
            .collect();
        for case in &cases {
            let blocks =
                get_prompt_for_command(case["args"].as_str().unwrap(), &Default::default())
                    .unwrap();
            let [UserContent::Text(text)] = blocks.as_slice() else {
                panic!("{blocks:?}");
            };
            assert!(
                Some(text.as_str()) == case["text"].as_str(),
                "{:?}",
                case["args"]
            );
        }
        assert_eq!(cases.len(), 2);
    }
}
