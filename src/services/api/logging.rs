//! Maps to: CC `services/api/logging.ts`.
//!
//! Callers take `NonNullableUsage` and `EMPTY_USAGE` from here, as CC's do
//! (`logging.ts:42-43` re-exports them).
//!
//! The analytics events go to `log_event`'s unattached queue with the fields
//! the port has; CC's analytics-only metadata — `getBuildAgeMinutes`,
//! `getAnthropicEnvMetadata`, `detectGateway`, the query chain, the response
//! content lengths, `cache_deleted_input_tokens`, `messageTokens`,
//! `globalCacheStrategy` — is not computed, and `messageCount` is the query's
//! message count rather than the normalized `messagesForAPI` one. The OTel
//! events (`logOTelEvent`) and LLM request spans (`endLLMRequestSpan`, beta
//! tracing) are not ported: the port has no telemetry. Everything else these
//! functions do to the session's state is.

pub use super::empty_usage::EMPTY_USAGE;
pub use crate::entrypoints::sdk::sdk_utility_types::NonNullableUsage;

/// Maps to: CC `services/api/logging.ts:46` `GlobalCacheStrategy`. The union
/// also names `'tool_based'`, which nothing produces (`claude.ts:1225-1229`
/// yields `'none'` or `'system_prompt'`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GlobalCacheStrategy {
    None,
    SystemPrompt,
}

/// Maps to: CC `services/api/logging.ts:48-54` `getErrorMessage`: an API
/// error's body message when it has one, else the error's message.
fn get_error_message(error: &super::errors::ApiErrorInfo) -> String {
    if let super::errors::ApiErrorInfo::Http { body, .. } = error {
        if let Some(message) = body
            .as_ref()
            .and_then(|body| body.pointer("/error/message"))
            .and_then(serde_json::Value::as_str)
        {
            return message.to_string();
        }
    }
    error.message().to_string()
}

/// `consumeInvokingRequestId()` as the event fields it spreads in.
fn invocation_fields(event: &mut serde_json::Map<String, serde_json::Value>) {
    if let Some((invoking_request_id, invocation_kind)) =
        crate::utils::agent_context::consume_invoking_request_id()
    {
        event.insert("invokingRequestId".into(), invoking_request_id.into());
        if let Some(kind) = invocation_kind {
            event.insert("invocationKind".into(), kind.as_str().into());
        }
    }
}

/// Maps to: CC `services/api/logging.ts:171-195` `logAPIQuery`'s parameter
/// object (the fields the port has).
pub struct LogApiQueryParams<'a> {
    pub model: &'a str,
    pub messages_length: usize,
    pub temperature: f64,
    pub betas: &'a [String],
    pub permission_mode: Option<&'a str>,
    pub query_source: &'a str,
    pub thinking_type: &'a str,
    pub effort_value: Option<String>,
    pub fast_mode: bool,
    pub previous_request_id: Option<&'a str>,
}

/// Maps to: CC `services/api/logging.ts:171-233` `logAPIQuery`: the request
/// about to be sent.
pub fn log_api_query(params: LogApiQueryParams<'_>) {
    let mut event = serde_json::Map::new();
    event.insert("model".into(), params.model.into());
    event.insert("messagesLength".into(), params.messages_length.into());
    event.insert(
        "temperature".into(),
        crate::utils::zod::js_number_to_json(params.temperature),
    );
    event.insert(
        "provider".into(),
        crate::utils::model::providers::get_api_provider_for_statsig().into(),
    );
    if !params.betas.is_empty() {
        event.insert("betas".into(), params.betas.join(",").into());
    }
    if let Some(mode) = params.permission_mode {
        event.insert("permissionMode".into(), mode.into());
    }
    event.insert("querySource".into(), params.query_source.into());
    event.insert("thinkingType".into(), params.thinking_type.into());
    if let Some(effort) = params.effort_value {
        event.insert("effortValue".into(), effort.into());
    }
    event.insert("fastMode".into(), params.fast_mode.into());
    if let Some(previous) = params.previous_request_id.filter(|id| !id.is_empty()) {
        event.insert("previousRequestId".into(), previous.into());
    }
    crate::services::analytics::log_event("tengu_api_query", event.into());
}

/// Maps to: CC `services/api/logging.ts:235-273` `logAPIError`'s parameter
/// object (the fields the port has). `error` is what CC passes: the
/// `CannotRetryError`'s `originalError` once the caller unwrapped it.
pub struct LogApiErrorParams<'a> {
    pub error: &'a super::errors::ApiErrorInfo,
    pub model: &'a str,
    pub message_count: usize,
    pub duration_ms: u64,
    pub duration_ms_including_retries: u64,
    pub attempt: u32,
    pub request_id: Option<String>,
    pub client_request_id: Option<&'a str>,
    pub did_fall_back_to_non_streaming: bool,
    pub query_source: Option<&'a str>,
    pub fast_mode: bool,
    pub previous_request_id: Option<&'a str>,
}

/// Maps to: CC `services/api/logging.ts:235-396` `logAPIError`: the failed
/// request's debug lines, the error into the in-memory error log
/// (`logError`), its analytics event, and a teleported session's first error.
pub fn log_api_error(params: LogApiErrorParams<'_>) {
    let info = params.error;
    let err_str = get_error_message(info);
    // `error instanceof APIError ? String(error.status) : undefined`: the
    // connection, timeout and abort classes are `APIError`s without a status.
    let status = match info {
        super::errors::ApiErrorInfo::Http { status, .. } => Some(status.to_string()),
        super::errors::ApiErrorInfo::Connection { .. }
        | super::errors::ApiErrorInfo::ConnectionTimeout { .. }
        | super::errors::ApiErrorInfo::Aborted { .. } => Some("undefined".to_string()),
        super::errors::ApiErrorInfo::Sdk(_)
        | super::errors::ApiErrorInfo::Image(_)
        | super::errors::ApiErrorInfo::Other(_) => None,
    };
    let error_type = super::errors::classify_api_error(&info).as_str();

    // Log detailed connection error info to debug logs (visible via --debug).
    if let Some(details) = super::error_utils::extract_connection_error_details(&info) {
        let ssl_label = if details.is_ssl_error {
            " (SSL error)"
        } else {
            ""
        };
        crate::utils::debug::log_for_debugging_with_level(
            &format!(
                "Connection error details: code={}{ssl_label}, message={}",
                details.code, details.message
            ),
            crate::utils::debug::DebugLogLevel::Error,
        );
    }

    let mut event = serde_json::Map::new();
    invocation_fields(&mut event);

    if let Some(client_request_id) = params.client_request_id {
        crate::utils::debug::log_for_debugging_with_level(
            &format!(
                "API error x-client-request-id={client_request_id} (give this to the API team for server-log lookup)"
            ),
            crate::utils::debug::DebugLogLevel::Error,
        );
    }

    crate::utils::log::log_error(crate::utils::log::LogError::new(info.message().to_string()));
    event.insert("model".into(), params.model.into());
    event.insert("error".into(), err_str.clone().into());
    if let Some(status) = &status {
        event.insert("status".into(), status.clone().into());
    }
    event.insert("errorType".into(), error_type.into());
    event.insert("messageCount".into(), params.message_count.into());
    event.insert("durationMs".into(), params.duration_ms.into());
    event.insert(
        "durationMsIncludingRetries".into(),
        params.duration_ms_including_retries.into(),
    );
    event.insert("attempt".into(), params.attempt.into());
    event.insert(
        "provider".into(),
        crate::utils::model::providers::get_api_provider_for_statsig().into(),
    );
    if let Some(request_id) = params.request_id.filter(|id| !id.is_empty()) {
        event.insert("requestId".into(), request_id.into());
    }
    if let Some(client_request_id) = params.client_request_id.filter(|id| !id.is_empty()) {
        event.insert("clientRequestId".into(), client_request_id.into());
    }
    event.insert(
        "didFallBackToNonStreaming".into(),
        params.did_fall_back_to_non_streaming.into(),
    );
    if let Some(query_source) = params.query_source.filter(|source| !source.is_empty()) {
        event.insert("querySource".into(), query_source.into());
    }
    event.insert("fastMode".into(), params.fast_mode.into());
    if let Some(previous) = params.previous_request_id.filter(|id| !id.is_empty()) {
        event.insert("previousRequestId".into(), previous.into());
    }
    crate::services::analytics::log_event("tengu_api_error", event.into());

    // Log first error for teleported sessions (reliability tracking).
    if let Some(info) = crate::bootstrap::state::get_teleported_session_info() {
        if info.is_teleported && !info.has_logged_first_message {
            crate::services::analytics::log_event(
                "tengu_teleport_first_message_error",
                serde_json::json!({ "session_id": info.session_id, "error_type": error_type }),
            );
            crate::bootstrap::state::mark_first_teleport_message_logged();
        }
    }
}

/// Maps to: CC `services/api/logging.ts:581-640`
/// `logAPISuccessAndDuration`'s parameter object (the fields the port has).
pub struct LogApiSuccessAndDurationParams<'a> {
    pub model: &'a str,
    pub pre_normalized_model: &'a str,
    pub start: std::time::Instant,
    pub start_including_retries: std::time::Instant,
    pub ttft_ms: Option<u64>,
    pub usage: &'a NonNullableUsage,
    pub attempt: u32,
    pub message_count: usize,
    pub request_id: Option<String>,
    pub stop_reason: Option<String>,
    pub did_fall_back_to_non_streaming: bool,
    pub query_source: &'a str,
    pub cost_usd: f64,
    pub permission_mode: Option<&'a str>,
    pub fast_mode: bool,
    pub previous_request_id: Option<&'a str>,
    pub betas: &'a [String],
}

/// Maps to: CC `services/api/logging.ts:581-788` `logAPISuccessAndDuration`:
/// adds the request's API time to the session (`addToTotalDurationState`,
/// with and without its retries), logs the success, and marks a teleported
/// session's first message.
pub fn log_api_success_and_duration(params: LogApiSuccessAndDurationParams<'_>) {
    let duration_ms = params.start.elapsed().as_millis() as u64;
    let duration_ms_including_retries = params.start_including_retries.elapsed().as_millis() as u64;
    crate::bootstrap::state::add_to_total_duration_state(
        duration_ms_including_retries,
        duration_ms,
    );

    log_api_success(&params, duration_ms, duration_ms_including_retries);

    // Log first successful message for teleported sessions (reliability
    // tracking).
    if let Some(info) = crate::bootstrap::state::get_teleported_session_info() {
        if info.is_teleported && !info.has_logged_first_message {
            crate::services::analytics::log_event(
                "tengu_teleport_first_message_success",
                serde_json::json!({ "session_id": info.session_id }),
            );
            crate::bootstrap::state::mark_first_teleport_message_logged();
        }
    }
}

/// Maps to: CC `services/api/logging.ts:398-579` `logAPISuccess`: consumes
/// the post-compaction flag and the invoking request id, logs the success
/// with the time since the previous one, and records this completion.
fn log_api_success(
    params: &LogApiSuccessAndDurationParams<'_>,
    duration_ms: u64,
    duration_ms_including_retries: u64,
) {
    let is_non_interactive_session = crate::bootstrap::state::get_is_non_interactive_session();
    let is_post_compaction = crate::bootstrap::state::consume_post_compaction();
    let has_print_flag = std::env::args().any(|arg| arg == "-p" || arg == "--print");

    let now = chrono::Utc::now().timestamp_millis();
    let last_completion = crate::bootstrap::state::get_last_api_completion_timestamp();

    let mut event = serde_json::Map::new();
    event.insert("model".into(), params.model.into());
    if params.pre_normalized_model != params.model {
        event.insert(
            "preNormalizedModel".into(),
            params.pre_normalized_model.into(),
        );
    }
    if !params.betas.is_empty() {
        event.insert("betas".into(), params.betas.join(",").into());
    }
    event.insert("messageCount".into(), params.message_count.into());
    event.insert("inputTokens".into(), params.usage.input_tokens.into());
    event.insert("outputTokens".into(), params.usage.output_tokens.into());
    event.insert(
        "cachedInputTokens".into(),
        params.usage.cache_read_input_tokens.into(),
    );
    event.insert(
        "uncachedInputTokens".into(),
        params.usage.cache_creation_input_tokens.into(),
    );
    event.insert("durationMs".into(), duration_ms.into());
    event.insert(
        "durationMsIncludingRetries".into(),
        duration_ms_including_retries.into(),
    );
    event.insert("attempt".into(), params.attempt.into());
    if let Some(ttft_ms) = params.ttft_ms {
        event.insert("ttftMs".into(), ttft_ms.into());
    }
    event.insert(
        "provider".into(),
        crate::utils::model::providers::get_api_provider_for_statsig().into(),
    );
    if let Some(request_id) = &params.request_id {
        event.insert("requestId".into(), request_id.clone().into());
    }
    invocation_fields(&mut event);
    if let Some(stop_reason) = &params.stop_reason {
        event.insert("stop_reason".into(), stop_reason.clone().into());
    }
    event.insert(
        "costUSD".into(),
        crate::utils::zod::js_number_to_json(params.cost_usd),
    );
    event.insert(
        "didFallBackToNonStreaming".into(),
        params.did_fall_back_to_non_streaming.into(),
    );
    event.insert(
        "isNonInteractiveSession".into(),
        is_non_interactive_session.into(),
    );
    event.insert("print".into(), has_print_flag.into());
    event.insert(
        "isTTY".into(),
        std::io::IsTerminal::is_terminal(&std::io::stdout()).into(),
    );
    event.insert("querySource".into(), params.query_source.into());
    if let Some(mode) = params.permission_mode {
        event.insert("permissionMode".into(), mode.into());
    }
    event.insert("fastMode".into(), params.fast_mode.into());
    if let Some(previous) = params.previous_request_id.filter(|id| !id.is_empty()) {
        event.insert("previousRequestId".into(), previous.into());
    }
    if is_post_compaction {
        event.insert("isPostCompaction".into(), true.into());
    }
    if let Some(last_completion) = last_completion {
        event.insert(
            "timeSinceLastApiCallMs".into(),
            (now - last_completion).into(),
        );
    }
    crate::services::analytics::log_event("tengu_api_success", event.into());

    crate::bootstrap::state::set_last_api_completion_timestamp(now);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn success_params<'a>(
        usage: &'a NonNullableUsage,
        start: std::time::Instant,
        start_including_retries: std::time::Instant,
    ) -> LogApiSuccessAndDurationParams<'a> {
        LogApiSuccessAndDurationParams {
            model: "claude-sonnet-4-20250514",
            pre_normalized_model: "claude-sonnet-4-20250514",
            start,
            start_including_retries,
            ttft_ms: Some(0),
            usage,
            attempt: 1,
            message_count: 1,
            request_id: None,
            stop_reason: None,
            did_fall_back_to_non_streaming: false,
            query_source: "repl_main_thread",
            cost_usd: 0.0,
            permission_mode: None,
            fast_mode: false,
            previous_request_id: None,
            betas: &[],
        }
    }

    fn queued(name: &str) -> Vec<serde_json::Value> {
        crate::services::analytics::queued_events_for_test()
            .into_iter()
            .filter(|(event, _)| event == name)
            .map(|(_, metadata)| metadata)
            .collect()
    }

    /// CC `logging.ts:688`: the request's API time joins the session's,
    /// once with its retries and once without.
    #[test]
    fn a_success_adds_its_time_with_and_without_retries_like_official() {
        crate::bootstrap::state::reset_cost_state();
        let start = std::time::Instant::now() - std::time::Duration::from_millis(40);
        let start_including_retries = start - std::time::Duration::from_millis(60);

        log_api_success_and_duration(success_params(&EMPTY_USAGE, start, start_including_retries));

        assert!(crate::bootstrap::state::get_total_api_duration() >= 100);
        assert!(crate::bootstrap::state::get_total_api_duration_without_retries() >= 40);
        assert!(
            crate::bootstrap::state::get_total_api_duration()
                - crate::bootstrap::state::get_total_api_duration_without_retries()
                >= 60
        );
    }

    /// CC `logging.ts:452`, `:578`: the first success after a compact
    /// says so and clears the mark; the next one reports the time since it.
    #[test]
    fn a_success_consumes_the_compaction_mark_and_records_its_completion_like_official() {
        crate::bootstrap::state::mark_post_compaction();
        let now = std::time::Instant::now();

        log_api_success_and_duration(success_params(&EMPTY_USAGE, now, now));
        log_api_success_and_duration(success_params(&EMPTY_USAGE, now, now));

        let successes = queued("tengu_api_success");
        assert_eq!(successes.len(), 2);
        assert_eq!(successes[0]["isPostCompaction"], true);
        assert!(successes[1].get("isPostCompaction").is_none());
        assert!(successes[1]["timeSinceLastApiCallMs"].is_i64());
        assert!(!crate::bootstrap::state::consume_post_compaction());
        assert!(crate::bootstrap::state::get_last_api_completion_timestamp().is_some());
    }

    /// CC `logging.ts:303`: the failed request's error goes to the in-memory
    /// error log, and its event carries the API's own message.
    #[test]
    fn an_error_is_kept_in_the_error_log_and_logged_like_official() {
        let _env_guard = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // `logError`'s own gates (`log.ts:158-199`), which the host may set.
        let _reporting = [
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
            "CLAUDE_CODE_USE_FOUNDRY",
            "DISABLE_ERROR_REPORTING",
        ]
        .map(crate::utils::test_env::EnvVarGuard::unset);
        crate::utils::log::_reset_error_log_for_testing();
        let error = crate::services::api::errors::ApiErrorInfo::Http {
            status: 429,
            message: "429 rate limited".to_string(),
            headers: Default::default(),
            body: Some(serde_json::json!({
                "type": "error",
                "error": {"type": "rate_limit_error", "message": "Slow down"}
            })),
        };

        log_api_error(LogApiErrorParams {
            error: &error,
            model: "claude-sonnet-4-20250514",
            message_count: 1,
            duration_ms: 5,
            duration_ms_including_retries: 9,
            attempt: 3,
            request_id: Some("req_1".to_string()),
            client_request_id: None,
            did_fall_back_to_non_streaming: false,
            query_source: Some("repl_main_thread"),
            fast_mode: false,
            previous_request_id: None,
        });

        let errors = crate::utils::log::get_in_memory_errors();
        assert_eq!(errors.len(), 1);
        assert!(errors[0].error.contains("429 rate limited"));
        let events = queued("tengu_api_error");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["error"], "Slow down");
        assert_eq!(events[0]["status"], "429");
        assert_eq!(events[0]["attempt"], 3);
        assert_eq!(events[0]["requestId"], "req_1");
        assert_eq!(events[0]["durationMsIncludingRetries"], 9);
    }

    /// CC `logging.ts:281`: `String(error.status)` for any `APIError`, so the
    /// connection, timeout and abort classes log `"undefined"`; a non-SDK
    /// error has no `status`.
    #[test]
    fn an_api_error_without_a_status_logs_undefined_like_official() {
        let log = |error: crate::services::api::errors::ApiErrorInfo| {
            log_api_error(LogApiErrorParams {
                error: &error,
                model: "claude-sonnet-4-20250514",
                message_count: 1,
                duration_ms: 0,
                duration_ms_including_retries: 0,
                attempt: 1,
                request_id: None,
                client_request_id: None,
                did_fall_back_to_non_streaming: false,
                query_source: None,
                fast_mode: false,
                previous_request_id: None,
            });
        };
        log(
            crate::services::api::errors::ApiErrorInfo::ConnectionTimeout {
                message: "Request timed out.".to_string(),
            },
        );
        log(crate::services::api::errors::ApiErrorInfo::Other(
            "boom".to_string(),
        ));

        let events = queued("tengu_api_error");
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["status"], "undefined");
        assert!(events[1].get("status").is_none());
    }
}
