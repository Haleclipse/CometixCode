//! API provider helpers.
//! Maps to CC `utils/model/providers.ts`.

use crate::utils::process_env::JsTruthy;

/// Maps to CC `utils/model/providers.ts` `APIProvider`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApiProvider {
    FirstParty,
    Bedrock,
    Vertex,
    Foundry,
}

impl ApiProvider {
    /// CC's `APIProvider` is the string union itself; this is the value
    /// `getAPIProvider()` returns.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FirstParty => "firstParty",
            Self::Bedrock => "bedrock",
            Self::Vertex => "vertex",
            Self::Foundry => "foundry",
        }
    }
}

/// Maps to CC `utils/model/providers.ts` `getAPIProvider()`.
pub fn get_api_provider() -> ApiProvider {
    let env = crate::utils::process_env::snapshot();
    if crate::utils::env_utils::is_env_truthy(env.var("CLAUDE_CODE_USE_BEDROCK")) {
        ApiProvider::Bedrock
    } else if crate::utils::env_utils::is_env_truthy(env.var("CLAUDE_CODE_USE_VERTEX")) {
        ApiProvider::Vertex
    } else if crate::utils::env_utils::is_env_truthy(env.var("CLAUDE_CODE_USE_FOUNDRY")) {
        ApiProvider::Foundry
    } else {
        ApiProvider::FirstParty
    }
}

/// Maps to CC `utils/model/providers.ts` `getAPIProviderForStatsig()`.
pub fn get_api_provider_for_statsig() -> &'static str {
    get_api_provider().as_str()
}

/// Pure audience/value form of CC `utils/model/providers.ts#isFirstPartyAnthropicBaseUrl`.
pub fn is_first_party_anthropic_base_url_for_audience(
    base_url: Option<&str>,
    audience: crate::utils::build_profile::BuildAudience,
) -> bool {
    // CC `if (!baseUrl) return true`.
    let Some(base_url) = base_url.truthy() else {
        return true;
    };
    let allowed_hosts: &[&str] = if crate::utils::build_profile::audience_has_internal_capability(
        audience,
        crate::utils::build_profile::InternalCapability::Models,
    ) {
        &["api.anthropic.com", "api-staging.anthropic.com"]
    } else {
        &["api.anthropic.com"]
    };

    // `new URL(baseUrl).host`: the WHATWG host, with a non-default port and
    // without a default one (`https://h:443` is `h`); a throw is false.
    ada_url::Url::parse(base_url, None).is_ok_and(|url| allowed_hosts.contains(&url.host()))
}

/// Maps to CC `utils/model/providers.ts#isFirstPartyAnthropicBaseUrl`.
pub fn is_first_party_anthropic_base_url() -> bool {
    let base_url = crate::utils::process_env::var("ANTHROPIC_BASE_URL");
    is_first_party_anthropic_base_url_for_audience(
        base_url.as_deref(),
        crate::utils::build_profile::build_audience(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::TEST_ENV_LOCK;

    #[test]
    fn get_api_provider_matches_official_env_precedence() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("CLAUDE_CODE_USE_BEDROCK");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_VERTEX");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_FOUNDRY");
        assert_eq!(get_api_provider(), ApiProvider::FirstParty);

        crate::utils::process_env::set("CLAUDE_CODE_USE_FOUNDRY", "1");
        assert_eq!(get_api_provider(), ApiProvider::Foundry);

        crate::utils::process_env::set("CLAUDE_CODE_USE_VERTEX", "1");
        assert_eq!(get_api_provider(), ApiProvider::Vertex);

        crate::utils::process_env::set("CLAUDE_CODE_USE_BEDROCK", "1");
        assert_eq!(get_api_provider(), ApiProvider::Bedrock);

        crate::utils::process_env::remove("CLAUDE_CODE_USE_BEDROCK");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_VERTEX");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_FOUNDRY");
    }

    #[test]
    fn first_party_base_url_matches_official_host_allowlist() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("ANTHROPIC_BASE_URL");
        assert!(is_first_party_anthropic_base_url());

        crate::utils::process_env::set("ANTHROPIC_BASE_URL", "https://api.anthropic.com/v1");
        assert!(is_first_party_anthropic_base_url());
        // `new URL(...).host` drops a default port and keeps any other.
        crate::utils::process_env::set("ANTHROPIC_BASE_URL", "https://api.anthropic.com:443");
        assert!(is_first_party_anthropic_base_url());
        crate::utils::process_env::set("ANTHROPIC_BASE_URL", "https://api.anthropic.com:8443");
        assert!(!is_first_party_anthropic_base_url());
        crate::utils::process_env::set("ANTHROPIC_BASE_URL", "HTTPS://API.Anthropic.COM/v1");
        assert!(is_first_party_anthropic_base_url());
        // `!baseUrl`: an empty value is unset.
        crate::utils::process_env::set("ANTHROPIC_BASE_URL", "");
        assert!(is_first_party_anthropic_base_url());

        crate::utils::process_env::set("ANTHROPIC_BASE_URL", "https://api-staging.anthropic.com");
        assert!(is_first_party_anthropic_base_url_for_audience(
            Some("https://api-staging.anthropic.com"),
            crate::utils::build_profile::BuildAudience::AnthropicInternal,
        ));
        assert!(!is_first_party_anthropic_base_url_for_audience(
            Some("https://api-staging.anthropic.com"),
            crate::utils::build_profile::BuildAudience::External,
        ));

        crate::utils::process_env::set("ANTHROPIC_BASE_URL", "api.anthropic.com");
        assert!(!is_first_party_anthropic_base_url());
        crate::utils::process_env::set("ANTHROPIC_BASE_URL", "not a url");
        assert!(!is_first_party_anthropic_base_url());

        crate::utils::process_env::remove("ANTHROPIC_BASE_URL");
    }

    #[test]
    fn first_party_base_url_follows_cc_on_the_j6b_corpus() {
        // Node 24 values: `tests/fixtures/oracles/generators/j6b_url_sites_oracle.mjs`,
        // `[external, USER_TYPE=ant]`.
        for line in
            include_str!("../../../tests/fixtures/oracles/j6b-url-sites-2.1.88/cases.jsonl").lines()
        {
            let case: serde_json::Value = serde_json::from_str(line).unwrap();
            let url = case["u"].as_str().unwrap();
            for (audience, expected) in [
                crate::utils::build_profile::BuildAudience::External,
                crate::utils::build_profile::BuildAudience::AnthropicInternal,
            ]
            .into_iter()
            .zip(case["fp"].as_array().unwrap())
            {
                assert_eq!(
                    is_first_party_anthropic_base_url_for_audience(Some(url), audience),
                    expected.as_bool().unwrap(),
                    "{audience:?} {line}"
                );
            }
        }
    }
}
