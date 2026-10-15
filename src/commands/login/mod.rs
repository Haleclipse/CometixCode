//! Maps to CC `commands/login/index.ts` and `commands/login/login.tsx`.
//!
//! The command remains a local JSX boundary. The OAuth transport is deliberately
//! behind the product's existing `OAUTH_CREDENTIAL_SIDE_EFFECTS_ENABLED` gate;
//! this module owns the command descriptor and the source-shaped login panel.

pub mod login;

/// Maps to CC `commands/login/index.ts`.
///
/// The description is a plain field evaluated when the descriptor is built
/// (`index.ts:9-11`), not a `get description()` getter like `/model`'s: CC
/// builds it once inside the memoized `COMMANDS()` (`commands.ts:258`, `:337`).
pub fn command() -> crate::commands::Command {
    let description = if crate::utils::auth::has_anthropic_api_key_auth() {
        "Switch Anthropic accounts"
    } else {
        "Sign in with your Anthropic account"
    };
    crate::commands::Command::local_ui("login", description)
        .executable(crate::commands::login::login::dispatch)
}

#[cfg(test)]
mod tests {
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    #[test]
    fn descriptor_is_local_ui_with_description_fixed_at_construction() {
        let _env = TEST_ENV_LOCK.lock().unwrap();
        // Under CI the API key source is the environment alone
        // (`auth.ts:265-296`), so the key decides the description; the OAuth
        // token keeps the keyless case valid there.
        let _ci = EnvVarGuard::set("CI", "1");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _oauth = EnvVarGuard::set("CLAUDE_CODE_OAUTH_TOKEN", "test-oauth-token");

        let _key = EnvVarGuard::unset("ANTHROPIC_API_KEY");
        let signed_out = super::command();
        assert_eq!(signed_out.name, "login");
        assert_eq!(signed_out.kind, crate::commands::CommandKind::LocalUi);
        assert!(signed_out.call.is_some());
        assert!(signed_out.description_resolver.is_none());
        assert_eq!(
            signed_out.description,
            "Sign in with your Anthropic account"
        );

        let _key = EnvVarGuard::set("ANTHROPIC_API_KEY", "sk-ant-test");
        assert_eq!(super::command().description, "Switch Anthropic accounts");
        // Fixed when built: the earlier descriptor does not follow the key.
        assert_eq!(
            signed_out.description,
            "Sign in with your Anthropic account"
        );
    }
}
