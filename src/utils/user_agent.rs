//! User-Agent string helpers.
//! Maps to: CC `utils/userAgent.ts`.

/// Maps to: CC `utils/userAgent.ts#getClaudeCodeUserAgent`.
pub fn get_claude_code_user_agent() -> String {
    format!("claude-code/{}", crate::constants::product::VERSION)
}
