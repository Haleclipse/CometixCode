//! HTTP utility constants and helpers.
//! Maps to: CC `utils/http.ts`.
//!
//! The user agents and `getAuthHeaders`. `withOAuth401Retry` (`:115-136`)
//! waits for its first caller (bootstrap, Grove, metrics opt-out, all
//! unported), which also needs an HTTP error that carries its status.

use crate::utils::process_env::JsTruthy;

fn env_non_empty(key: &str) -> Option<String> {
    crate::utils::process_env::var(key).truthy()
}

/// Maps to: CC `utils/http.ts#getUserAgent`.
pub fn get_user_agent() -> String {
    let agent_sdk_version = env_non_empty("CLAUDE_AGENT_SDK_VERSION")
        .map(|value| format!(", agent-sdk/{value}"))
        .unwrap_or_default();
    let client_app = env_non_empty("CLAUDE_AGENT_SDK_CLIENT_APP")
        .map(|value| format!(", client-app/{value}"))
        .unwrap_or_default();
    // `http.ts:32-33`: the turn's tag; an empty one adds nothing.
    let workload = crate::utils::workload_context::get_workload()
        .filter(|value| !value.is_empty())
        .map(|value| format!(", workload/{value}"))
        .unwrap_or_default();
    let user_type = crate::utils::build_profile::build_audience().as_str();
    let entrypoint = crate::utils::process_env::var("CLAUDE_CODE_ENTRYPOINT")
        .unwrap_or_else(|| "cli".to_string());
    format!(
        "claude-cli/{} ({user_type}, {entrypoint}{agent_sdk_version}{client_app}{workload})",
        crate::constants::product::USER_AGENT_VERSION
    )
}

/// Maps to: CC `utils/http.ts#getMCPUserAgent`.
pub fn get_mcp_user_agent() -> String {
    let mut parts = Vec::new();
    if let Some(entrypoint) = env_non_empty("CLAUDE_CODE_ENTRYPOINT") {
        parts.push(entrypoint);
    }
    if let Some(version) = env_non_empty("CLAUDE_AGENT_SDK_VERSION") {
        parts.push(format!("agent-sdk/{version}"));
    }
    if let Some(client_app) = env_non_empty("CLAUDE_AGENT_SDK_CLIENT_APP") {
        parts.push(format!("client-app/{client_app}"));
    }
    let suffix = if parts.is_empty() {
        String::new()
    } else {
        format!(" ({})", parts.join(", "))
    };
    format!(
        "claude-code/{}{}",
        crate::constants::product::VERSION,
        suffix
    )
}

/// Maps to: CC `utils/http.ts#getWebFetchUserAgent`.
pub fn get_web_fetch_user_agent() -> String {
    format!(
        "Claude-User ({}; +https://support.anthropic.com/)",
        crate::utils::user_agent::get_claude_code_user_agent()
    )
}

/// Maps to: CC `utils/http.ts:60-63` `AuthHeaders`: the headers, or the
/// reason there are none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AuthHeaders {
    pub headers: Vec<(String, String)>,
    pub error: Option<String>,
}

/// Maps to: CC `utils/http.ts:65-99` `getAuthHeaders`: the OAuth bearer token
/// with the OAuth beta header for a Claude.ai subscriber, else the API key.
pub fn get_auth_headers() -> AuthHeaders {
    if crate::utils::auth::is_claude_ai_subscriber() {
        let Some(access_token) = crate::utils::auth::get_claude_ai_oauth_tokens()
            .map(|tokens| tokens.access_token)
            .filter(|access_token| !access_token.is_empty())
        else {
            return AuthHeaders {
                headers: Vec::new(),
                error: Some("No OAuth token available".to_string()),
            };
        };
        return AuthHeaders {
            headers: vec![
                (
                    "Authorization".to_string(),
                    format!("Bearer {access_token}"),
                ),
                (
                    "anthropic-beta".to_string(),
                    crate::constants::oauth::OAUTH_BETA_HEADER.to_string(),
                ),
            ],
            error: None,
        };
    }
    // TODO: this will fail if the API key is being set to an LLM Gateway key
    // should we try to query keychain / credentials for a valid Anthropic key?
    let Some(api_key) =
        crate::utils::auth::get_anthropic_api_key().filter(|api_key| !api_key.is_empty())
    else {
        return AuthHeaders {
            headers: Vec::new(),
            error: Some("No API key available".to_string()),
        };
    };
    AuthHeaders {
        headers: vec![("x-api-key".to_string(), api_key)],
        error: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    #[test]
    fn user_agent_matches_official_http_shape() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _guard = [
            EnvVarGuard::set("CLAUDE_CODE_ENTRYPOINT", "cli"),
            EnvVarGuard::set("CLAUDE_AGENT_SDK_VERSION", "1.2.3"),
            EnvVarGuard::set("CLAUDE_AGENT_SDK_CLIENT_APP", "my-app/1.0"),
        ];
        assert_eq!(
            get_user_agent(),
            format!(
                "claude-cli/{} ({}, cli, agent-sdk/1.2.3, client-app/my-app/1.0)",
                crate::constants::product::USER_AGENT_VERSION,
                crate::utils::build_profile::build_audience().as_str()
            )
        );
    }

    /// CC `http.ts:27-34`: inside a tagged turn the agent ends with
    /// `workload/<tag>`; an empty tag, or none, adds nothing.
    #[test]
    fn user_agent_carries_the_turns_workload_like_official() {
        use crate::utils::workload_context::WORKLOAD_STORAGE;
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _guard = [
            EnvVarGuard::set("CLAUDE_CODE_ENTRYPOINT", "sdk-cli"),
            EnvVarGuard::unset("CLAUDE_AGENT_SDK_VERSION"),
            EnvVarGuard::unset("CLAUDE_AGENT_SDK_CLIENT_APP"),
        ];
        let base = format!(
            "claude-cli/{} ({}, sdk-cli",
            crate::constants::product::USER_AGENT_VERSION,
            crate::utils::build_profile::build_audience().as_str()
        );
        assert_eq!(
            WORKLOAD_STORAGE.sync_scope(Some("cron".to_string()), get_user_agent),
            format!("{base}, workload/cron)")
        );
        assert_eq!(
            WORKLOAD_STORAGE.sync_scope(Some(String::new()), get_user_agent),
            format!("{base})")
        );
        assert_eq!(get_user_agent(), format!("{base})"));
    }

    #[test]
    fn mcp_user_agent_matches_official_optional_suffixes() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _guard = [
            EnvVarGuard::set("CLAUDE_CODE_ENTRYPOINT", "sdk"),
            EnvVarGuard::set("CLAUDE_AGENT_SDK_VERSION", "1.2.3"),
            EnvVarGuard::unset("CLAUDE_AGENT_SDK_CLIENT_APP"),
        ];
        assert_eq!(
            get_mcp_user_agent(),
            format!(
                "claude-code/{} (sdk, agent-sdk/1.2.3)",
                crate::constants::product::VERSION
            )
        );
    }

    #[test]
    fn web_fetch_user_agent_uses_public_claude_user_identity() {
        assert_eq!(
            get_web_fetch_user_agent(),
            format!(
                "Claude-User (claude-code/{}; +https://support.anthropic.com/)",
                crate::constants::product::VERSION
            )
        );
    }

    /// CC `getAuthHeaders` (`http.ts:69-99`): a Claude.ai subscriber's bearer
    /// token with the OAuth beta header; otherwise the API key; otherwise the
    /// reason there is none.
    #[test]
    fn auth_headers_match_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root =
            std::env::temp_dir().join(format!("cometix-auth-headers-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _api_key = EnvVarGuard::unset("ANTHROPIC_API_KEY");
        let _token = EnvVarGuard::unset("CLAUDE_CODE_OAUTH_TOKEN");
        assert_eq!(
            get_auth_headers(),
            AuthHeaders {
                headers: Vec::new(),
                error: Some("No API key available".to_string()),
            }
        );

        // An approved API key, as an interactive session needs it.
        let api_key = "sk-ant-api03-auth-headers-test-key";
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        crate::utils::config::save_global_config(|config| {
            config.custom_api_key_responses = Some(crate::utils::config::CustomApiKeyResponses {
                approved: Some(vec![
                    crate::utils::auth_portable::normalize_api_key_for_config(api_key),
                ]),
                rejected: Some(Vec::new()),
            });
        })
        .unwrap();
        {
            let _api_key = EnvVarGuard::set("ANTHROPIC_API_KEY", api_key);
            assert_eq!(
                get_auth_headers(),
                AuthHeaders {
                    headers: vec![("x-api-key".to_string(), api_key.to_string())],
                    error: None,
                }
            );
        }

        let _token = EnvVarGuard::set("CLAUDE_CODE_OAUTH_TOKEN", "env-token");
        assert_eq!(
            get_auth_headers(),
            AuthHeaders {
                headers: vec![
                    ("Authorization".to_string(), "Bearer env-token".to_string()),
                    ("anthropic-beta".to_string(), "oauth-2025-04-20".to_string()),
                ],
                error: None,
            }
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
