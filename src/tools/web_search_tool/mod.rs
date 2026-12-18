//! WebSearch tool metadata and UI.
//!
//! Maps to:
//! - CC `tools/WebSearchTool/WebSearchTool.ts`
//! - CC `tools/WebSearchTool/prompt.ts`
//! - CC `tools/WebSearchTool/UI.tsx`
//!
//! Execution lives in this module, dispatched from `services/tools/tool_execution.rs`.

pub mod prompt;
pub mod ui;

/// Maps to CC `tools/WebSearchTool/WebSearchTool.ts` `isEnabled(...)`.
pub fn is_web_search_tool_enabled() -> bool {
    match crate::utils::model::providers::get_api_provider() {
        crate::utils::model::providers::ApiProvider::FirstParty => true,
        crate::utils::model::providers::ApiProvider::Foundry => true,
        crate::utils::model::providers::ApiProvider::Vertex => {
            let model = crate::utils::model::model::get_main_loop_model().to_ascii_lowercase();
            model.contains("claude-opus-4")
                || model.contains("claude-sonnet-4")
                || model.contains("claude-haiku-4")
        }
        crate::utils::model::providers::ApiProvider::Bedrock => false,
    }
}

/// Maps to CC `tools/WebSearchTool/WebSearchTool.ts` `call(...)` local
/// `useHaiku = getFeatureValue_CACHED_MAY_BE_STALE('tengu_plum_vx3', false)`.
fn web_search_use_haiku() -> bool {
    crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::WebSearchSmallFastModel,
    )
}

/// Maps to CC `tools/WebSearchTool/WebSearchTool.ts` `call(...)` model,
/// thinkingConfig, and `toolChoice` selection under `tengu_plum_vx3`.
fn web_search_model_profile(
    use_haiku: bool,
    _global_config: &crate::utils::config::GlobalConfig,
) -> (
    String,
    crate::utils::thinking::ThinkingConfig,
    Option<serde_json::Value>,
) {
    if use_haiku {
        (
            crate::utils::model::model::get_small_fast_model(),
            crate::utils::thinking::ThinkingConfig::Disabled,
            Some(serde_json::json!({
                "type": "tool",
                "name": "web_search",
            })),
        )
    } else {
        (
            crate::utils::model::model::get_main_loop_model(),
            // Fallback when no REPL launch config; CC alwaysThinkingEnabled path.
            crate::utils::thinking::production_thinking_config_from_env_and_settings(
                &crate::utils::settings::get_initial_settings(),
            ),
            None,
        )
    }
}

/// Maps to CC `WebSearchTool.inputSchema`.
/// Maps to: CC `WebSearchTool.ts:25-37` `inputSchema`.
pub fn input_schema() -> &'static crate::utils::zod::Schema {
    static SCHEMA: std::sync::OnceLock<crate::utils::zod::Schema> = std::sync::OnceLock::new();
    SCHEMA.get_or_init(|| {
        use crate::utils::zod;
        zod::strict_object(vec![
            (
                "query",
                zod::string().min(2).describe("The search query to use"),
            ),
            (
                "allowed_domains",
                zod::array(zod::string())
                    .optional()
                    .describe("Only include search results from these domains"),
            ),
            (
                "blocked_domains",
                zod::array(zod::string())
                    .optional()
                    .describe("Never include search results from these domains"),
            ),
        ])
    })
}

pub fn web_search_tool_schema() -> crate::types::tools::Tool {
    crate::types::tools::Tool {
        name: prompt::WEB_SEARCH_TOOL_NAME.to_string(),
        description: prompt::get_web_search_prompt(),
        input_schema: crate::utils::zod_to_json_schema::zod_to_json_schema(input_schema()),
        ..Default::default()
    }
}

/// CC `tools/WebSearchTool/WebSearchTool.ts` `SearchResult` (:38).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WebSearchHit {
    pub(crate) title: String,
    pub(crate) url: String,
}

/// CC `tools/WebSearchTool/WebSearchTool.ts` `SearchResult` (:38).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebSearchSearchResult {
    pub(crate) tool_use_id: String,
    pub(crate) content: Vec<WebSearchHit>,
}

/// CC `tools/WebSearchTool/WebSearchTool.ts` output `results` item (:61).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebSearchResultItem {
    SearchResult(WebSearchSearchResult),
    Text(String),
}

/// Maps to: CC `tools/WebSearchTool/WebSearchTool.ts:69` `export type Output
/// = z.infer<OutputSchema>` (schema at :56-67) — the single type the tool
/// yields from `call()`, records as the message's `toolUseResult`, and the
/// render path recovers via `outputSchema.safeParse` ([`ui::parse_output`] is
/// the Rust stand-in).
#[derive(Clone, Debug, PartialEq)]
pub struct Output {
    pub query: String,
    pub results: Vec<WebSearchResultItem>,
    pub duration_seconds: f64,
}

/// What `call` throws: toolExecution's catch answers with the message alone
/// (`toolExecution.ts:1691`).
fn web_search_error_output(message: impl Into<String>) -> crate::tool::ToolOutput {
    crate::tool::ToolOutput::Composed {
        content: message.into(),
        status: crate::types::message::ToolResultStatus::Error,
    }
}

fn optional_string_array(input: &serde_json::Value, key: &str) -> Option<Vec<String>> {
    input.get(key)?.as_array().map(|values| {
        values
            .iter()
            .filter_map(|value| value.as_str().map(str::to_string))
            .collect()
    })
}

fn non_empty_optional_string_array(input: &serde_json::Value, key: &str) -> Option<Vec<String>> {
    optional_string_array(input, key).filter(|values| !values.is_empty())
}

/// Maps to CC `tools/WebSearchTool/WebSearchTool.ts` `makeToolSchema(...)`.
fn make_tool_schema(input: &serde_json::Value) -> serde_json::Value {
    let mut schema = serde_json::Map::new();
    schema.insert(
        "type".to_string(),
        serde_json::Value::String("web_search_20250305".to_string()),
    );
    schema.insert(
        "name".to_string(),
        serde_json::Value::String("web_search".to_string()),
    );
    schema.insert(
        "max_uses".to_string(),
        serde_json::Value::Number(serde_json::Number::from(8)),
    );
    if let Some(allowed_domains) = optional_string_array(input, "allowed_domains") {
        schema.insert(
            "allowed_domains".to_string(),
            serde_json::Value::Array(
                allowed_domains
                    .into_iter()
                    .map(serde_json::Value::String)
                    .collect(),
            ),
        );
    }
    if let Some(blocked_domains) = optional_string_array(input, "blocked_domains") {
        schema.insert(
            "blocked_domains".to_string(),
            serde_json::Value::Array(
                blocked_domains
                    .into_iter()
                    .map(serde_json::Value::String)
                    .collect(),
            ),
        );
    }
    serde_json::Value::Object(schema)
}

/// Maps to CC `tools/WebSearchTool/WebSearchTool.ts`
/// `makeOutputFromSearchResponse(...)`.
fn make_output_from_search_response(
    result: &[crate::types::message::AssistantContent],
    query: &str,
    duration_seconds: f64,
) -> Output {
    let mut results = Vec::new();
    let mut text_acc = String::new();
    let mut in_text = true;

    for block in result {
        match block {
            crate::types::message::AssistantContent::ServerToolUse(_) => {
                if in_text {
                    in_text = false;
                    let text = text_acc.trim();
                    if !text.is_empty() {
                        results.push(WebSearchResultItem::Text(text.to_string()));
                    }
                    text_acc.clear();
                }
            }
            crate::types::message::AssistantContent::WebSearchToolResult {
                tool_use_id,
                content,
            } => {
                if let Some(items) = content.as_array() {
                    let hits = items
                        .iter()
                        .map(|item| WebSearchHit {
                            title: item
                                .get("title")
                                .and_then(|value| value.as_str())
                                .unwrap_or_default()
                                .to_string(),
                            url: item
                                .get("url")
                                .and_then(|value| value.as_str())
                                .unwrap_or_default()
                                .to_string(),
                        })
                        .collect();
                    results.push(WebSearchResultItem::SearchResult(WebSearchSearchResult {
                        tool_use_id: tool_use_id.0.clone(),
                        content: hits,
                    }));
                } else {
                    let error_code = content
                        .get("error_code")
                        .and_then(|value| value.as_str())
                        .unwrap_or("unknown");
                    let error_message = format!("Web search error: {error_code}");
                    tracing::error!("{error_message}");
                    results.push(WebSearchResultItem::Text(error_message));
                }
            }
            crate::types::message::AssistantContent::Text(text) => {
                if in_text {
                    text_acc.push_str(text);
                } else {
                    in_text = true;
                    text_acc = text.text.clone();
                }
            }
            crate::types::message::AssistantContent::Thinking { .. }
            | crate::types::message::AssistantContent::RedactedThinking { .. }
            | crate::types::message::AssistantContent::ToolUse(_)
            | crate::types::message::AssistantContent::Advisor { .. }
            | crate::types::message::AssistantContent::Raw(_)
            | crate::types::message::AssistantContent::MessageIdentity(_) => {}
        }
    }

    if !text_acc.is_empty() {
        results.push(WebSearchResultItem::Text(text_acc.trim().to_string()));
    }

    Output {
        query: query.to_string(),
        results,
        duration_seconds,
    }
}

fn json_stringify_hits(hits: &[WebSearchHit]) -> String {
    let value = serde_json::Value::Array(
        hits.iter()
            .map(|hit| {
                serde_json::json!({
                    "title": hit.title,
                    "url": hit.url,
                })
            })
            .collect(),
    );
    serde_json::to_string(&value).unwrap_or_else(|_| "[]".to_string())
}

fn emit_web_search_progress(
    on_progress: Option<crate::tool::ToolCallProgressFn<'_>>,
    progress: crate::types::tools::ToolProgress,
) {
    if let Some(on_progress) = on_progress {
        on_progress(progress);
    }
}

/// CC `/"query"\s*:\s*"((?:[^"\\]|\\.)*)"/` (`WebSearchTool.ts:333-335`),
/// with JS's `\s` and `.` (no line terminators).
static QUERY_PATTERN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    let whitespace = crate::utils::string_utils::JS_WHITESPACE_CLASS;
    regex::Regex::new(&format!(
        r#""query"[{whitespace}]*:[{whitespace}]*"((?:[^"\\]|\\[^\n\r\x{{2028}}\x{{2029}}])*)""#
    ))
    .expect("valid query pattern")
});

/// The local state CC's `call` keeps across the stream for its progress
/// (`WebSearchTool.ts:294-297`). `progressCounter` only numbers CC's own
/// `toolUseID`s, which are not carried (see `tool_progress_message`).
#[derive(Default)]
struct WebSearchProgressState {
    current_tool_use_id: Option<String>,
    current_tool_use_json: String,
    tool_use_queries: std::collections::HashMap<String, String>,
}

/// Maps to CC `WebSearchTool.ts:305-387`: the progress `call` reads off the
/// raw stream events — a `server_tool_use` block starting, its
/// `input_json_delta`s spelling out the query, a `web_search_tool_result`
/// block starting with the results.
fn web_search_progress_from_stream_event(
    event: &serde_json::Value,
    query: &str,
    state: &mut WebSearchProgressState,
    outer_tool_use_id: &crate::types::ids::ToolUseId,
) -> Option<crate::types::tools::ToolProgress> {
    let event_type = event.get("type").and_then(serde_json::Value::as_str);
    let content_block = event
        .get("content_block")
        .filter(|_| event_type == Some("content_block_start"));
    let content_block_type = content_block
        .and_then(|block| block.get("type"))
        .and_then(serde_json::Value::as_str);

    // `:305-318`: a server tool use starting resets the JSON gathered.
    if content_block_type == Some("server_tool_use") {
        state.current_tool_use_id = content_block
            .and_then(|block| block.get("id"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        state.current_tool_use_json.clear();
        return None;
    }

    // `:320-361`: the query as soon as the gathered JSON holds a whole one,
    // each time it differs from the last seen for that tool use.
    if let Some(current_tool_use_id) = state
        .current_tool_use_id
        .as_deref()
        .filter(|id| !id.is_empty())
        && event_type == Some("content_block_delta")
    {
        let delta = event.get("delta");
        let partial_json = delta
            .filter(|delta| {
                delta.get("type").and_then(serde_json::Value::as_str) == Some("input_json_delta")
            })
            .and_then(|delta| delta.get("partial_json"))
            .and_then(serde_json::Value::as_str)
            .filter(|partial_json| !partial_json.is_empty());
        if let Some(partial_json) = partial_json {
            state.current_tool_use_json.push_str(partial_json);
            let matched = QUERY_PATTERN
                .captures(&state.current_tool_use_json)
                .and_then(|captures| captures.get(1))
                .map(|matched| matched.as_str())
                .filter(|matched| !matched.is_empty());
            // An invalid escape or a raw control character fails to parse and
            // is skipped, as CC's catch does.
            let search_query = matched.and_then(|matched| {
                crate::utils::slow_operations::json_parse(&format!("\"{matched}\""))
                    .ok()?
                    .as_str()
                    .map(str::to_string)
            });
            if let Some(search_query) = search_query
                && state.tool_use_queries.get(current_tool_use_id) != Some(&search_query)
            {
                state
                    .tool_use_queries
                    .insert(current_tool_use_id.to_string(), search_query.clone());
                return Some(crate::types::tools::ToolProgress::WebSearchQueryUpdate {
                    tool_use_id: outer_tool_use_id.clone(),
                    query: search_query,
                });
            }
        }
    }

    // `:363-387`: the results arriving, under the query that asked for them.
    if content_block_type == Some("web_search_tool_result") {
        let actual_query = content_block
            .and_then(|block| block.get("tool_use_id"))
            .and_then(serde_json::Value::as_str)
            .and_then(|tool_use_id| state.tool_use_queries.get(tool_use_id))
            .map(String::as_str)
            .filter(|actual_query| !actual_query.is_empty())
            .unwrap_or(query);
        let result_count = content_block
            .and_then(|block| block.get("content"))
            .and_then(serde_json::Value::as_array)
            .map_or(0, Vec::len);
        return Some(
            crate::types::tools::ToolProgress::WebSearchResultsReceived {
                tool_use_id: outer_tool_use_id.clone(),
                query: actual_query.to_string(),
                result_count,
            },
        );
    }
    None
}

/// Maps to CC `tools/WebSearchTool/WebSearchTool.ts` `call(...)` using
/// `queryModelWithStreaming(...)` and forwarding `WebSearchProgress` updates.
async fn query_web_search_model_with_streaming(
    messages: &[crate::types::message::Message],
    system_prompt: &crate::services::api::claude::SystemPrompt,
    thinking_config: &crate::utils::thinking::ThinkingConfig,
    options: &crate::services::api::claude::Options,
    query: &str,
    outer_tool_use_id: &str,
    started_at: std::time::Instant,
    on_progress: Option<crate::tool::ToolCallProgressFn<'_>>,
    abort_controller: &crate::tool::AbortController,
) -> anyhow::Result<Output> {
    let mut stream = crate::services::api::claude::query_model_with_streaming(
        messages,
        system_prompt,
        thinking_config,
        &[],
        options,
    )
    .await?;
    // CC `WebSearchTool.ts:293-302`: `allContentBlocks` gathers the content
    // of every assistant message the stream yields — on the streaming path
    // one per completed block (`claude.ts:2171-2210`), the search results
    // sitting between the text blocks; the non-streaming fallback's whole
    // message on top of any blocks already sent, as CC does.
    let mut all_content_blocks = Vec::new();
    let mut progress_state = WebSearchProgressState::default();
    let outer_tool_use_id = crate::types::ids::ToolUseId(outer_tool_use_id.to_string());

    // A user abort ends CC's stream with nothing more (`claude.ts:2794-2799`),
    // and the search answers with what it has.
    let mut abort_signal = abort_controller.signal();
    loop {
        // Blocks already sent are handled before the abort is, as CC's loop
        // takes every yield made before the generator ends.
        let item = tokio::select! {
            biased;
            item = stream.recv() => item,
            _ = abort_signal.aborted() => None,
        };
        let Some(item) = item else {
            break;
        };
        match item {
            // CC's progress comes from the raw `stream_event`s, each yielded
            // after any assistant message its part completes (`claude.ts:2299-2303`).
            crate::services::api::claude::QueryModelStreamItem::Stream(
                crate::types::message::StreamEvent::ApiEvent { event, .. },
            ) => {
                if let Some(progress) = web_search_progress_from_stream_event(
                    &event,
                    query,
                    &mut progress_state,
                    &outer_tool_use_id,
                ) {
                    emit_web_search_progress(on_progress, progress);
                }
            }
            crate::services::api::claude::QueryModelStreamItem::Assistant(message) => {
                all_content_blocks.extend(message.content);
            }
            // The output reads content only.
            crate::services::api::claude::QueryModelStreamItem::AssistantDelta { .. } => {}
            // CC yields this API error as an assistant message
            // (`claude.ts:2743`, `:2799`), gathered like any other.
            crate::services::api::claude::QueryModelStreamItem::SystemError(error) => {
                all_content_blocks.extend(error.to_assistant_message().content);
            }
            crate::services::api::claude::QueryModelStreamItem::ModelFallback {
                original_model,
                fallback_model,
            } => {
                return Err(anyhow::Error::new(
                    crate::services::api::with_retry::FallbackTriggeredError {
                        original_model,
                        fallback_model,
                    },
                ));
            }
            // Retry heartbeats are non-terminal; the stream goes on (CC's
            // consumer ignores SystemAPIErrorMessage yields). The content
            // previews carry nothing CC's loop reads.
            crate::services::api::claude::QueryModelStreamItem::SystemApiError(_)
            | crate::services::api::claude::QueryModelStreamItem::Content(_)
            | crate::services::api::claude::QueryModelStreamItem::CompletedContent(_)
            | crate::services::api::claude::QueryModelStreamItem::StreamingFallback => {}
        }
    }

    // CC `:390-399`: whatever was gathered, nothing included.
    Ok(make_output_from_search_response(
        &all_content_blocks,
        query,
        started_at.elapsed().as_secs_f64(),
    ))
}

/// Behavioral half of CC `WebSearchTool` — dispatched via `crate::tool::ToolCall`.
pub(crate) struct WebSearchTool;

impl crate::tool::ToolCall for WebSearchTool {
    fn input_schema(&self) -> &'static crate::utils::zod::Schema {
        input_schema()
    }

    fn name(&self) -> &'static str {
        "WebSearch"
    }

    /// Maps to: CC `WebSearchTool.ts:223-225` `async prompt() { return
    /// getWebSearchPrompt() }` — same source the wire schema renders eagerly.
    fn prompt(
        &self,
        _tool: &crate::types::tools::Tool,
        _options: &crate::tool::ToolPromptOptions<'_>,
    ) -> String {
        prompt::get_web_search_prompt()
    }

    fn is_enabled(&self) -> bool {
        is_web_search_tool_enabled()
    }

    /// Maps to: CC `WebSearchTool.isConcurrencySafe(...)` read-only default.
    fn is_concurrency_safe(&self, _args: &serde_json::Value) -> bool {
        true
    }

    /// Maps to: CC `WebSearchTool.isReadOnly()`.
    fn is_read_only(&self, _args: &serde_json::Value) -> bool {
        true
    }

    /// Maps to: CC `WebSearchTool.searchHint`.
    fn search_hint(&self) -> Option<&'static str> {
        Some("search the web for current information")
    }

    /// Maps to: CC `WebSearchTool.ts:160-162` `userFacingName()`.
    fn user_facing_name(&self, _args: Option<&serde_json::Value>) -> String {
        "Web Search".to_string()
    }

    /// Maps to: CC `WebSearchTool.ts:19,163` mounting `UI.tsx#getToolUseSummary`.
    fn get_tool_use_summary(&self, args: &serde_json::Value) -> Option<String> {
        crate::tools::web_search_tool::ui::get_tool_use_summary(Some(args))
    }

    /// Maps to: CC `WebSearchTool.ts:164-167` `getActivityDescription(input)`.
    fn get_activity_description(&self, args: &serde_json::Value) -> Option<String> {
        Some(
            match crate::tools::web_search_tool::ui::get_tool_use_summary(Some(args)) {
                Some(summary) if !summary.is_empty() => format!("Searching for {summary}"),
                _ => "Searching the web".to_string(),
            },
        )
    }

    /// Maps to: CC `WebSearchTool.ts:229-234` `extractSearchText() → ''` —
    /// implemented-and-empty, distinct from the trait's None ("tool didn't
    /// implement it"): the result render shows only "Did N searches" chrome,
    /// so indexing results[] strings would produce phantom matches.
    fn extract_search_text(&self, _data: &crate::tool::ToolOutput) -> Option<String> {
        Some(String::new())
    }

    /// Maps to: CC `WebSearchTool.description(input)` (:157-159).
    fn description(&self, args: &serde_json::Value) -> String {
        let query = args
            .get("query")
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        format!("Claude wants to search the web for: {query}")
    }

    /// Maps to: CC `WebSearchTool.shouldDefer`.
    fn should_defer(&self) -> bool {
        true
    }

    fn max_result_size_chars(&self) -> usize {
        100_000
    }

    /// Maps to: CC `WebSearchTool.toAutoClassifierInput`.
    fn to_auto_classifier_input(&self, args: &serde_json::Value) -> String {
        args.get("query")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string()
    }

    /// Maps to: CC `WebSearchTool.validateInput`.
    fn validate_input(
        &self,
        args: &serde_json::Value,
        _context: &crate::tool::ToolUseContext,
    ) -> crate::tool::ValidationResult {
        let query = args
            .get("query")
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        if query.is_empty() {
            return crate::tool::ValidationResult::error("Error: Missing query", 1);
        }
        if non_empty_optional_string_array(args, "allowed_domains").is_some()
            && non_empty_optional_string_array(args, "blocked_domains").is_some()
        {
            return crate::tool::ValidationResult::error(
                "Error: Cannot specify both allowed_domains and blocked_domains in the same request",
                2,
            );
        }
        crate::tool::ValidationResult::Ok
    }

    /// Maps to: CC `WebSearchTool.checkPermissions`.
    fn check_permissions(
        &self,
        _args: &serde_json::Value,
        _context: &crate::tool::ToolUseContext,
    ) -> crate::utils::permissions::permission_result::PermissionResult {
        use crate::types::permissions::{
            PermissionBehavior, PermissionRuleValue, PermissionUpdate, PermissionUpdateDestination,
        };
        crate::utils::permissions::permission_result::PermissionResult::Passthrough {
            message: "WebSearchTool requires permission.".to_string(),
            decision_reason: None,
            suggestions: vec![PermissionUpdate::AddRules {
                destination: PermissionUpdateDestination::LocalSettings,
                behavior: PermissionBehavior::Allow,
                rules: vec![PermissionRuleValue::new(prompt::WEB_SEARCH_TOOL_NAME, None)],
            }],
            blocked_path: None,
            pending_classifier_check: None,
        }
    }

    fn call<'a>(
        &'a self,
        args: &'a serde_json::Value,
        request: &'a crate::types::permissions::PermissionRequest,
        context: &'a crate::tool::ToolUseContext,
        _can_use_tool: Option<crate::tool::CanUseToolFn<'a>>,
        _parent_message: Option<&'a crate::types::message::AssistantMessage>,
        on_progress: Option<crate::tool::ToolCallProgressFn<'a>>,
    ) -> futures::future::BoxFuture<'a, crate::tool::ToolResult> {
        Box::pin(async move {
            // Rust-only guard: `validateInput` refuses a missing query
            // (`WebSearchTool.ts:240`), and CC's call, given one a hook
            // removed, sends it on.
            let Some(query) = args.get("query").and_then(|value| value.as_str()) else {
                return crate::tool::ToolResult {
                    data: web_search_error_output("Missing query"),
                    new_messages: Vec::new(),
                };
            };

            let start = std::time::Instant::now();
            let user_message =
                crate::types::message::Message::User(crate::types::message::UserMessage {
                    uuid: uuid::Uuid::new_v4().to_string(),
                    timestamp: chrono::Utc::now(),
                    content: vec![crate::types::message::UserContent::Text(
                        format!("Perform a web search for the query: {query}").into(),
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
                });
            let system_prompt =
                vec!["You are an assistant for performing a web search tool use".to_string()];
            let global_config = crate::utils::config::load_global_config();
            // CC :262 evaluates useHaiku once for the whole call.
            let use_haiku = web_search_use_haiku();
            let (mut model, mut thinking_config, tool_choice) =
                web_search_model_profile(use_haiku, &global_config);
            if !use_haiku {
                // CC :280 `context.options.mainLoopModel` and :273-275
                // `context.options.thinkingConfig` are the LIVE session values;
                // the profile's settings-derived pair only covers a bare
                // context (unit tests / headless call without hydration).
                if let Some(live) = context.main_loop_model.clone() {
                    model = live;
                }
                if let Some(live) = context.thinking_config.clone() {
                    thinking_config = live;
                }
            }
            let mut options =
                crate::services::api::claude::Options::new(model, "web_search_tool".to_string());
            options.is_non_interactive_session = context.is_non_interactive_session;
            // CC :283 `!!context.options.appendSystemPrompt` — JS falsy: the
            // empty string reads false.
            options.has_append_system_prompt = context
                .append_system_prompt
                .as_deref()
                .is_some_and(|prompt| !prompt.is_empty());
            options.tool_choice = tool_choice;
            options.extra_tool_schemas = Some(vec![make_tool_schema(args)]);
            // CC :286-289: agents / agentId ride the options bag; effortValue
            // is `appState.effortValue` of the call's read (:267, :289).
            options.agents = context.agent_definitions.active_agents.clone();
            options.agent_id = context.agent_id.clone().map(crate::types::ids::AgentId);
            options.effort_value = context.get_app_state().effort_value.clone();
            options.mcp_tools = Vec::new();
            options.query_tracking = context.query_tracking.clone();
            options.abort_signal = Some(context.abort_controller.signal());

            let data = match query_web_search_model_with_streaming(
                &[user_message],
                &system_prompt,
                &thinking_config,
                &options,
                query,
                &request.tool_use_id,
                start,
                on_progress,
                &context.abort_controller,
            )
            .await
            {
                Ok(output) => crate::tool::ToolOutput::WebSearch(output),
                Err(error) => web_search_error_output(error.to_string()),
            };

            crate::tool::ToolResult {
                data,
                new_messages: Vec::new(),
            }
        })
    }

    /// Maps to: CC `tools/WebSearchTool/WebSearchTool.ts`
    /// `mapToolResultToToolResultBlockParam` (:374-406).
    fn map_tool_result_to_tool_result_block_param(
        &self,
        data: &crate::tool::ToolOutput,
        _tool_use_id: &str,
    ) -> (String, crate::types::message::ToolResultStatus) {
        match data {
            crate::tool::ToolOutput::WebSearch(output) => {
                let mut formatted_output =
                    format!("Web search results for query: \"{}\"\n\n", output.query);
                for result in &output.results {
                    match result {
                        WebSearchResultItem::Text(text) => {
                            formatted_output.push_str(text);
                            formatted_output.push_str("\n\n");
                        }
                        WebSearchResultItem::SearchResult(result) => {
                            if result.content.is_empty() {
                                formatted_output.push_str("No links found.\n\n");
                            } else {
                                formatted_output.push_str("Links: ");
                                formatted_output.push_str(&json_stringify_hits(&result.content));
                                formatted_output.push_str("\n\n");
                            }
                        }
                    }
                }
                formatted_output.push_str(
                    "\nREMINDER: You MUST include the sources above in your response to the user using markdown hyperlinks.",
                );
                (
                    formatted_output.trim().to_string(),
                    crate::types::message::ToolResultStatus::Success,
                )
            }
            crate::tool::ToolOutput::Composed {
                content, status, ..
            } => (content.clone(), *status),
            _ => (
                "<tool_use_error>WebSearch returned an unexpected output variant</tool_use_error>"
                    .to_string(),
                crate::types::message::ToolResultStatus::Error,
            ),
        }
    }

    /// WebSearch carries no display shape — the raw the trait projects
    /// below is what renders (`renderToolResultMessage` parses it with the
    /// tool's own output schema). A live `Output` is typed, so its projection
    /// always parses; the emit gate never fires here, unlike the cold paths
    /// that must gate on `ui::parse_output`.
    /// Maps to: CC recording WebSearchTool's `Output` as the message's
    /// `toolUseResult`. A failure records the `Error: …` string, matching the
    /// string `toolUseResult` CC keeps for errored searches.
    fn tool_use_result(&self, data: &crate::tool::ToolOutput) -> Option<serde_json::Value> {
        match data {
            crate::tool::ToolOutput::WebSearch(output) => {
                Some(crate::tools::web_search_tool::ui::output_to_value(output))
            }
            crate::tool::ToolOutput::Composed {
                content,
                status: crate::types::message::ToolResultStatus::Error,
                ..
            } => {
                // CC's catch records `Error: ${content}` (`toolExecution.ts:1726`).
                Some(serde_json::Value::String(format!("Error: {content}")))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_search_tool_schema_for_server_tool_matches_official_shape() {
        let schema = make_tool_schema(&serde_json::json!({
            "query": "rust ownership",
            "allowed_domains": ["doc.rust-lang.org"]
        }));
        assert_eq!(schema["type"], "web_search_20250305");
        assert_eq!(schema["name"], "web_search");
        assert_eq!(schema["max_uses"], 8);
        assert_eq!(
            schema["allowed_domains"],
            serde_json::json!(["doc.rust-lang.org"])
        );
        assert!(schema.get("blocked_domains").is_none());
    }

    #[test]
    fn web_search_progress_from_stream_event_maps_official_events() {
        let outer_tool_use_id = crate::types::ids::ToolUseId("toolu_web_search".to_string());
        let mut state = WebSearchProgressState::default();
        // Through the SDK type and back, as `claude.rs` hands the event on.
        let mut progress = |event: serde_json::Value| {
            let event: anthropic_sdk::resources::beta::messages::BetaMessageStreamEvent =
                serde_json::from_value(event).expect("a beta stream event");
            web_search_progress_from_stream_event(
                &serde_json::to_value(&event).expect("serializable event"),
                "fallback query",
                &mut state,
                &outer_tool_use_id,
            )
        };
        let delta = |partial_json: &str| {
            serde_json::json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "input_json_delta", "partial_json": partial_json},
            })
        };

        assert!(
            progress(serde_json::json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {
                    "type": "server_tool_use",
                    "id": "srvu_1",
                    "name": "web_search",
                    "input": {},
                },
            }))
            .is_none()
        );
        assert!(progress(delta(r#"{"query": "rust own"#)).is_none());
        let query_progress = progress(delta(r#"ership"}"#))
            .expect("a whole query in the gathered JSON should emit query progress");
        assert!(matches!(
            query_progress,
            crate::types::tools::ToolProgress::WebSearchQueryUpdate { tool_use_id, query }
                if tool_use_id.0 == "toolu_web_search" && query == "rust ownership"
        ));
        assert!(progress(delta(" ")).is_none());

        let results_progress = progress(serde_json::json!({
            "type": "content_block_start",
            "index": 1,
            "content_block": {
                "type": "web_search_tool_result",
                "tool_use_id": "srvu_1",
                "content": [
                    {"type": "web_search_result", "title": "Rust Book", "url": "https://doc.rust-lang.org/book/"},
                    {"type": "web_search_result", "title": "Rust Reference", "url": "https://doc.rust-lang.org/reference/"}
                ],
            },
        }))
        .expect("web_search_tool_result should emit result progress");
        assert!(matches!(
            results_progress,
            crate::types::tools::ToolProgress::WebSearchResultsReceived {
                tool_use_id,
                query,
                result_count,
            } if tool_use_id.0 == "toolu_web_search"
                && query == "rust ownership"
                && result_count == 2
        ));
    }
}

#[cfg(test)]
pub(crate) mod phase_tp_d_tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};
    use std::sync::{Arc, Mutex};

    /// What the loopback Messages API answers one request with.
    pub(crate) enum Reply {
        /// The SSE events, then the connection closes.
        Sse(Vec<serde_json::Value>),
        /// The SSE events, then the connection stays open.
        SseHeld(Vec<serde_json::Value>),
        /// An HTTP error status with an API error body.
        Error(&'static str, &'static str),
    }

    /// A loopback Messages API answering the requests in order, recording
    /// each request's JSON body.
    pub(crate) struct Api {
        pub(crate) base_url: String,
        bodies: Arc<Mutex<Vec<serde_json::Value>>>,
        server: tokio::task::JoinHandle<()>,
    }

    impl Api {
        pub(crate) async fn start(replies: Vec<Reply>) -> Self {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base_url = format!("http://{}", listener.local_addr().unwrap());
            let bodies = Arc::new(Mutex::new(Vec::new()));
            let recorded = bodies.clone();
            let server = tokio::spawn(async move {
                let mut held = Vec::new();
                for reply in replies {
                    let Ok((mut socket, _)) = listener.accept().await else {
                        return;
                    };
                    let mut request = Vec::new();
                    let mut buffer = [0u8; 4096];
                    let Some(body_start) = (loop {
                        let count = socket.read(&mut buffer).await.unwrap_or(0);
                        if count == 0 {
                            break None;
                        }
                        request.extend_from_slice(&buffer[..count]);
                        if let Some(end) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n")
                        {
                            break Some(end + 4);
                        }
                    }) else {
                        continue;
                    };
                    let headers = String::from_utf8_lossy(&request[..body_start]).to_lowercase();
                    let length = headers
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|value| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    while request.len() < body_start + length {
                        let count = socket.read(&mut buffer).await.unwrap_or(0);
                        if count == 0 {
                            break;
                        }
                        request.extend_from_slice(&buffer[..count]);
                    }
                    recorded.lock().unwrap().push(
                        serde_json::from_slice(&request[body_start..])
                            .unwrap_or(serde_json::Value::Null),
                    );
                    let sse = |events: &[serde_json::Value]| {
                        events
                            .iter()
                            .map(|event| {
                                format!(
                                    "event: {}\ndata: {event}\n\n",
                                    event["type"].as_str().unwrap()
                                )
                            })
                            .collect::<String>()
                    };
                    match reply {
                        Reply::Sse(events) => {
                            let body = sse(&events);
                            let _ = socket
                                .write_all(
                                    format!(
                                        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                                        body.len()
                                    )
                                    .as_bytes(),
                                )
                                .await;
                            let _ = socket.shutdown().await;
                        }
                        Reply::SseHeld(events) => {
                            let body = sse(&events);
                            let _ = socket
                                .write_all(
                                    format!(
                                        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{body}"
                                    )
                                    .as_bytes(),
                                )
                                .await;
                            let _ = socket.flush().await;
                            // Kept until the server task is aborted.
                            held.push(socket);
                        }
                        Reply::Error(status, kind) => {
                            let body = serde_json::json!({
                                "type": "error",
                                "error": {"type": kind, "message": "phase probe"}
                            })
                            .to_string();
                            let _ = socket
                                .write_all(
                                    format!(
                                        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\nretry-after: 0\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                                        body.len()
                                    )
                                    .as_bytes(),
                                )
                                .await;
                            let _ = socket.shutdown().await;
                        }
                    }
                }
                std::future::pending::<()>().await;
                drop(held);
            });
            Self {
                base_url,
                bodies,
                server,
            }
        }

        pub(crate) fn requests(&self) -> usize {
            self.bodies.lock().unwrap().len()
        }

        /// Every request body so far, in arrival order.
        pub(crate) fn bodies(&self) -> Vec<serde_json::Value> {
            self.bodies.lock().unwrap().clone()
        }
    }

    impl Drop for Api {
        fn drop(&mut self) {
            self.server.abort();
        }
    }

    /// The env a request needs to reach `api` and nothing else, with a test
    /// global config in place. The caller removes `config_dir` and clears
    /// the global config override.
    pub(crate) fn api_env(api: &Api, config_dir: &std::path::Path) -> Vec<EnvVarGuard> {
        std::fs::create_dir_all(config_dir).unwrap();
        let guards = vec![
            EnvVarGuard::unset("CLAUDE_CODE_OAUTH_TOKEN"),
            EnvVarGuard::unset("ANTHROPIC_API_KEY"),
            EnvVarGuard::set("ANTHROPIC_AUTH_TOKEN", "test-token"),
            EnvVarGuard::set("ANTHROPIC_BASE_URL", &api.base_url),
            EnvVarGuard::set("CLAUDE_CONFIG_DIR", config_dir),
            EnvVarGuard::unset("CLAUDE_CODE_SIMPLE"),
            EnvVarGuard::unset("CLAUDE_CODE_USE_BEDROCK"),
            EnvVarGuard::unset("CLAUDE_CODE_USE_VERTEX"),
            EnvVarGuard::unset("CLAUDE_CODE_USE_FOUNDRY"),
            EnvVarGuard::set("CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK", "1"),
            EnvVarGuard::unset("CLAUDE_CODE_MAX_RETRIES"),
        ];
        crate::bootstrap::state::reset_auth_file_descriptor_caches_for_testing();
        crate::utils::config::set_test_global_config(Some(
            crate::utils::config::GlobalConfig::default(),
        ));
        guards
    }

    pub(crate) fn message_start() -> serde_json::Value {
        serde_json::json!({"type": "message_start", "message": {
            "id": "msg_phase_search", "type": "message", "role": "assistant",
            "model": "claude-sonnet-4-6", "content": [], "stop_reason": null,
            "stop_sequence": null, "usage": {"input_tokens": 10, "output_tokens": 0}}})
    }

    pub(crate) fn message_end() -> [serde_json::Value; 2] {
        [
            serde_json::json!({"type": "message_delta",
                "delta": {"stop_reason": "end_turn", "stop_sequence": null},
                "usage": {"output_tokens": 5}}),
            serde_json::json!({"type": "message_stop"}),
        ]
    }

    pub(crate) fn text_block(index: usize, text: &str) -> [serde_json::Value; 3] {
        [
            serde_json::json!({"type": "content_block_start", "index": index,
                "content_block": {"type": "text", "text": ""}}),
            serde_json::json!({"type": "content_block_delta", "index": index,
                "delta": {"type": "text_delta", "text": text}}),
            serde_json::json!({"type": "content_block_stop", "index": index}),
        ]
    }

    fn server_tool_use_start(index: usize) -> serde_json::Value {
        serde_json::json!({"type": "content_block_start", "index": index,
            "content_block": {"type": "server_tool_use", "id": "srvtoolu_phase",
                "name": "web_search", "input": {}}})
    }

    fn input_json_delta(index: usize, partial_json: &str) -> serde_json::Value {
        serde_json::json!({"type": "content_block_delta", "index": index,
            "delta": {"type": "input_json_delta", "partial_json": partial_json}})
    }

    fn search_result_block(index: usize) -> [serde_json::Value; 2] {
        [
            serde_json::json!({"type": "content_block_start", "index": index,
            "content_block": {"type": "web_search_tool_result",
                "tool_use_id": "srvtoolu_phase",
                "content": [
                    {"type": "web_search_result", "title": "Rust Book",
                        "url": "https://doc.rust-lang.org/book/",
                        "encrypted_content": "e1", "page_age": null},
                    {"type": "web_search_result", "title": "Rust Reference",
                        "url": "https://doc.rust-lang.org/reference/",
                        "encrypted_content": "e2", "page_age": null}
                ]}}),
            serde_json::json!({"type": "content_block_stop", "index": index}),
        ]
    }

    /// The four-block search reply: text, the server tool use (its query in
    /// two deltas), the search results, text.
    fn search_reply() -> Vec<serde_json::Value> {
        let mut events = vec![message_start()];
        events.extend(text_block(0, "Let me search."));
        events.push(server_tool_use_start(1));
        events.push(input_json_delta(1, r#"{"query": "rust own"#));
        events.push(input_json_delta(1, r#"ership"}"#));
        events.push(serde_json::json!({"type": "content_block_stop", "index": 1}));
        events.extend(search_result_block(2));
        events.extend(text_block(3, "Here is what I found."));
        events.extend(message_end());
        events
    }

    fn hits() -> Vec<WebSearchHit> {
        vec![
            WebSearchHit {
                title: "Rust Book".to_string(),
                url: "https://doc.rust-lang.org/book/".to_string(),
            },
            WebSearchHit {
                title: "Rust Reference".to_string(),
                url: "https://doc.rust-lang.org/reference/".to_string(),
            },
        ]
    }

    async fn search(
        options: crate::services::api::claude::Options,
        on_progress: Option<crate::tool::ToolCallProgressFn<'_>>,
        abort_controller: &crate::tool::AbortController,
    ) -> anyhow::Result<Output> {
        let user =
            crate::types::message::Message::User(crate::utils::messages::create_user_message(
                "Perform a web search for the query: rust ownership".to_string(),
            ));
        query_web_search_model_with_streaming(
            &[user],
            &vec!["You are an assistant for performing a web search tool use".to_string()],
            &crate::utils::thinking::ThinkingConfig::Disabled,
            &options,
            "rust ownership",
            "toolu_phase_search",
            std::time::Instant::now(),
            on_progress,
            abort_controller,
        )
        .await
    }

    fn options() -> crate::services::api::claude::Options {
        crate::services::api::claude::Options::new(
            "claude-sonnet-4-6".to_string(),
            "web_search_tool".to_string(),
        )
    }

    fn scratch(label: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "cometix-phase-web-search-{label}-{}",
            uuid::Uuid::new_v4().simple()
        ))
    }

    /// CC `WebSearchTool.ts:293-302` gathers the content of every assistant
    /// message the stream yields, one per completed block on the streaming
    /// path (`claude.ts:2171-2210`): the text before the search, the links
    /// and the text after all reach `results`, in order. The non-streaming
    /// fallback's one whole message gathers the same blocks.
    #[tokio::test(flavor = "current_thread")]
    #[allow(clippy::await_holding_lock)]
    async fn every_streamed_block_reaches_the_results_in_order_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config_dir = scratch("blocks");
        let api = Api::start(vec![Reply::Sse(search_reply())]).await;
        let _env = api_env(&api, &config_dir);

        let output = search(options(), None, &crate::tool::AbortController::default())
            .await
            .expect("the search answers");
        crate::utils::config::set_test_global_config(None);
        let _ = std::fs::remove_dir_all(&config_dir);

        let expected = vec![
            WebSearchResultItem::Text("Let me search.".to_string()),
            WebSearchResultItem::SearchResult(WebSearchSearchResult {
                tool_use_id: "srvtoolu_phase".to_string(),
                content: hits(),
            }),
            WebSearchResultItem::Text("Here is what I found.".to_string()),
        ];
        assert_eq!(output.results, expected);
        assert_eq!(output.query, "rust ownership");

        let whole_message = vec![
            crate::types::message::AssistantContent::Text("Let me search.".to_string().into()),
            crate::types::message::AssistantContent::ServerToolUse(
                crate::types::message::ToolUseBlock {
                    id: crate::types::ids::ToolUseId("srvtoolu_phase".to_string()),
                    name: "web_search".to_string(),
                    input: serde_json::json!({"query": "rust ownership"}),
                },
            ),
            crate::types::message::AssistantContent::WebSearchToolResult {
                tool_use_id: crate::types::ids::ToolUseId("srvtoolu_phase".to_string()),
                content: serde_json::json!([
                    {"type": "web_search_result", "title": "Rust Book",
                        "url": "https://doc.rust-lang.org/book/"},
                    {"type": "web_search_result", "title": "Rust Reference",
                        "url": "https://doc.rust-lang.org/reference/"}
                ]),
            },
            crate::types::message::AssistantContent::Text(
                "Here is what I found.".to_string().into(),
            ),
        ];
        assert_eq!(
            make_output_from_search_response(&whole_message, "rust ownership", 0.0).results,
            expected
        );
    }

    /// CC `WebSearchTool.ts:305-387` reads its progress off the raw stream
    /// events: the query once the gathered `input_json_delta`s hold a whole
    /// one, then the result count when the results block starts. Each comes
    /// once — the content previews the port also streams make none.
    #[tokio::test(flavor = "current_thread")]
    #[allow(clippy::await_holding_lock)]
    async fn the_progress_follows_the_raw_stream_events_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config_dir = scratch("progress");
        let api = Api::start(vec![Reply::Sse(search_reply())]).await;
        let _env = api_env(&api, &config_dir);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        let on_progress = move |progress: crate::types::tools::ToolProgress| {
            sink.lock().unwrap().push(progress);
        };

        search(
            options(),
            Some(&on_progress),
            &crate::tool::AbortController::default(),
        )
        .await
        .expect("the search answers");
        crate::utils::config::set_test_global_config(None);
        let _ = std::fs::remove_dir_all(&config_dir);

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2, "{seen:?}");
        assert!(matches!(
            &seen[0],
            crate::types::tools::ToolProgress::WebSearchQueryUpdate { tool_use_id, query }
                if tool_use_id.0 == "toolu_phase_search" && query == "rust ownership"
        ));
        assert!(matches!(
            &seen[1],
            crate::types::tools::ToolProgress::WebSearchResultsReceived {
                tool_use_id,
                query,
                result_count: 2,
            } if tool_use_id.0 == "toolu_phase_search" && query == "rust ownership"
        ));
    }

    /// CC `WebSearchTool.ts:338-346`: a query whose escape `JSON.parse`
    /// rejects is skipped by the catch — no progress, no error.
    #[test]
    fn a_query_with_an_invalid_escape_makes_no_progress_like_official() {
        let outer = crate::types::ids::ToolUseId("toolu_phase_escape".to_string());
        for partial_json in [r#"{"query": "a\😀b"}"#, r#"{"query": "\u12"}"#] {
            let mut state = WebSearchProgressState::default();
            assert!(
                web_search_progress_from_stream_event(
                    &server_tool_use_start(0),
                    "fallback",
                    &mut state,
                    &outer,
                )
                .is_none()
            );
            assert!(
                web_search_progress_from_stream_event(
                    &input_json_delta(0, partial_json),
                    "fallback",
                    &mut state,
                    &outer,
                )
                .is_none(),
                "{partial_json}"
            );
            assert!(state.tool_use_queries.is_empty(), "{partial_json}");
        }
    }

    /// CC yields an API error as an assistant message (`claude.ts:2743`,
    /// `:2799`) and `call` gathers it like any other (`WebSearchTool.ts:
    /// 299-302`): the result carries its `API Error: …` text.
    #[tokio::test(flavor = "current_thread")]
    #[allow(clippy::await_holding_lock)]
    async fn an_api_error_becomes_the_results_text_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config_dir = scratch("api-error");
        let api = Api::start(vec![Reply::Error(
            "400 Bad Request",
            "invalid_request_error",
        )])
        .await;
        let _env = api_env(&api, &config_dir);

        let output = search(options(), None, &crate::tool::AbortController::default())
            .await
            .expect("an API error is gathered, not thrown");
        crate::utils::config::set_test_global_config(None);
        let _ = std::fs::remove_dir_all(&config_dir);

        assert!(
            matches!(
                output.results.as_slice(),
                [WebSearchResultItem::Text(text)] if text.starts_with("API Error")
            ),
            "{:?}",
            output.results
        );
    }

    /// CC `claude.ts:2794-2799`: a user abort ends the stream with nothing
    /// more, and `call` answers with the blocks it already has
    /// (`WebSearchTool.ts:390-399`) — a result, not a throw.
    #[tokio::test(flavor = "current_thread")]
    #[allow(clippy::await_holding_lock)]
    async fn a_user_abort_answers_with_the_blocks_received_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config_dir = scratch("abort");
        let mut events = vec![message_start()];
        events.extend(text_block(0, "Partial answer."));
        events.push(server_tool_use_start(1));
        events.push(input_json_delta(1, r#"{"query": "rust ownership"}"#));
        let api = Api::start(vec![Reply::SseHeld(events)]).await;
        let _env = api_env(&api, &config_dir);
        let controller = crate::tool::AbortController::default();
        let mut options = options();
        options.abort_signal = Some(controller.signal());
        // The query's progress comes after the text block's message in the
        // stream, so by then that block is gathered; the abort lands there.
        let aborter = controller.clone();
        let on_progress = move |_: crate::types::tools::ToolProgress| aborter.abort();

        let output = search(options, Some(&on_progress), &controller)
            .await
            .expect("an aborted search answers");
        crate::utils::config::set_test_global_config(None);
        let _ = std::fs::remove_dir_all(&config_dir);

        assert!(controller.is_aborted());
        assert_eq!(
            output.results,
            vec![WebSearchResultItem::Text("Partial answer.".to_string())]
        );
    }

    /// CC `WebSearchTool.ts:390-399`: a reply with no content blocks
    /// answers with empty results.
    #[tokio::test(flavor = "current_thread")]
    #[allow(clippy::await_holding_lock)]
    async fn an_empty_stream_answers_with_empty_results_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config_dir = scratch("empty");
        let mut events = vec![message_start()];
        events.extend(message_end());
        let api = Api::start(vec![Reply::Sse(events)]).await;
        let _env = api_env(&api, &config_dir);

        let output = search(options(), None, &crate::tool::AbortController::default())
            .await
            .expect("an empty reply answers");
        crate::utils::config::set_test_global_config(None);
        let _ = std::fs::remove_dir_all(&config_dir);

        assert!(output.results.is_empty(), "{:?}", output.results);
        assert_eq!(api.requests(), 1);
    }

    /// CC `withRetry.ts:327-365` → `claude.ts` rethrows
    /// `FallbackTriggeredError` out of the generator, and `call` has no catch
    /// for it: a model fallback still throws. (The search's own source does
    /// not retry 529s; a foreground source stands in to reach the throw.)
    #[tokio::test(flavor = "current_thread")]
    #[allow(clippy::await_holding_lock)]
    async fn a_model_fallback_still_throws_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config_dir = scratch("fallback");
        let api = Api::start(vec![
            Reply::Error("529 Overloaded", "overloaded_error"),
            Reply::Error("529 Overloaded", "overloaded_error"),
            Reply::Error("529 Overloaded", "overloaded_error"),
        ])
        .await;
        let _env = api_env(&api, &config_dir);
        let _all = EnvVarGuard::set("FALLBACK_FOR_ALL_PRIMARY_MODELS", "1");
        let mut options = crate::services::api::claude::Options::new(
            "claude-sonnet-4-6".to_string(),
            "repl_main_thread".to_string(),
        );
        options.fallback_model = Some("claude-haiku-4-5".to_string());

        let error = search(options, None, &crate::tool::AbortController::default())
            .await
            .expect_err("a model fallback throws");
        crate::utils::config::set_test_global_config(None);
        let _ = std::fs::remove_dir_all(&config_dir);

        assert!(
            error.is::<crate::services::api::with_retry::FallbackTriggeredError>(),
            "{error:#}"
        );
    }
}
