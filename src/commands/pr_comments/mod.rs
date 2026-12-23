//! Maps to: CC `commands/pr_comments/index.ts`.

use crate::types::message::UserContent;

/// Maps to: CC `getPromptWhileMarketplaceIsPrivate` (`index.ts:9-49`).
fn prompt_while_marketplace_is_private(args: &str) -> String {
    let additional = if args.is_empty() {
        String::new()
    } else {
        format!("Additional user input: {args}")
    };
    format!(
        r#"You are an AI assistant integrated into a git-based version control system. Your task is to fetch and display comments from a GitHub pull request.

Follow these steps:

1. Use `gh pr view --json number,headRepository` to get the PR number and repository info
2. Use `gh api /repos/{{owner}}/{{repo}}/issues/{{number}}/comments` to get PR-level comments
3. Use `gh api /repos/{{owner}}/{{repo}}/pulls/{{number}}/comments` to get review comments. Pay particular attention to the following fields: `body`, `diff_hunk`, `path`, `line`, etc. If the comment references some code, consider fetching it using eg `gh api /repos/{{owner}}/{{repo}}/contents/{{path}}?ref={{branch}} | jq .content -r | base64 -d`
4. Parse and format all comments in a readable way
5. Return ONLY the formatted comments, with no additional text

Format the comments as:

## Comments

[For each comment thread:]
- @author file.ts#line:
  ```diff
  [diff_hunk from the API response]
  ```
  > quoted comment text

  [any replies indented]

If there are no comments, return "No comments found."

Remember:
1. Only show the actual comments, no explanatory text
2. Include both PR-level and code review comments
3. Preserve the threading/nesting of comment replies
4. Show the file and line number context for code review comments
5. Use jq to parse the JSON responses from the GitHub API

{additional}
"#
    )
}

fn get_prompt_for_command(
    _command: &crate::commands::Command,
    args: &str,
    _context: &crate::tool::ToolUseContext,
) -> anyhow::Result<Vec<UserContent>> {
    Ok(
        crate::commands::create_moved_to_plugin_command::get_prompt_for_command(
            "pr-comments",
            "pr-comments",
            || prompt_while_marketplace_is_private(args),
        ),
    )
}

/// Maps to: CC `commands/pr_comments/index.ts:3-8` default descriptor.
pub fn command() -> crate::commands::Command {
    crate::commands::Command::prompt("pr-comments", "Get comments from a GitHub pull request")
        .prompt_metadata("fetching PR comments", 0)
        .prompt_executable(get_prompt_for_command)
}
