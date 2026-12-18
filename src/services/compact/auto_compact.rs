//! Auto-compact service seam.
//! Maps to CC `services/compact/autoCompact.ts` `autoCompactIfNeeded(...)`.
//!
//! Estimates thresholds, invokes the shared model-backed conversation compact
//! path, which rebuilds the read cache in place, and returns the post-compact
//! message view. Session-memory-first routing remains owned by the unported
//! `sessionMemoryCompact.ts` path.

use crate::constants::query_source::QuerySource;
use crate::tool::ToolUseContext;
use crate::types::message::Message;
use crate::utils::process_env::JsTruthy;
use crate::utils::string_utils::{js_parse_float, js_parse_int};
use std::collections::BTreeMap;

pub const MAX_OUTPUT_TOKENS_FOR_SUMMARY: i64 = 20_000;
pub const AUTOCOMPACT_BUFFER_TOKENS: i64 = 13_000;
pub const WARNING_THRESHOLD_BUFFER_TOKENS: i64 = 20_000;
pub const ERROR_THRESHOLD_BUFFER_TOKENS: i64 = 20_000;
pub const MANUAL_COMPACT_BUFFER_TOKENS: i64 = 3_000;
pub const MAX_CONSECUTIVE_AUTOCOMPACT_FAILURES: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenWarningState {
    pub percent_left: i64,
    pub is_above_warning_threshold: bool,
    pub is_above_error_threshold: bool,
    pub is_above_auto_compact_threshold: bool,
    pub is_at_blocking_limit: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AutoCompactTrackingState {
    /// Maps to CC `AutoCompactTrackingState.compacted`.
    pub compacted: bool,
    /// Maps to CC `AutoCompactTrackingState.turnCounter`.
    pub turn_counter: u32,
    /// Maps to CC `AutoCompactTrackingState.turnId`.
    pub turn_id: String,
    /// Maps to CC `AutoCompactTrackingState.consecutiveFailures`.
    pub consecutive_failures: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AutoCompactCacheSafeParams {
    /// Maps to CC `CacheSafeParams.systemPrompt`.
    pub system_prompt: Vec<String>,
    /// Maps to CC `CacheSafeParams.userContext`.
    pub user_context: BTreeMap<String, String>,
    /// Maps to CC `CacheSafeParams.systemContext`.
    pub system_context: BTreeMap<String, String>,
    /// Maps to CC `CacheSafeParams.forkContextMessages`.
    pub fork_context_messages: Vec<Message>,
}

#[derive(Debug, Clone, Default)]
pub struct AutocompactResult {
    /// Maps to: CC post-`autoCompactIfNeeded(...)` messages used for the
    /// current model request. On a compact transition this is
    /// `buildPostCompactMessages(compactionResult)` (boundary first), and the
    /// query loop yields every member as a whole `Message`
    /// (CC query.ts:528-535) — no separate boundary carrier exists.
    pub messages: Vec<Message>,
    /// True when this result represents a compact transition.
    pub compacted: bool,
    /// Maps to: CC `consecutiveFailures` circuit-breaker state.
    pub consecutive_failures: Option<u32>,
}

/// Maps to CC `services/compact/autoCompact.ts` `getEffectiveContextWindowSize(...)`.
pub fn get_effective_context_window_size(model: &str) -> i64 {
    let reserved_tokens_for_summary =
        (crate::services::api::claude::get_max_output_tokens_for_model(model) as i64)
            .min(MAX_OUTPUT_TOKENS_FOR_SUMMARY);
    let mut context_window = crate::utils::context::get_context_window_for_model(model, &[]);

    if let Some(value) = crate::utils::process_env::var("CLAUDE_CODE_AUTO_COMPACT_WINDOW").truthy()
    {
        let parsed = js_parse_int(&value, Some(10));
        if !parsed.is_nan() && parsed > 0.0 {
            // `Math.min(contextWindow, parsed)`: past i64 the saturated value
            // still loses to the context window.
            context_window = context_window.min(parsed as i64);
        }
    }

    context_window - reserved_tokens_for_summary
}

/// Maps to CC `services/compact/autoCompact.ts` `getAutoCompactThreshold(...)`.
pub fn get_auto_compact_threshold(model: &str) -> i64 {
    let effective_context_window = get_effective_context_window_size(model);
    let autocompact_threshold = effective_context_window - AUTOCOMPACT_BUFFER_TOKENS;

    if let Some(value) = crate::utils::process_env::var("CLAUDE_AUTOCOMPACT_PCT_OVERRIDE").truthy()
    {
        let parsed = js_parse_float(&value);
        if !parsed.is_nan() && parsed > 0.0 && parsed <= 100.0 {
            let percentage_threshold =
                (effective_context_window as f64 * (parsed / 100.0)).floor() as i64;
            return percentage_threshold.min(autocompact_threshold);
        }
    }

    autocompact_threshold
}

/// Maps to CC `services/compact/autoCompact.ts` `isAutoCompactEnabled()`.
pub fn is_auto_compact_enabled() -> bool {
    is_auto_compact_enabled_with_config(&crate::utils::config::load_global_config())
}

pub fn is_auto_compact_enabled_with_config(config: &crate::utils::config::GlobalConfig) -> bool {
    if crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("DISABLE_COMPACT").as_deref(),
    ) || crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("DISABLE_AUTO_COMPACT").as_deref(),
    ) {
        return false;
    }
    config.auto_compact_enabled.unwrap_or(true)
}

/// Maps to CC `services/compact/autoCompact.ts` `calculateTokenWarningState(...)`.
pub fn calculate_token_warning_state(token_usage: i64, model: &str) -> TokenWarningState {
    calculate_token_warning_state_with_config(
        token_usage,
        model,
        &crate::utils::config::load_global_config(),
    )
}

pub fn calculate_token_warning_state_with_config(
    token_usage: i64,
    model: &str,
    config: &crate::utils::config::GlobalConfig,
) -> TokenWarningState {
    let auto_compact_threshold = get_auto_compact_threshold(model);
    let threshold = if is_auto_compact_enabled_with_config(config) {
        auto_compact_threshold
    } else {
        get_effective_context_window_size(model)
    };

    let percent_left =
        (((threshold - token_usage) as f64 / threshold as f64) * 100.0).round() as i64;
    let percent_left = percent_left.max(0);
    let warning_threshold = threshold - WARNING_THRESHOLD_BUFFER_TOKENS;
    let error_threshold = threshold - ERROR_THRESHOLD_BUFFER_TOKENS;
    let actual_context_window = get_effective_context_window_size(model);
    let default_blocking_limit = actual_context_window - MANUAL_COMPACT_BUFFER_TOKENS;
    let parsed_override = crate::utils::process_env::var("CLAUDE_CODE_BLOCKING_LIMIT_OVERRIDE")
        .truthy()
        .map_or(f64::NAN, |value| js_parse_int(&value, Some(10)));
    // An override past i64 saturates; no token count reaches either.
    let blocking_limit = if !parsed_override.is_nan() && parsed_override > 0.0 {
        parsed_override as i64
    } else {
        default_blocking_limit
    };

    TokenWarningState {
        percent_left,
        is_above_warning_threshold: token_usage >= warning_threshold,
        is_above_error_threshold: token_usage >= error_threshold,
        is_above_auto_compact_threshold: is_auto_compact_enabled_with_config(config)
            && token_usage >= auto_compact_threshold,
        is_at_blocking_limit: token_usage >= blocking_limit,
    }
}

/// Maps to CC `services/compact/autoCompact.ts` `shouldAutoCompact(...)`.
pub fn should_auto_compact_with_config(
    messages: &[Message],
    model: &str,
    query_source: Option<&str>,
    snip_tokens_freed: i64,
    config: &crate::utils::config::GlobalConfig,
) -> bool {
    if matches!(query_source, Some("session_memory" | "compact")) {
        return false;
    }
    // CC `autoCompact.ts:179-183`: the ctx-agent (marble_origami) is spared
    // only under `feature('CONTEXT_COLLAPSE')`, off in the production build.
    if crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::ContextCollapse,
    ) && query_source == Some("marble_origami")
    {
        return false;
    }
    if !is_auto_compact_enabled_with_config(config) {
        return false;
    }
    // Maps to CC `services/compact/autoCompact.ts` `shouldAutoCompact(...)`:
    // when context-collapse is enabled it owns proactive context headroom, so
    // automatic compaction must not race it and discard granular collapse state.
    if crate::services::context_collapse::is_context_collapse_enabled() {
        return false;
    }

    let token_count = crate::utils::tokens::token_count_with_estimation(messages)
        .saturating_sub(snip_tokens_freed);
    calculate_token_warning_state_with_config(token_count, model, config)
        .is_above_auto_compact_threshold
}

/// Maps to: CC `services/compact/autoCompact.ts` `autoCompactIfNeeded(...)`.
pub async fn auto_compact_if_needed(
    messages_for_query: Vec<Message>,
    tool_use_context: &ToolUseContext,
    cache_safe_params: AutoCompactCacheSafeParams,
    query_source: &QuerySource,
    tracking: Option<AutoCompactTrackingState>,
    snip_tokens_freed: i64,
) -> AutocompactResult {
    if crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("DISABLE_COMPACT").as_deref(),
    ) {
        return AutocompactResult {
            messages: messages_for_query,
            compacted: false,
            consecutive_failures: tracking.and_then(|state| state.consecutive_failures),
        };
    }

    let consecutive_failures = tracking.and_then(|state| state.consecutive_failures);
    if consecutive_failures.is_some_and(|failures| failures >= MAX_CONSECUTIVE_AUTOCOMPACT_FAILURES)
    {
        return AutocompactResult {
            messages: messages_for_query,
            compacted: false,
            consecutive_failures,
        };
    }

    let model = tool_use_context
        .main_loop_model
        .clone()
        .unwrap_or_else(crate::utils::model::model::get_main_loop_model);
    let config = crate::utils::config::load_global_config();
    let should_attempt = should_auto_compact_with_config(
        &messages_for_query,
        &model,
        Some(query_source.as_api_source()),
        snip_tokens_freed,
        &config,
    );

    if should_attempt {
        let original_messages = messages_for_query.clone();
        return match crate::services::compact::compact::compact_conversation(
            messages_for_query,
            tool_use_context,
            &cache_safe_params,
            true,
            None,
            true,
        )
        .await
        {
            Ok(compaction_result) => {
                crate::services::compact::post_compact_cleanup::run_post_compact_cleanup(Some(
                    query_source,
                ));
                AutocompactResult {
                    // CC query.ts:528-535: `buildPostCompactMessages(...)` IS
                    // the yield set — its first member is the real boundary
                    // marker (`compaction_result.boundary_marker`); the old
                    // freshly-minted duplicate boundary Row is gone.
                    messages: crate::services::compact::compact::build_post_compact_messages(
                        &compaction_result,
                    ),
                    compacted: true,
                    consecutive_failures: Some(0),
                }
            }
            Err(error) => {
                // CC `autoCompact.ts:335-337`: every failure but the user's
                // abort is logged.
                if error != crate::services::compact::compact::ERROR_MESSAGE_USER_ABORT {
                    crate::utils::log::log_error(crate::utils::log::LogError::new(error));
                }
                // Preserve CC's failure circuit-breaker position: only failed
                // attempted compactions increment this count.
                let next_failures = consecutive_failures.unwrap_or(0).saturating_add(1);
                AutocompactResult {
                    messages: original_messages,
                    compacted: false,
                    consecutive_failures: Some(next_failures),
                }
            }
        };
    }

    AutocompactResult {
        messages: messages_for_query,
        compacted: false,
        consecutive_failures,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::TEST_ENV_LOCK;

    fn clear_context_collapse_env() {
        crate::utils::process_env::remove("COMETIX_CONTEXT_COLLAPSE");
        crate::utils::process_env::remove("CLAUDE_CODE_CONTEXT_COLLAPSE");
        crate::utils::process_env::remove("CLAUDE_CONTEXT_COLLAPSE");
    }

    #[tokio::test]
    async fn auto_compact_if_needed_does_not_fake_success_when_summary_is_aborted() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("DISABLE_COMPACT");
        crate::utils::process_env::remove("DISABLE_AUTO_COMPACT");
        clear_context_collapse_env();
        crate::utils::process_env::set("CLAUDE_CODE_AUTO_COMPACT_WINDOW", "50000");
        crate::utils::process_env::remove("CLAUDE_AUTOCOMPACT_PCT_OVERRIDE");
        crate::utils::process_env::remove("CLAUDE_CODE_MAX_OUTPUT_TOKENS");
        crate::utils::process_env::remove("COMETIX_MAX_TOKENS_CAP");
        crate::utils::process_env::remove("CLAUDE_CODE_MAX_CONTEXT_TOKENS");
        crate::utils::process_env::remove("CLAUDE_CODE_DISABLE_1M_CONTEXT");
        let messages = (0..6)
            .map(|i| {
                Message::User(crate::types::message::UserMessage {
                    uuid: uuid::Uuid::new_v4().to_string(),
                    timestamp: chrono::Utc::now(),
                    content: vec![crate::types::message::UserContent::Text(
                        format!("message {i} {}", "x".repeat(15_000)).into(),
                    )],
                    is_compact_summary: false,
                    plan_content: None,
                    image_paste_ids: None,
                    is_visible_in_transcript_only: false,
                    mcp_meta: None,
                    source_tool_assistant_uuid: None,
                    permission_mode: None,
                    origin: None,
                    summarize_metadata: None,
                })
            })
            .collect::<Vec<_>>();
        let context = ToolUseContext::default();
        context.abort_controller.abort();
        let params = AutoCompactCacheSafeParams {
            fork_context_messages: messages.clone(),
            ..AutoCompactCacheSafeParams::default()
        };

        let result = auto_compact_if_needed(
            messages.clone(),
            &context,
            params,
            &QuerySource::Prompt,
            Some(AutoCompactTrackingState {
                compacted: false,
                turn_counter: 0,
                turn_id: "turn-auto".to_string(),
                consecutive_failures: Some(2),
            }),
            0,
        )
        .await;

        assert!(!result.compacted);
        assert_eq!(result.messages, messages);
        assert_eq!(result.consecutive_failures, Some(3));
        crate::utils::process_env::remove("CLAUDE_CODE_AUTO_COMPACT_WINDOW");
    }
}

#[cfg(test)]
mod phase_rs_c_tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, IsolatedProjectSettings, TEST_ENV_LOCK};

    /// Six messages of about 15k characters each: past the 50k-token auto
    /// compact window the tests set.
    fn long_history() -> Vec<Message> {
        (0..6)
            .map(|i| {
                Message::User(crate::utils::messages::create_user_message(
                    format!("message {i} {}", "x".repeat(15_000)).into(),
                ))
            })
            .collect()
    }

    fn tracking(failures: u32) -> Option<AutoCompactTrackingState> {
        Some(AutoCompactTrackingState {
            compacted: false,
            turn_counter: 0,
            turn_id: "turn-auto".to_string(),
            consecutive_failures: Some(failures),
        })
    }

    /// The auto-compact window and the env it reads, as the abort test sets
    /// them.
    fn pin_window() -> Vec<EnvVarGuard> {
        let mut guards = vec![EnvVarGuard::set("CLAUDE_CODE_AUTO_COMPACT_WINDOW", "50000")];
        for key in [
            "DISABLE_COMPACT",
            "DISABLE_AUTO_COMPACT",
            "COMETIX_CONTEXT_COLLAPSE",
            "CLAUDE_CODE_CONTEXT_COLLAPSE",
            "CLAUDE_CONTEXT_COLLAPSE",
            "CLAUDE_AUTOCOMPACT_PCT_OVERRIDE",
            "CLAUDE_CODE_MAX_OUTPUT_TOKENS",
            "COMETIX_MAX_TOKENS_CAP",
            "CLAUDE_CODE_MAX_CONTEXT_TOKENS",
            "CLAUDE_CODE_DISABLE_1M_CONTEXT",
            "DISABLE_ERROR_REPORTING",
        ] {
            guards.push(EnvVarGuard::unset(key));
        }
        guards
    }

    /// CC `autoCompact.ts:334-342`: a failure whose message is exactly
    /// `ERROR_MESSAGE_USER_ABORT` (`hasExactErrorMessage`) is not logged by
    /// that catch; the failure count still goes up. The aborted request is
    /// still logged once below it, as in CC: `logAPIError` (`claude.ts:2776`)
    /// calls `logError` (`logging.ts:303`) before `:2796` returns on
    /// `APIUserAbortError`, with the SDK's `Request was aborted.`.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn a_user_abort_is_counted_but_not_logged_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _env = pin_window();
        let _project = IsolatedProjectSettings::pin();
        crate::utils::process_runtime::initialize_test_process_runtime();
        crate::utils::log::_reset_error_log_for_testing();
        let messages = long_history();
        let context = ToolUseContext::default();
        context.abort_controller.abort();

        let result = auto_compact_if_needed(
            messages.clone(),
            &context,
            AutoCompactCacheSafeParams {
                fork_context_messages: messages.clone(),
                ..AutoCompactCacheSafeParams::default()
            },
            &QuerySource::Prompt,
            tracking(0),
            0,
        )
        .await;

        assert!(!result.compacted);
        assert_eq!(result.consecutive_failures, Some(1));
        let logged = crate::utils::log::get_in_memory_errors();
        assert!(
            !logged.iter().any(|entry| entry
                .error
                .contains(crate::services::compact::compact::ERROR_MESSAGE_USER_ABORT)),
            "{logged:?}"
        );
    }

    /// CC `autoCompact.ts:334-342`: any other failure — here a summary that
    /// starts with the API error prefix (`compact.ts:507-514`) — is logged,
    /// and counted.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn any_other_failure_is_logged_and_counted_like_official() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _env = pin_window();
        let _project = IsolatedProjectSettings::pin();
        crate::utils::tls_provider::install_crypto_provider();
        crate::utils::log::_reset_error_log_for_testing();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let _url = EnvVarGuard::set(
            "ANTHROPIC_BASE_URL",
            format!("http://{}", listener.local_addr().unwrap()),
        );
        let _key = EnvVarGuard::set("ANTHROPIC_API_KEY", "sk-ant-test-auto-compact-error");
        let summary = "API Error: the summary failed";
        // Every request (the cache-sharing fork and, if it falls back, the
        // streaming call) gets the same one-text-block reply.
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let mut request = Vec::new();
                let header_end = loop {
                    let mut buffer = [0; 4096];
                    let count = socket.read(&mut buffer).await.unwrap_or(0);
                    if count == 0 {
                        break None;
                    }
                    request.extend_from_slice(&buffer[..count]);
                    if let Some(end) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                        break Some(end + 4);
                    }
                };
                let Some(header_end) = header_end else {
                    continue;
                };
                let headers = String::from_utf8_lossy(&request[..header_end]).into_owned();
                let length: usize = headers
                    .lines()
                    .find_map(|line| {
                        let (key, value) = line.split_once(':')?;
                        key.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                while request.len() < header_end + length {
                    let mut buffer = [0; 4096];
                    let count = socket.read(&mut buffer).await.unwrap_or(0);
                    if count == 0 {
                        break;
                    }
                    request.extend_from_slice(&buffer[..count]);
                }
                let events = [
                    serde_json::json!({"type":"message_start","message":{"id":"msg_auto_compact","type":"message","role":"assistant","model":"claude-sonnet-4-6","content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":10,"output_tokens":0}}}),
                    serde_json::json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
                    serde_json::json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":summary}}),
                    serde_json::json!({"type":"content_block_stop","index":0}),
                    serde_json::json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":2}}),
                    serde_json::json!({"type":"message_stop"}),
                ];
                let body = events
                    .iter()
                    .map(|event| {
                        format!(
                            "event: {}\ndata: {}\n\n",
                            event["type"].as_str().unwrap(),
                            event
                        )
                    })
                    .collect::<String>();
                let _ = socket
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await;
            }
        });
        let messages = long_history();
        let context = ToolUseContext {
            main_loop_model: Some("claude-sonnet-4-6".into()),
            ..Default::default()
        };

        eprintln!("auto compact: waiting for the failed summary");
        let result = auto_compact_if_needed(
            messages.clone(),
            &context,
            AutoCompactCacheSafeParams {
                fork_context_messages: messages.clone(),
                ..AutoCompactCacheSafeParams::default()
            },
            &QuerySource::Prompt,
            tracking(1),
            0,
        )
        .await;
        server.abort();

        assert!(!result.compacted);
        assert_eq!(result.messages, messages);
        assert_eq!(result.consecutive_failures, Some(2));
        let logged = crate::utils::log::get_in_memory_errors();
        assert!(
            logged.iter().any(|entry| entry.error.contains(summary)),
            "{logged:?}"
        );
    }
}
