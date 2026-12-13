//! Maps to: CC `utils/billing.ts`.

use std::sync::Mutex;

/// Maps to: CC `utils/billing.ts:10-44` `hasConsoleBillingAccess`: whether
/// the signed-in Console user may see costs — not when cost warnings are
/// off, not for Claude.ai subscribers, not when logged out, and otherwise
/// only for admin or billing roles at the organization or workspace level.
pub fn has_console_billing_access() -> bool {
    // Check if cost reporting is disabled via environment variable.
    if crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("DISABLE_COST_WARNINGS").as_deref(),
    ) {
        return false;
    }

    // This might be wrong if user is signed into Max but also using an API
    // key, but we already show a warning on launch in that case.
    if crate::utils::auth::is_claude_ai_subscriber() {
        return false;
    }

    // If user has no authentication at all (logged out), don't show costs.
    let auth_source = crate::utils::auth::get_auth_token_source();
    let has_api_key = crate::utils::auth::get_anthropic_api_key().is_some();
    if !auth_source.has_token && !has_api_key {
        return false;
    }

    let config = crate::utils::config::load_global_config();
    let account = config.oauth_account.as_ref();
    // Hide cost for grandfathered users who have not re-authed since roles
    // were added (`!orgRole || !workspaceRole`).
    let (Some(org_role), Some(workspace_role)) = (
        account
            .and_then(|account| account.organization_role.as_deref())
            .filter(|role| !role.is_empty()),
        account
            .and_then(|account| account.workspace_role.as_deref())
            .filter(|role| !role.is_empty()),
    ) else {
        return false;
    };

    matches!(org_role, "admin" | "billing")
        || matches!(workspace_role, "workspace_admin" | "workspace_billing")
}

/// Maps to: CC `utils/billing.ts:46-47` `mockBillingAccessOverride`, set by
/// `/mock-limits` (`services/mockRateLimits.ts`).
static MOCK_BILLING_ACCESS_OVERRIDE: Mutex<Option<bool>> = Mutex::new(None);

/// Maps to: CC `utils/billing.ts:49-51` `setMockBillingAccessOverride`.
pub fn set_mock_billing_access_override(value: Option<bool>) {
    *MOCK_BILLING_ACCESS_OVERRIDE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = value;
}

/// Maps to: CC `utils/billing.ts:53-78` `hasClaudeAiBillingAccess`: the
/// `/mock-limits` override first; otherwise only a Claude.ai subscriber, with
/// Max and Pro always and Team/Enterprise for admin, billing or owner roles.
pub fn has_claude_ai_billing_access() -> bool {
    // Check for mock billing access first (for /mock-limits testing).
    if let Some(value) = *MOCK_BILLING_ACCESS_OVERRIDE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        return value;
    }

    if !crate::utils::auth::is_claude_ai_subscriber() {
        return false;
    }

    // Consumer plans (Max/Pro) - individual users always have billing access.
    if matches!(
        crate::utils::auth::get_subscription_type().as_deref(),
        Some("max" | "pro")
    ) {
        return true;
    }

    // Team/Enterprise - check for admin or billing roles.
    let config = crate::utils::config::load_global_config();
    config
        .oauth_account
        .as_ref()
        .and_then(|account| account.organization_role.as_deref())
        .is_some_and(|role| matches!(role, "admin" | "billing" | "owner" | "primary_owner"))
}
