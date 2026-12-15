pub const NAME: &str = "CometixCode";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Official Claude Code version reported in HTTP User-Agent.
/// Intentionally pinned (not `CARGO_PKG_VERSION`) so API-facing identity
/// stays `claude-cli/2.1.241`, independent of the Cometix crate version.
pub const USER_AGENT_VERSION: &str = "2.1.241";
pub const DESCRIPTION: &str = "Terminal-based AI coding assistant";
/// Maps to: CC `constants/product.ts#PRODUCT_URL`.
pub const PRODUCT_URL: &str = "https://code.cometix.dev";

// Maps to: CC `constants/product.ts:3-6`, Claude Code Remote session URLs.
pub const CLAUDE_AI_BASE_URL: &str = "https://claude.ai";
pub const CLAUDE_AI_STAGING_BASE_URL: &str = "https://claude-ai.staging.ant.dev";
pub const CLAUDE_AI_LOCAL_BASE_URL: &str = "http://localhost:4000";

/// Maps to: CC `constants/product.ts` `isRemoteSessionStaging`.
pub fn is_remote_session_staging(session_id: Option<&str>, ingress_url: Option<&str>) -> bool {
    session_id
        .map(|session_id| session_id.contains("_staging_"))
        .unwrap_or(false)
        || ingress_url
            .map(|ingress_url| ingress_url.contains("staging"))
            .unwrap_or(false)
}

/// Maps to: CC `constants/product.ts` `isRemoteSessionLocal`.
pub fn is_remote_session_local(session_id: Option<&str>, ingress_url: Option<&str>) -> bool {
    session_id
        .map(|session_id| session_id.contains("_local_"))
        .unwrap_or(false)
        || ingress_url
            .map(|ingress_url| ingress_url.contains("localhost"))
            .unwrap_or(false)
}

/// Maps to: CC `constants/product.ts` `getClaudeAiBaseUrl`.
pub fn get_claude_ai_base_url(session_id: Option<&str>, ingress_url: Option<&str>) -> &'static str {
    if is_remote_session_local(session_id, ingress_url) {
        CLAUDE_AI_LOCAL_BASE_URL
    } else if is_remote_session_staging(session_id, ingress_url) {
        CLAUDE_AI_STAGING_BASE_URL
    } else {
        CLAUDE_AI_BASE_URL
    }
}

/// Maps to: CC `constants/product.ts` `getRemoteSessionUrl`, which reaches
/// `bridge/sessionIdCompat.ts` `toCompatSessionId` the same way.
pub fn get_remote_session_url(session_id: &str, ingress_url: Option<&str>) -> String {
    let compat_id = crate::bridge::bridge_status_util::to_compat_session_id(session_id);
    let base_url = get_claude_ai_base_url(Some(&compat_id), ingress_url);
    format!("{base_url}/code/{compat_id}")
}
