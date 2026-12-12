//! Maps to: CC `services/api/firstTokenDate.ts` — the user's first Claude Code
//! token date, fetched after login and cached in the global config.

use serde_json::Value;

/// Maps to: CC `services/api/firstTokenDate.ts:12-60`
/// `fetchAndStoreClaudeCodeFirstTokenDate`:
/// - nothing to do once the config has `claudeCodeFirstTokenDate`, `null`
///   included (fetched, no date);
/// - without auth headers the reason is logged;
/// - otherwise `GET {BASE_API_URL}/api/organization/claude_code_first_token_date`
///   with them and the Claude Code user agent, 10 s; the response's
///   `first_token_date`, `null` for none, is stored unless it is not a date,
///   which is logged.
///
/// CC catches and logs every failure. Deviation: the two credential refusals
/// (the send is a closed outlet of the L2 OAuth gate, as every OAuth request
/// is) are returned, so a closed outlet never passes for a fetch that ran;
/// its one caller, `installOAuthTokens`, logs them as it does any failure.
pub async fn fetch_and_store_claude_code_first_token_date() -> anyhow::Result<()> {
    match fetch_and_store().await {
        Ok(()) => Ok(()),
        Err(error) if crate::utils::auth::is_credential_store_refusal(&error) => Err(error),
        Err(error) => {
            crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
            Ok(())
        }
    }
}

/// The `try` of `fetchAndStoreClaudeCodeFirstTokenDate` (`:13-56`). With the
/// gate closed nothing past the send runs; the response's handling is
/// `response_data` and `date_to_store`, tested on their own.
async fn fetch_and_store() -> anyhow::Result<()> {
    let config = crate::utils::config::load_global_config();

    if config.claude_code_first_token_date.is_some() {
        return Ok(());
    }

    let auth_headers = crate::utils::http::get_auth_headers();
    if let Some(error) = auth_headers.error {
        crate::utils::log::log_error(crate::utils::log::LogError::new(format!(
            "Failed to get auth headers: {error}"
        )));
        return Ok(());
    }

    let oauth_config = crate::constants::oauth::get_oauth_config()?;
    let url = format!(
        "{}/api/organization/claude_code_first_token_date",
        oauth_config.base_api_url
    );

    let client = crate::utils::proxy::create_axios_instance()?.build()?;
    let request = first_token_date_request(&client, &url, &auth_headers.headers)?;
    // Deviation (L2, user-authorized OAuth safety gate): the prepared request
    // is not sent.
    if !crate::constants::oauth::oauth_credential_side_effects_enabled() {
        return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
    }
    let response = client
        .execute(request)
        .await
        .map_err(|error| crate::services::oauth::client::axios_send_error(error, 10_000))?;
    if let Some(error) = crate::services::oauth::client::axios_status_error(response.status()) {
        return Err(error);
    }
    let data = response_data(response.text().await?);

    match date_to_store(&data) {
        Ok(first_token_date) => {
            crate::utils::config::save_global_config(|current| {
                current.claude_code_first_token_date = Some(first_token_date.clone());
            })?;
        }
        // Don't save invalid dates
        Err(message) => {
            crate::utils::log::log_error(crate::utils::log::LogError::new(message));
        }
    }
    Ok(())
}

/// `response.data`: the body parsed as JSON, or the text itself when it is
/// not JSON, as axios hands it back.
fn response_data(text: String) -> Value {
    serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text))
}

/// `:37-51`: the date to store — `null` for none — or, for one `new Date()`
/// rejects, the message logged instead.
fn date_to_store(data: &Value) -> Result<Value, String> {
    let first_token_date = first_token_date_of(data);

    // Validate the date if it's not null
    if !first_token_date.is_null() && !js_date_is_valid(&first_token_date) {
        return Err(format!(
            "Received invalid first_token_date from API: {}",
            crate::utils::zod::js_string(&first_token_date)
        ));
    }
    Ok(first_token_date)
}

/// The `axios.get` of `:29-35`: the auth headers and the Claude Code user
/// agent, 10 s.
fn first_token_date_request(
    client: &reqwest::Client,
    url: &str,
    auth_headers: &[(String, String)],
) -> anyhow::Result<reqwest::Request> {
    let mut request = client.get(url);
    for (name, value) in auth_headers {
        request = request.header(name, value);
    }
    Ok(request
        .header(
            reqwest::header::USER_AGENT,
            crate::utils::user_agent::get_claude_code_user_agent(),
        )
        .timeout(std::time::Duration::from_millis(10_000))
        .build()?)
}

/// `response.data?.first_token_date ?? null` (`:37`).
fn first_token_date_of(data: &Value) -> Value {
    data.get("first_token_date")
        .filter(|value| !value.is_null())
        .cloned()
        .unwrap_or(Value::Null)
}

/// Whether `new Date(value).getTime()` is a number (`:41-42`). A number or a
/// boolean is a time value within the Date range; anything else is converted
/// to a string and parsed. Partial: of `Date.parse`, the ISO 8601 date-time
/// forms with seconds (with or without an offset, with fractions, no leap
/// second), `YYYY-MM-DDTHH:mm`, the date-only forms (`YYYY`, `YYYY-MM`,
/// `YYYY-MM-DD`), the space-separated `YYYY-MM-DD HH:mm:ss` and RFC 2822.
/// Forms JS accepts and this does not — such a value is logged, not stored,
/// and fetched again at the next login: `THH:mmZ`, `T24:00:00`, extended
/// years (`+002024`, `-000001`), overflowing days (`2024-02-30`), `+0000`
/// offsets, and V8's other legacy forms. The API sends ISO 8601.
fn js_date_is_valid(value: &Value) -> bool {
    let time = match value {
        Value::Number(number) => number.as_f64(),
        Value::Bool(value) => Some(f64::from(u8::from(*value))),
        Value::String(text) => return js_date_parses(text),
        Value::Array(_) => return js_date_parses(&crate::utils::zod::js_string(value)),
        Value::Object(_) | Value::Null => None,
    };
    // TimeClip: finite and at most 8.64e15 ms from the epoch.
    time.is_some_and(|time| time.is_finite() && time.abs() <= 8.64e15)
}

fn js_date_parses(text: &str) -> bool {
    use chrono::Timelike;
    // chrono reads a leap second (`:60`) as a nanosecond past 999_999_999;
    // JS rejects it.
    chrono::DateTime::parse_from_rfc3339(text).is_ok_and(|date| date.nanosecond() < 1_000_000_000)
        || chrono::DateTime::parse_from_rfc2822(text).is_ok()
        || [
            "%Y-%m-%dT%H:%M:%S%.f",
            "%Y-%m-%dT%H:%M:%S",
            "%Y-%m-%dT%H:%M",
            "%Y-%m-%d %H:%M:%S",
        ]
        .iter()
        .any(|format| {
            chrono::NaiveDateTime::parse_from_str(text, format)
                .is_ok_and(|date| date.nanosecond() < 1_000_000_000)
        })
        || chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok()
        || chrono::NaiveDate::parse_from_str(&format!("{text}-01"), "%Y-%m-%d").is_ok()
            && text.len() == 7
        || text.len() == 4 && text.bytes().all(|byte| byte.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    /// A config home of its own with writes enabled.
    struct Home {
        root: std::path::PathBuf,
        _config: EnvVarGuard,
        _write: EnvVarGuard,
        _oauth: EnvVarGuard,
        _api_key: EnvVarGuard,
    }

    impl Home {
        fn new() -> Self {
            let root =
                std::env::temp_dir().join(format!("cometix-first-token-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&root).unwrap();
            Self {
                _config: EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root),
                _write: EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1"),
                _oauth: EnvVarGuard::unset("CLAUDE_CODE_OAUTH_TOKEN"),
                _api_key: EnvVarGuard::unset("ANTHROPIC_API_KEY"),
                root,
            }
        }

        fn stored(&self) -> Option<Value> {
            let path = crate::utils::env::get_global_claude_file();
            let text = std::fs::read_to_string(path).ok()?;
            serde_json::from_str::<Value>(&text)
                .ok()?
                .get("claudeCodeFirstTokenDate")
                .cloned()
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// A stored date — `null` included — means nothing is fetched; without
    /// auth headers nothing is sent; with them the send is closed by the
    /// OAuth gate, its refusal returned.
    #[test]
    fn the_fetch_runs_only_when_needed_like_official() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = Home::new();

        // No subscriber, no API key: the reason is logged, nothing sent.
        block_on(fetch_and_store_claude_code_first_token_date()).unwrap();

        let _token = EnvVarGuard::set("CLAUDE_CODE_OAUTH_TOKEN", "env-token");
        let error = block_on(fetch_and_store_claude_code_first_token_date()).unwrap_err();
        assert!(error.is::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>());

        for stored in [
            Value::Null,
            Value::String("2024-01-15T10:30:00Z".to_string()),
        ] {
            crate::utils::config::save_global_config(|config| {
                config.claude_code_first_token_date = Some(stored.clone());
            })
            .unwrap();
            assert_eq!(home.stored(), Some(stored.clone()));
            block_on(fetch_and_store_claude_code_first_token_date()).unwrap();
        }
    }

    /// The request: `GET` the organization's endpoint with the auth headers
    /// and the Claude Code user agent, 10 s.
    #[test]
    fn the_request_matches_official() {
        // Built as the product builds it: rustls has no default provider here.
        let client = crate::utils::proxy::create_axios_instance()
            .unwrap()
            .build()
            .unwrap();
        let headers = vec![
            ("Authorization".to_string(), "Bearer t".to_string()),
            ("anthropic-beta".to_string(), "oauth-2025-04-20".to_string()),
        ];
        let request = first_token_date_request(
            &client,
            "https://api.anthropic.com/api/organization/claude_code_first_token_date",
            &headers,
        )
        .unwrap();
        assert_eq!(request.method(), reqwest::Method::GET);
        assert_eq!(
            request.url().as_str(),
            "https://api.anthropic.com/api/organization/claude_code_first_token_date"
        );
        assert_eq!(request.headers()["authorization"], "Bearer t");
        assert_eq!(request.headers()["anthropic-beta"], "oauth-2025-04-20");
        assert_eq!(
            request.headers()["user-agent"],
            crate::utils::user_agent::get_claude_code_user_agent().as_str()
        );
        assert_eq!(
            request.timeout(),
            Some(&std::time::Duration::from_millis(10_000))
        );
    }

    /// `response.data?.first_token_date ?? null`.
    #[test]
    fn the_date_is_read_like_official() {
        let date = |data: Value| first_token_date_of(&data);
        assert_eq!(date(serde_json::json!({"first_token_date": "d"})), "d");
        assert_eq!(
            date(serde_json::json!({"first_token_date": null})),
            Value::Null
        );
        assert_eq!(date(serde_json::json!({})), Value::Null);
        assert_eq!(date(Value::String("<html>".to_string())), Value::Null);
        assert_eq!(date(serde_json::json!({"first_token_date": 5})), 5);
    }

    /// `isNaN(new Date(value).getTime())`; expected values from Node and
    /// Bun (identical).
    #[test]
    fn date_validity_matches_javascript() {
        for (value, valid) in [
            (serde_json::json!("2024-01-15T10:30:00Z"), true),
            (serde_json::json!("2024-01-15T10:30:00.123+08:00"), true),
            (serde_json::json!("2024-01-15T10:30:00"), true),
            (serde_json::json!("2024-01-15T10:30"), true),
            (serde_json::json!("2024-01-15"), true),
            (serde_json::json!("2024-01"), true),
            (serde_json::json!("2024"), true),
            (serde_json::json!("Mon, 15 Jan 2024 10:30:00 GMT"), true),
            (serde_json::json!("not a date"), false),
            (serde_json::json!(""), false),
            (serde_json::json!(1_705_314_600_000_u64), true),
            (serde_json::json!(8.64e15), true),
            (serde_json::json!(8.64e15 + 1.0), false),
            (serde_json::json!(true), true),
            (serde_json::json!({}), false),
            (serde_json::json!([]), false),
            (serde_json::json!(["2024-01-15"]), true),
            (serde_json::json!("2024-01-15T10:30:00Z "), false),
            (serde_json::json!("\n2024-01-15T10:30:00Z\n"), false),
            (serde_json::json!("2024-12-31T23:59:60Z"), false),
            (serde_json::json!("2024-12-31T23:59:60"), false),
            (serde_json::json!("2024-01-15 10:30:00"), true),
            (serde_json::json!("2024-01-15T10:30:00.5Z"), true),
            (serde_json::json!("2024-13-01"), false),
            (serde_json::json!("2024-01-32"), false),
        ] {
            assert_eq!(js_date_is_valid(&value), valid, "{value}");
        }
    }

    /// From the response on (`:37-51`): a non-JSON body is a string, so no
    /// date; `null` is stored; a valid date is stored; an invalid one gives
    /// the message logged instead.
    #[test]
    fn the_response_gives_the_date_to_store_like_official() {
        assert_eq!(
            response_data("<html>".to_string()),
            Value::String("<html>".to_string())
        );
        assert_eq!(
            date_to_store(&response_data("<html>".to_string())),
            Ok(Value::Null)
        );
        assert_eq!(
            date_to_store(&response_data(r#"{"first_token_date":null}"#.to_string())),
            Ok(Value::Null)
        );
        assert_eq!(
            date_to_store(&response_data(
                r#"{"first_token_date":"2024-01-15T10:30:00Z"}"#.to_string()
            )),
            Ok(Value::String("2024-01-15T10:30:00Z".to_string()))
        );
        assert_eq!(
            date_to_store(&serde_json::json!({"first_token_date": "soon"})),
            Err("Received invalid first_token_date from API: soon".to_string())
        );
        assert_eq!(
            date_to_store(&serde_json::json!({"first_token_date": {}})),
            Err("Received invalid first_token_date from API: [object Object]".to_string())
        );
    }

    /// The config keeps `null` apart from absent across a save and a load.
    #[test]
    fn the_stored_date_round_trips_with_null() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = Home::new();
        crate::utils::config::save_global_config(|config| {
            config.num_startups = 1;
        })
        .unwrap();
        assert_eq!(home.stored(), None);
        assert_eq!(
            crate::utils::config::load_global_config().claude_code_first_token_date,
            None
        );
        crate::utils::config::save_global_config(|config| {
            config.claude_code_first_token_date = Some(Value::Null);
        })
        .unwrap();
        assert_eq!(home.stored(), Some(Value::Null));
        // Read back from the disk, not the write-through cache.
        crate::utils::config::clear_global_config_cache_for_testing();
        assert_eq!(
            crate::utils::config::load_global_config().claude_code_first_token_date,
            Some(Value::Null)
        );

        // A null CC wrote survives an unrelated save.
        let path = crate::utils::env::get_global_claude_file();
        std::fs::write(
            &path,
            serde_json::json!({"numStartups": 2, "claudeCodeFirstTokenDate": null}).to_string(),
        )
        .unwrap();
        crate::utils::config::clear_global_config_cache_for_testing();
        assert_eq!(
            crate::utils::config::load_global_config().claude_code_first_token_date,
            Some(Value::Null)
        );
        crate::utils::config::save_global_config(|config| {
            config.num_startups = 3;
        })
        .unwrap();
        assert_eq!(home.stored(), Some(Value::Null));
    }
}
