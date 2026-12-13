//! OAuth constants and environment-selected endpoints.
//! Maps to: CC `constants/oauth.ts`.

/// Maps to: CC `OauthConfig`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OauthConfig {
    pub base_api_url: String,
    pub console_authorize_url: String,
    pub claude_ai_authorize_url: String,
    pub claude_ai_origin: String,
    pub token_url: String,
    pub api_key_url: String,
    pub roles_url: String,
    pub console_success_url: String,
    pub claude_ai_success_url: String,
    pub manual_redirect_url: String,
    pub client_id: String,
    pub oauth_file_suffix: String,
    pub mcp_proxy_url: String,
    pub mcp_proxy_path: String,
}

/// Maps to: CC `constants/oauth.ts:33` `CLAUDE_AI_INFERENCE_SCOPE`.
pub const CLAUDE_AI_INFERENCE_SCOPE: &str = "user:inference";
/// Maps to: CC `constants/oauth.ts:34` `CLAUDE_AI_PROFILE_SCOPE`.
pub const CLAUDE_AI_PROFILE_SCOPE: &str = "user:profile";
/// Maps to: CC `constants/oauth.ts:45-52` `CLAUDE_AI_OAUTH_SCOPES`.
pub const CLAUDE_AI_OAUTH_SCOPES: [&str; 5] = [
    CLAUDE_AI_PROFILE_SCOPE,
    CLAUDE_AI_INFERENCE_SCOPE,
    "user:sessions:claude_code",
    "user:mcp_servers",
    "user:file_upload",
];
/// Maps to: CC `constants/oauth.ts:35` `CONSOLE_SCOPE`.
const CONSOLE_SCOPE: &str = "org:create_api_key";
/// Maps to: CC `constants/oauth.ts:39-42` `CONSOLE_OAUTH_SCOPES`.
pub const CONSOLE_OAUTH_SCOPES: [&str; 2] = [CONSOLE_SCOPE, CLAUDE_AI_PROFILE_SCOPE];
/// Maps to: CC `constants/oauth.ts:56-58` `ALL_OAUTH_SCOPES`: the console
/// scopes then the Claude.ai ones, each once, in `Set` insertion order.
pub const ALL_OAUTH_SCOPES: [&str; 6] = [
    CONSOLE_SCOPE,
    CLAUDE_AI_PROFILE_SCOPE,
    CLAUDE_AI_INFERENCE_SCOPE,
    "user:sessions:claude_code",
    "user:mcp_servers",
    "user:file_upload",
];
/// Maps to: CC `constants/oauth.ts:36` `OAUTH_BETA_HEADER`.
pub const OAUTH_BETA_HEADER: &str = "oauth-2025-04-20";
/// Maps to: CC `constants/oauth.ts:113-114` `MCP_CLIENT_METADATA_URL`.
pub const MCP_CLIENT_METADATA_URL: &str = "https://claude.ai/oauth/claude-code-client-metadata";

/// No CC counterpart. This is the sole user-authorized L2 product switch for
/// OAuth network, process/listener, credential-storage, revocation, and
/// credential-cache side effects. It is intentionally compile-time only in
/// every build that ships, and open: the OAuth flows run as CC's do, and
/// `false` closes every outlet again with the typed refusal. Outlets read it
/// through [`oauth_credential_side_effects_enabled`].
pub const OAUTH_CREDENTIAL_SIDE_EFFECTS_ENABLED: bool = true;

/// The L2 switch at an outlet: [`OAUTH_CREDENTIAL_SIDE_EFFECTS_ENABLED`],
/// compile-time in every build that ships. A test build may set it for its
/// own process ([`set_oauth_credential_side_effects_for_test`]) to drive an
/// outlet against local mocks; the setting is the whole process's, which
/// nextest's process per test keeps to that one test. A test that has not
/// set it reads the constant only inside the justfile recipes' fence
/// (`recipe_fence_holds`); outside it (`cargo test`, a bare `cargo nextest
/// run`) every outlet is closed, so one the test did not mean to reach
/// cannot leave the host.
pub fn oauth_credential_side_effects_enabled() -> bool {
    #[cfg(test)]
    match OAUTH_CREDENTIAL_SIDE_EFFECTS_FOR_TEST.load(std::sync::atomic::Ordering::SeqCst) {
        1 => return false,
        2 => return true,
        _ if !recipe_fence_holds() => return false,
        _ => {}
    }
    OAUTH_CREDENTIAL_SIDE_EFFECTS_ENABLED
}

/// The justfile recipes' fence around a test process: nextest's process per
/// test, every proxy variable at the refusing `127.0.0.1:9`, and a config
/// home of the run's own.
#[cfg(test)]
fn recipe_fence_holds() -> bool {
    recipe_fence_failure().is_none()
}

/// What of [`recipe_fence_holds`] is missing, if anything.
#[cfg(test)]
fn recipe_fence_failure() -> Option<String> {
    let var = |key: &str| crate::utils::process_env::var(key);
    if var("NEXTEST_EXECUTION_MODE").as_deref() != Some("process-per-test") {
        return Some(
            "the OAuth switch is set for a whole process: run the tests through `just`".to_string(),
        );
    }
    for key in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
        if var(key).as_deref() != Some("http://127.0.0.1:9") {
            return Some(format!(
                "{key} is not the test network fence: run the tests through `just`"
            ));
        }
    }
    if !var("CLAUDE_CONFIG_DIR").is_some_and(|dir| !dir.is_empty()) {
        return Some(
            "no CLAUDE_CONFIG_DIR: an opened outlet would write to the host's config home"
                .to_string(),
        );
    }
    None
}

/// 0: the constant; 1: closed; 2: open.
#[cfg(test)]
static OAUTH_CREDENTIAL_SIDE_EFFECTS_FOR_TEST: std::sync::atomic::AtomicU8 =
    std::sync::atomic::AtomicU8::new(0);

/// Sets the L2 switch for the rest of this test's process — only where the
/// process is that test's alone and fenced as the justfile's recipes fence
/// it, or it panics before setting anything: under `cargo test` every test
/// shares the process, and a bare `cargo nextest run` has neither the network
/// fence nor a pinned config home, so an opened outlet could reach a real
/// endpoint or the host's `~/.claude`. A test that opens it keeps to
/// loopback mocks, a config home of its own, and the proxy variables as the
/// recipe set them.
///
/// Closing it during an unwind skips the check: a panic there aborts, closed
/// is the safe direction, and the one caller then is a dropped stand-in that
/// opened it, when the same check passed.
#[cfg(test)]
pub(crate) fn set_oauth_credential_side_effects_for_test(enabled: bool) {
    if !enabled && std::thread::panicking() {
        OAUTH_CREDENTIAL_SIDE_EFFECTS_FOR_TEST.store(1, std::sync::atomic::Ordering::SeqCst);
        return;
    }
    if let Some(failure) = recipe_fence_failure() {
        panic!("{failure}");
    }
    OAUTH_CREDENTIAL_SIDE_EFFECTS_FOR_TEST.store(
        if enabled { 2 } else { 1 },
        std::sync::atomic::Ordering::SeqCst,
    );
}

/// Stable message of an OAuth outlet the user-authorized gate has closed.
pub const OAUTH_CREDENTIAL_SIDE_EFFECTS_UNAVAILABLE_MESSAGE: &str =
    "OAuth credential side effects are unavailable in this product build";

/// Minimal typed L2 failure shared by source-owned OAuth outlet functions.
///
/// This type carries no policy; each canonical source function checks the one
/// switch immediately before its own final side effect.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OAuthCredentialSideEffectsUnavailable;

impl std::fmt::Display for OAuthCredentialSideEffectsUnavailable {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(OAUTH_CREDENTIAL_SIDE_EFFECTS_UNAVAILABLE_MESSAGE)
    }
}

impl std::error::Error for OAuthCredentialSideEffectsUnavailable {}

/// Cometix-specific deviation, no CC counterpart: a user-authorized product
/// switch choosing whose credential stores this build uses, compile-time only.
///
/// Off (the default), the port keeps its own secure stores, so it never reads
/// or changes Claude Code's keychain items or plaintext credentials file:
/// keychain services named `Cometix Code…` where CC's are `Claude Code…`
/// (`macOsKeychainHelpers.ts:29-41`), and `.cometix-credentials.json` where
/// CC's plaintext store is `.credentials.json` (`plainTextStorage.ts:10-14`).
/// On, it reads Claude Code's stores and changes none of them: every write and
/// delete returns [`ClaudeCodeCredentialStoresReadOnly`] before any effect,
/// and so does an OAuth token refresh, which rotates the refresh token on the
/// server. The account and credential fields of `~/.claude.json`
/// (`oauthAccount`, `primaryApiKey`) are not covered: as in CC, they follow
/// `CLAUDE_CONFIG_DIR`, which keeps them apart from Claude Code's when set.
pub const USE_CLAUDE_CODE_CREDENTIAL_STORES: bool = false;

/// Stable message for a write refused by [`USE_CLAUDE_CODE_CREDENTIAL_STORES`].
pub const CLAUDE_CODE_CREDENTIAL_STORES_READ_ONLY_MESSAGE: &str =
    "Claude Code's credential stores are read-only in this product build";

/// The typed failure of a credential write or delete refused because the build
/// reads Claude Code's stores ([`USE_CLAUDE_CODE_CREDENTIAL_STORES`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClaudeCodeCredentialStoresReadOnly;

impl std::fmt::Display for ClaudeCodeCredentialStoresReadOnly {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(CLAUDE_CODE_CREDENTIAL_STORES_READ_ONLY_MESSAGE)
    }
}

impl std::error::Error for ClaudeCodeCredentialStoresReadOnly {}

/// Refuses a credential write or delete when the build reads Claude Code's
/// stores; a store calls it before its first effect. The switch is an
/// argument so both values can be tested.
pub fn refuse_write_to_claude_code_credential_stores(
    use_claude_code_stores: bool,
) -> Result<(), ClaudeCodeCredentialStoresReadOnly> {
    if use_claude_code_stores {
        return Err(ClaudeCodeCredentialStoresReadOnly);
    }
    Ok(())
}

/// Maps to: CC `constants/oauth.ts:84-108` `PROD_OAUTH_CONFIG`.
static PROD_OAUTH_CONFIG: std::sync::LazyLock<OauthConfig> = std::sync::LazyLock::new(|| {
    OauthConfig {
        base_api_url: "https://api.anthropic.com".to_string(),
        console_authorize_url: "https://platform.claude.com/oauth/authorize".to_string(),
        claude_ai_authorize_url: "https://claude.com/cai/oauth/authorize".to_string(),
        claude_ai_origin: "https://claude.ai".to_string(),
        token_url: "https://platform.claude.com/v1/oauth/token".to_string(),
        api_key_url: "https://api.anthropic.com/api/oauth/claude_cli/create_api_key".to_string(),
        roles_url: "https://api.anthropic.com/api/oauth/claude_cli/roles".to_string(),
        console_success_url: "https://platform.claude.com/buy_credits?returnUrl=/oauth/code/success%3Fapp%3Dclaude-code".to_string(),
        claude_ai_success_url: "https://platform.claude.com/oauth/code/success?app=claude-code".to_string(),
        manual_redirect_url: "https://platform.claude.com/oauth/code/callback".to_string(),
        client_id: "9d1c250a-e61b-44d9-88ed-5944d1962f5e".to_string(),
        oauth_file_suffix: String::new(),
        mcp_proxy_url: "https://mcp-proxy.anthropic.com".to_string(),
        mcp_proxy_path: "/v1/mcp/{server_id}".to_string(),
}
});

/// Maps to: CC `constants/oauth.ts:118-150` `STAGING_OAUTH_CONFIG`.
static STAGING_OAUTH_CONFIG: std::sync::LazyLock<OauthConfig> = std::sync::LazyLock::new(|| {
    OauthConfig {
        base_api_url: "https://api-staging.anthropic.com".to_string(),
        console_authorize_url: "https://platform.staging.ant.dev/oauth/authorize".to_string(),
        claude_ai_authorize_url: "https://claude-ai.staging.ant.dev/oauth/authorize".to_string(),
        claude_ai_origin: "https://claude-ai.staging.ant.dev".to_string(),
        token_url: "https://platform.staging.ant.dev/v1/oauth/token".to_string(),
        api_key_url: "https://api-staging.anthropic.com/api/oauth/claude_cli/create_api_key".to_string(),
        roles_url: "https://api-staging.anthropic.com/api/oauth/claude_cli/roles".to_string(),
        console_success_url: "https://platform.staging.ant.dev/buy_credits?returnUrl=/oauth/code/success%3Fapp%3Dclaude-code".to_string(),
        claude_ai_success_url: "https://platform.staging.ant.dev/oauth/code/success?app=claude-code".to_string(),
        manual_redirect_url: "https://platform.staging.ant.dev/oauth/code/callback".to_string(),
        client_id: "22422756-60c9-4084-8eb7-27705fd5cf9a".to_string(),
        oauth_file_suffix: "-staging-oauth".to_string(),
        mcp_proxy_url: "https://mcp-proxy-staging.anthropic.com".to_string(),
        mcp_proxy_path: "/v1/mcp/{server_id}".to_string(),
}
});

/// Maps to: CC `constants/oauth.ts:156-177` `getLocalOauthConfig`.
fn get_local_oauth_config(get_env: &impl Fn(&str) -> Option<String>) -> OauthConfig {
    // `?.replace(/\/$/, '')`: one trailing slash.
    let strip = |value: String| value.strip_suffix('/').unwrap_or(&value).to_string();
    let api = get_env("CLAUDE_LOCAL_OAUTH_API_BASE")
        .map(strip)
        .unwrap_or_else(|| "http://localhost:8000".to_string());
    let apps = get_env("CLAUDE_LOCAL_OAUTH_APPS_BASE")
        .map(strip)
        .unwrap_or_else(|| "http://localhost:4000".to_string());
    let console_base = get_env("CLAUDE_LOCAL_OAUTH_CONSOLE_BASE")
        .map(strip)
        .unwrap_or_else(|| "http://localhost:3000".to_string());

    OauthConfig {
        base_api_url: api.clone(),
        console_authorize_url: format!("{console_base}/oauth/authorize"),
        claude_ai_authorize_url: format!("{apps}/oauth/authorize"),
        claude_ai_origin: apps,
        token_url: format!("{api}/v1/oauth/token"),
        api_key_url: format!("{api}/api/oauth/claude_cli/create_api_key"),
        roles_url: format!("{api}/api/oauth/claude_cli/roles"),
        console_success_url: format!(
            "{console_base}/buy_credits?returnUrl=/oauth/code/success%3Fapp%3Dclaude-code"
        ),
        claude_ai_success_url: format!("{console_base}/oauth/code/success?app=claude-code"),
        manual_redirect_url: format!("{console_base}/oauth/code/callback"),
        client_id: "22422756-60c9-4084-8eb7-27705fd5cf9a".to_string(),
        oauth_file_suffix: "-local-oauth".to_string(),
        mcp_proxy_url: "http://localhost:8205".to_string(),
        mcp_proxy_path: "/v1/toolbox/shttp/mcp/{server_id}".to_string(),
    }
}

/// Maps to: CC `constants/oauth.ts:179-184` `ALLOWED_OAUTH_BASE_URLS`.
const ALLOWED_OAUTH_BASE_URLS: [&str; 3] = [
    "https://beacon.claude-ai.staging.ant.dev",
    "https://claude.fedstart.com",
    "https://claude-staging.fedstart.com",
];

/// Maps to: CC `constants/oauth.ts:186-238` `getOauthConfig`.
/// L1 (`Compile-time distribution capability projection`): the explicit
/// `BuildAudience` is a test-only projection of CC distribution identity;
/// production enters through [`get_oauth_config`].
pub fn get_oauth_config_for_audience(
    get_env: impl Fn(&str) -> Option<String>,
    audience: crate::utils::build_profile::BuildAudience,
) -> anyhow::Result<OauthConfig> {
    #[cfg(test)]
    if let Some(config) = OAUTH_CONFIG_FOR_TEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
    {
        return Ok(config);
    }
    let mut config = if crate::utils::build_profile::audience_has_internal_capability(
        audience,
        crate::utils::build_profile::InternalCapability::Authentication,
    ) {
        if crate::utils::env_utils::is_env_truthy(get_env("USE_LOCAL_OAUTH").as_deref()) {
            get_local_oauth_config(&get_env)
        } else if crate::utils::env_utils::is_env_truthy(get_env("USE_STAGING_OAUTH").as_deref()) {
            STAGING_OAUTH_CONFIG.clone()
        } else {
            PROD_OAUTH_CONFIG.clone()
        }
    } else {
        PROD_OAUTH_CONFIG.clone()
    };

    use crate::utils::process_env::JsTruthy as _;
    if let Some(oauth_base_url) = get_env("CLAUDE_CODE_CUSTOM_OAUTH_URL").truthy() {
        // `oauthBaseUrl.replace(/\/$/, '')`: one trailing slash.
        let base = oauth_base_url
            .strip_suffix('/')
            .unwrap_or(&oauth_base_url)
            .to_string();
        if !ALLOWED_OAUTH_BASE_URLS.contains(&base.as_str()) {
            anyhow::bail!("CLAUDE_CODE_CUSTOM_OAUTH_URL is not an approved endpoint.");
        }
        config.base_api_url = base.clone();
        config.console_authorize_url = format!("{base}/oauth/authorize");
        config.claude_ai_authorize_url = format!("{base}/oauth/authorize");
        config.claude_ai_origin = base.clone();
        config.token_url = format!("{base}/v1/oauth/token");
        config.api_key_url = format!("{base}/api/oauth/claude_cli/create_api_key");
        config.roles_url = format!("{base}/api/oauth/claude_cli/roles");
        config.console_success_url = format!("{base}/oauth/code/success?app=claude-code");
        config.claude_ai_success_url = format!("{base}/oauth/code/success?app=claude-code");
        config.manual_redirect_url = format!("{base}/oauth/code/callback");
        config.oauth_file_suffix = "-custom-oauth".to_string();
    }

    if let Some(client_id) = get_env("CLAUDE_CODE_OAUTH_CLIENT_ID") {
        if !client_id.is_empty() {
            config.client_id = client_id;
        }
    }

    Ok(config)
}

/// The OAuth endpoints a test points at a loopback stand-in
/// (`test_env::FakeOAuthServer`), in both audiences — CC's own route there,
/// `USE_LOCAL_OAUTH`, is internal-only. Process-wide, as the gate's setting.
#[cfg(test)]
static OAUTH_CONFIG_FOR_TEST: std::sync::Mutex<Option<OauthConfig>> = std::sync::Mutex::new(None);

/// Sets the override, returning the one it replaces. It short-circuits the
/// whole of `getOauthConfig`, the custom-URL allowlist and the client-id
/// override included.
#[cfg(test)]
pub(crate) fn set_oauth_config_for_test(config: Option<OauthConfig>) -> Option<OauthConfig> {
    std::mem::replace(
        &mut *OAUTH_CONFIG_FOR_TEST
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        config,
    )
}

/// CC's local OAuth configuration (`USE_LOCAL_OAUTH`) with every base — and
/// the MCP proxy — at `base`. The file suffix is left empty, as
/// `file_suffix_for_oauth_config` reads it from the environment, not from
/// here.
#[cfg(test)]
pub(crate) fn local_oauth_config_for_test(base: &str) -> OauthConfig {
    OauthConfig {
        oauth_file_suffix: String::new(),
        mcp_proxy_url: base.to_string(),
        ..get_local_oauth_config(&|key: &str| {
            key.starts_with("CLAUDE_LOCAL_OAUTH_")
                .then(|| base.to_string())
        })
    }
}

/// Maps to: CC `constants/oauth.ts:186-238` `getOauthConfig`.
pub fn get_oauth_config() -> anyhow::Result<OauthConfig> {
    get_oauth_config_for_audience(
        |key| crate::utils::process_env::var(key),
        crate::utils::build_profile::build_audience(),
    )
}

/// Maps to: CC `constants/oauth.ts:18-29` `fileSuffixForOauthConfig`.
/// L1 (`Compile-time distribution capability projection`): the explicit
/// `BuildAudience` is a test-only projection; production enters through
/// [`file_suffix_for_oauth_config`].
pub fn file_suffix_for_oauth_config_for_audience(
    get_env: impl Fn(&str) -> Option<String>,
    audience: crate::utils::build_profile::BuildAudience,
) -> String {
    use crate::utils::process_env::JsTruthy as _;
    if get_env("CLAUDE_CODE_CUSTOM_OAUTH_URL").truthy().is_some() {
        return "-custom-oauth".to_string();
    }
    if crate::utils::build_profile::audience_has_internal_capability(
        audience,
        crate::utils::build_profile::InternalCapability::Authentication,
    ) {
        if crate::utils::env_utils::is_env_truthy(get_env("USE_LOCAL_OAUTH").as_deref()) {
            return "-local-oauth".to_string();
        }
        if crate::utils::env_utils::is_env_truthy(get_env("USE_STAGING_OAUTH").as_deref()) {
            return "-staging-oauth".to_string();
        }
    }
    String::new()
}

/// Maps to: CC `constants/oauth.ts:18-29` `fileSuffixForOauthConfig`.
pub fn file_suffix_for_oauth_config() -> String {
    file_suffix_for_oauth_config_for_audience(
        |key| crate::utils::process_env::var(key),
        crate::utils::build_profile::build_audience(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::build_profile::BuildAudience;
    use crate::utils::test_env::{AudienceOverrideGuard, audience_tests};
    use std::collections::HashMap;

    fn env(map: HashMap<&'static str, &'static str>) -> impl Fn(&str) -> Option<String> {
        move |key| map.get(key).map(|value| value.to_string())
    }

    /// The build keeps its own credential stores by default; reading Claude
    /// Code's refuses every write with the typed error.
    #[test]
    fn claude_code_credential_stores_are_unused_by_default_and_read_only_when_used() {
        assert!(!USE_CLAUDE_CODE_CREDENTIAL_STORES);
        assert_eq!(refuse_write_to_claude_code_credential_stores(false), Ok(()));
        let refused = refuse_write_to_claude_code_credential_stores(true).unwrap_err();
        let error = anyhow::Error::new(refused);
        assert_eq!(
            error.root_cause().to_string(),
            CLAUDE_CODE_CREDENTIAL_STORES_READ_ONLY_MESSAGE
        );
        assert!(
            error
                .downcast_ref::<ClaudeCodeCredentialStoresReadOnly>()
                .is_some()
        );
    }

    /// A process the justfile has not fenced — a proxy that is not the
    /// fence, no `process-per-test`, no config home — has every outlet
    /// closed, and the setting refuses it either way before it sets
    /// anything.
    #[test]
    fn outside_the_recipes_fence_the_switch_is_closed_and_not_set() {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (key, value) in [
            ("HTTPS_PROXY", Some("http://proxy.example:8080")),
            ("NEXTEST_EXECUTION_MODE", None),
            ("CLAUDE_CONFIG_DIR", None),
        ] {
            let _guard = match value {
                Some(value) => crate::utils::test_env::EnvVarGuard::set(key, value),
                None => crate::utils::test_env::EnvVarGuard::unset(key),
            };
            assert!(!oauth_credential_side_effects_enabled(), "{key}");
            for enabled in [true, false] {
                let attempt = std::panic::catch_unwind(|| {
                    set_oauth_credential_side_effects_for_test(enabled)
                });
                assert!(attempt.is_err(), "{key} {enabled}");
                assert_eq!(
                    OAUTH_CREDENTIAL_SIDE_EFFECTS_FOR_TEST
                        .load(std::sync::atomic::Ordering::SeqCst),
                    0,
                    "{key} {enabled}"
                );
            }
        }
        assert!(recipe_fence_holds());
    }

    /// The outlets' read is the constant until a test sets it for its own
    /// process, either way.
    #[test]
    fn the_switch_read_is_the_constant_unless_this_test_sets_it() {
        assert_eq!(
            oauth_credential_side_effects_enabled(),
            OAUTH_CREDENTIAL_SIDE_EFFECTS_ENABLED
        );
        set_oauth_credential_side_effects_for_test(false);
        assert!(!oauth_credential_side_effects_enabled());
        set_oauth_credential_side_effects_for_test(true);
        assert!(oauth_credential_side_effects_enabled());
    }

    /// The builds that ship have the OAuth outlets open; a closed one fails
    /// with the single typed refusal.
    #[test]
    fn oauth_side_effect_switch_is_single_typed_and_open() {
        assert!(OAUTH_CREDENTIAL_SIDE_EFFECTS_ENABLED);
        let error = anyhow::Error::new(OAuthCredentialSideEffectsUnavailable);
        assert_eq!(
            error.root_cause().to_string(),
            OAUTH_CREDENTIAL_SIDE_EFFECTS_UNAVAILABLE_MESSAGE
        );
        assert!(
            error
                .downcast_ref::<OAuthCredentialSideEffectsUnavailable>()
                .is_some()
        );
    }

    audience_tests!(#[test] fn oauth_config_defaults_to_prod_like_official);

    fn oauth_config_defaults_to_prod_like_official(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        let config = get_oauth_config_for_audience(
            env(HashMap::new()),
            crate::utils::build_profile::build_audience(),
        )
        .unwrap();
        assert_eq!(config.claude_ai_origin, "https://claude.ai");
        assert_eq!(config.oauth_file_suffix, "");
        assert_eq!(config.mcp_proxy_path, "/v1/mcp/{server_id}");
    }

    #[test]
    fn ant_staging_and_local_oauth_config_match_official_urls() {
        let config = get_oauth_config_for_audience(
            env(HashMap::from([("USE_STAGING_OAUTH", "1")])),
            crate::utils::build_profile::BuildAudience::AnthropicInternal,
        )
        .unwrap();
        assert_eq!(config.claude_ai_origin, "https://claude-ai.staging.ant.dev");
        assert_eq!(config.oauth_file_suffix, "-staging-oauth");

        let config = get_oauth_config_for_audience(
            env(HashMap::from([
                ("USE_LOCAL_OAUTH", "true"),
                ("CLAUDE_LOCAL_OAUTH_APPS_BASE", "http://apps.local/"),
                ("CLAUDE_LOCAL_OAUTH_API_BASE", "http://api.local/"),
                ("CLAUDE_LOCAL_OAUTH_CONSOLE_BASE", "http://console.local/"),
            ])),
            crate::utils::build_profile::BuildAudience::AnthropicInternal,
        )
        .unwrap();
        assert_eq!(config.claude_ai_origin, "http://apps.local");
        assert_eq!(config.token_url, "http://api.local/v1/oauth/token");
        assert_eq!(config.oauth_file_suffix, "-local-oauth");
    }

    audience_tests!(#[test] fn custom_oauth_url_is_allowlisted_like_official);

    fn custom_oauth_url_is_allowlisted_like_official(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        assert!(
            get_oauth_config_for_audience(
                env(HashMap::from([(
                    "CLAUDE_CODE_CUSTOM_OAUTH_URL",
                    "https://evil.example"
                )])),
                crate::utils::build_profile::build_audience(),
            )
            .is_err()
        );
        let config = get_oauth_config_for_audience(
            env(HashMap::from([
                (
                    "CLAUDE_CODE_CUSTOM_OAUTH_URL",
                    "https://claude.fedstart.com/",
                ),
                ("CLAUDE_CODE_OAUTH_CLIENT_ID", "client-override"),
            ])),
            crate::utils::build_profile::build_audience(),
        )
        .unwrap();
        assert_eq!(config.claude_ai_origin, "https://claude.fedstart.com");
        assert_eq!(config.client_id, "client-override");
        assert_eq!(config.oauth_file_suffix, "-custom-oauth");
        // `if (oauthBaseUrl)`: an empty value is no override.
        let config = get_oauth_config_for_audience(
            env(HashMap::from([("CLAUDE_CODE_CUSTOM_OAUTH_URL", "")])),
            crate::utils::build_profile::build_audience(),
        )
        .unwrap();
        assert_eq!(config.claude_ai_origin, PROD_OAUTH_CONFIG.claude_ai_origin);
        // `replace(/\/$/, '')` drops one slash, which leaves this unlisted.
        assert!(
            get_oauth_config_for_audience(
                env(HashMap::from([(
                    "CLAUDE_CODE_CUSTOM_OAUTH_URL",
                    "https://claude.fedstart.com//"
                )])),
                crate::utils::build_profile::build_audience(),
            )
            .is_err()
        );
    }

    audience_tests!(#[test] fn file_suffix_matches_official_selection_order);

    fn file_suffix_matches_official_selection_order(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        assert_eq!(
            file_suffix_for_oauth_config_for_audience(
                env(HashMap::new()),
                crate::utils::build_profile::build_audience(),
            ),
            ""
        );
        assert_eq!(
            file_suffix_for_oauth_config_for_audience(
                env(HashMap::from([("USE_LOCAL_OAUTH", "1")])),
                crate::utils::build_profile::BuildAudience::AnthropicInternal,
            ),
            "-local-oauth"
        );
        assert_eq!(
            file_suffix_for_oauth_config_for_audience(
                env(HashMap::from([(
                    "CLAUDE_CODE_CUSTOM_OAUTH_URL",
                    "https://claude.fedstart.com"
                )])),
                crate::utils::build_profile::build_audience(),
            ),
            "-custom-oauth"
        );
        assert_eq!(
            file_suffix_for_oauth_config_for_audience(
                env(HashMap::from([("CLAUDE_CODE_CUSTOM_OAUTH_URL", "")])),
                crate::utils::build_profile::build_audience(),
            ),
            ""
        );
    }
}
