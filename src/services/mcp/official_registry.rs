//! Official MCP registry cache.
//! Maps to: CC `services/mcp/officialRegistry.ts`.

mod runtime {
    use serde_json::Value;
    use std::collections::BTreeSet;
    use std::sync::{LazyLock, Mutex};
    use std::time::Duration;

    use crate::utils::process_env::JsTruthy;

    const REGISTRY_URL: &str =
        "https://api.anthropic.com/mcp-registry/v0/servers?version=latest&visibility=commercial";
    const FETCH_TIMEOUT_MS: u64 = 5_000;

    /// `officialRegistry.ts:44-52` as JS runs it on the response body:
    /// `for (const entry of response.data.servers)`,
    /// `for (const remote of entry.server.remotes ?? [])`,
    /// `normalizeUrl(remote.url)`. A remote whose `url` is missing or does not
    /// parse is skipped; where JS throws (no iterable `servers`, an entry
    /// without `server`, a `remotes` that is neither nullish nor iterable, a
    /// `null` remote) the whole fetch fails.
    fn official_urls_from_registry(data: &Value) -> anyhow::Result<BTreeSet<String>> {
        let mut urls = BTreeSet::new();
        for entry in js_for_of(data.get("servers"), "response.data.servers")? {
            let server = js_property(Some(&entry), "server")?;
            let remotes = match js_property(server, "remotes")? {
                None | Some(Value::Null) => Vec::new(),
                remotes => js_for_of(remotes, "entry.server.remotes")?,
            };
            for remote in remotes {
                // `new URL(undefined)` throws, so a missing `url` is skipped;
                // anything else goes through `String()` first.
                let Some(url) = js_property(Some(&remote), "url")? else {
                    continue;
                };
                if let Some(normalized) = normalize_url(&crate::utils::zod::js_string(url)) {
                    urls.insert(normalized);
                }
            }
        }
        Ok(urls)
    }

    /// `for (const x of value)` on a JSON value: arrays yield their elements
    /// and strings their code points; nothing else is iterable.
    fn js_for_of(value: Option<&Value>, expression: &str) -> anyhow::Result<Vec<Value>> {
        match value {
            Some(Value::Array(items)) => Ok(items.clone()),
            Some(Value::String(text)) => {
                Ok(text.chars().map(|c| Value::String(c.to_string())).collect())
            }
            _ => anyhow::bail!("{expression} is not iterable"),
        }
    }

    /// `base.key` on a JSON value: `undefined` (`None`) on primitives and
    /// arrays, a throw on `null` and `undefined`.
    fn js_property<'a>(base: Option<&'a Value>, key: &str) -> anyhow::Result<Option<&'a Value>> {
        match base {
            None => anyhow::bail!("Cannot read properties of undefined (reading '{key}')"),
            Some(Value::Null) => anyhow::bail!("Cannot read properties of null (reading '{key}')"),
            Some(Value::Object(object)) => Ok(object.get(key)),
            Some(_) => Ok(None),
        }
    }

    static OFFICIAL_URLS: LazyLock<Mutex<Option<BTreeSet<String>>>> =
        LazyLock::new(|| Mutex::new(None));

    /// Maps to: CC `services/mcp/officialRegistry.ts#normalizeUrl`.
    /// `u.search = ''`, then `toString().replace(/\/$/, '')` strips one slash —
    /// the same key `getLoggingSafeMcpBaseUrl` builds.
    fn normalize_url(url: &str) -> Option<String> {
        let mut parsed = ada_url::Url::parse(url, None).ok()?;
        parsed.set_search(Some(""));
        let href = parsed.href();
        Some(href.strip_suffix('/').unwrap_or(href).to_owned())
    }

    fn debug_log(message: impl AsRef<str>) {
        crate::utils::debug::log_for_debugging(message.as_ref());
    }

    /// Maps to: CC `services/mcp/officialRegistry.ts#prefetchOfficialMcpUrls`.
    pub async fn prefetch_official_mcp_urls() {
        if crate::utils::process_env::var_os("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC")
            .as_deref()
            .truthy()
            .is_some()
        {
            return;
        }

        let result = async {
            // CC `axios.get` (`officialRegistry.ts:39-42`), through the global
            // interceptor.
            let response = crate::utils::proxy::create_axios_instance()?
                .timeout(Duration::from_millis(FETCH_TIMEOUT_MS))
                .build()?
                .get(REGISTRY_URL)
                .send()
                .await?
                .error_for_status()?
                .json::<Value>()
                .await?;
            official_urls_from_registry(&response)
        }
        .await;

        match result {
            Ok(urls) => {
                debug_log(format!(
                    "[mcp-registry] Loaded {} official MCP URLs",
                    urls.len()
                ));
                *OFFICIAL_URLS.lock().expect("official MCP URL cache") = Some(urls);
            }
            Err(error) => {
                crate::utils::debug::log_for_debugging_with_level(
                    &format!("Failed to fetch MCP registry: {error}"),
                    crate::utils::debug::DebugLogLevel::Error,
                );
            }
        }
    }

    /// Maps to: CC `services/mcp/officialRegistry.ts#isOfficialMcpUrl`.
    pub fn is_official_mcp_url(normalized_url: &str) -> bool {
        OFFICIAL_URLS
            .lock()
            .expect("official MCP URL cache")
            .as_ref()
            .is_some_and(|urls| urls.contains(normalized_url))
    }

    /// Maps to: CC `services/mcp/officialRegistry.ts#resetOfficialMcpUrlsForTesting`.
    pub fn reset_official_mcp_urls_for_testing() {
        *OFFICIAL_URLS.lock().expect("official MCP URL cache") = None;
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn normalize_url_strips_query_and_trailing_slash_like_official_registry() {
            assert_eq!(
                normalize_url("https://example.com/mcp/?token=secret"),
                Some("https://example.com/mcp".to_string())
            );
            assert_eq!(normalize_url("not a url"), None);
            // `replace(/\/$/, '')` takes one slash.
            assert_eq!(
                normalize_url("https://example.com/mcp//?x=1").as_deref(),
                Some("https://example.com/mcp/")
            );
            // Node 24 values: `tests/fixtures/oracles/generators/j6b_url_sites_oracle.mjs`.
            for line in
                include_str!("../../../tests/fixtures/oracles/j6b-url-sites-2.1.88/cases.jsonl")
                    .lines()
            {
                let case: serde_json::Value = serde_json::from_str(line).unwrap();
                assert_eq!(
                    normalize_url(case["u"].as_str().unwrap()).as_deref(),
                    case["nr"].as_str(),
                    "{line}"
                );
            }
        }

        #[test]
        fn registry_body_is_read_the_way_official_js_evaluates_it() {
            // Expected values from CC `officialRegistry.ts:19-27,44-52` run on
            // the same bodies under Node 24 (Bun agrees).
            let body = serde_json::json!({"servers": [
                {"server": {"remotes": [
                    {"url": "https://a.example/mcp/?k=1"}, {"url": 5}, {},
                    {"url": "not a url"}, {"url": ["https://b.example/x/"]},
                    {"url": "HTTPS://A.example:443/mcp/"}, "str", 7, []
                ]}},
                {"server": {}}, {"server": {"remotes": null}}, {"server": "str"},
                {"server": {"remotes": "abc"}}, {"server": []}, {"server": {"remotes": []}}
            ]});
            assert_eq!(
                official_urls_from_registry(&body).unwrap(),
                BTreeSet::from([
                    "https://a.example/mcp".to_owned(),
                    "https://b.example/x".to_owned()
                ])
            );
            assert!(
                official_urls_from_registry(&serde_json::json!({"servers": ""}))
                    .unwrap()
                    .is_empty()
            );
            for body in [
                serde_json::json!({"servers": [null]}),
                serde_json::json!({"servers": [{"server": null}]}),
                serde_json::json!({"servers": [{}]}),
                serde_json::json!({"servers": [{"server": {"remotes": {}}}]}),
                serde_json::json!({"servers": [{"server": {"remotes": [null]}}]}),
                serde_json::json!({"servers": [{"server": {"remotes": 5}}]}),
                serde_json::json!({}),
                serde_json::json!({"servers": "x"}),
                serde_json::json!({"servers": {}}),
            ] {
                assert!(official_urls_from_registry(&body).is_err(), "{body}");
            }
        }

        #[test]
        fn official_mcp_url_lookup_fails_closed_until_registry_is_loaded() {
            reset_official_mcp_urls_for_testing();
            assert!(!is_official_mcp_url("https://example.com/mcp"));
            *OFFICIAL_URLS.lock().expect("official MCP URL cache") =
                Some(BTreeSet::from(["https://example.com/mcp".to_string()]));
            assert!(is_official_mcp_url("https://example.com/mcp"));
            reset_official_mcp_urls_for_testing();
            assert!(!is_official_mcp_url("https://example.com/mcp"));
        }
    }
}

pub use runtime::{
    is_official_mcp_url, prefetch_official_mcp_urls, reset_official_mcp_urls_for_testing,
};
