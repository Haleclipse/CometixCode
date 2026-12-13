//! API-query backed post-sampling hook helper.
//! Maps to: CC `utils/hooks/apiQueryHookHelper.ts`.
//!
//! The official helper builds a post-sampling hook that optionally issues a
//! non-streaming Claude query, parses its text response, and reports a typed
//! success/error result through caller-provided callbacks. Cometix keeps the
//! same boundary and injects the query executor for tests/safety; the default
//! executor calls `services/api/claude.rs#query_model_without_streaming`.

use super::post_sampling_hooks::{PostSamplingHook, REPLHookContext};
use crate::services::api::claude::{Options, SystemPrompt, query_model_without_streaming};
use crate::tool::ToolUseContext;
use crate::types::message::{AssistantContent, AssistantMessage, Message};
use crate::types::tools::Tool;
use crate::utils::thinking::ThinkingConfig;
use futures::future::BoxFuture;
use std::sync::Arc;

/// Maps to: CC `ApiQueryHookContext`.
#[derive(Clone, Debug)]
pub struct ApiQueryHookContext {
    pub repl: REPLHookContext,
    pub query_message_count: Option<usize>,
}

impl ApiQueryHookContext {
    pub fn tool_use_context(&self) -> &ToolUseContext {
        &self.repl.tool_use_context
    }
}

/// Query request assembled by `create_api_query_hook*` before calling the model.
/// Maps to the `queryModelWithoutStreaming({...})` argument object in CC.
#[derive(Clone, Debug)]
pub struct ApiQueryRequest {
    pub query_name: String,
    pub messages: Vec<Message>,
    pub system_prompt: SystemPrompt,
    pub tools: Vec<Tool>,
    pub model: String,
    pub is_non_interactive_session: bool,
    pub has_append_system_prompt: bool,
    pub agent_id: Option<String>,
}

/// Response projection needed by the helper.
///
/// CC receives `response.message.id`; Cometix's current `AssistantMessage`
/// type does not preserve provider message IDs, so injected executors can
/// supply one and the default executor uses the hook UUID as a stable fallback.
#[derive(Clone, Debug)]
pub struct ApiQueryAssistantResponse {
    pub message: AssistantMessage,
    pub message_id: Option<String>,
}

/// Maps to: CC `ApiQueryResult<TResult>`.
#[derive(Clone, Debug, PartialEq)]
pub enum ApiQueryResult<TResult> {
    Success {
        query_name: String,
        result: TResult,
        message_id: String,
        model: String,
        uuid: String,
    },
    Error {
        query_name: String,
        error: String,
        uuid: String,
    },
}

/// Maps to: CC `ApiQueryHookConfig<TResult>`.
pub struct ApiQueryHookConfig<TResult> {
    pub name: String,
    pub should_run: Arc<dyn Fn(&ApiQueryHookContext) -> BoxFuture<'static, bool> + Send + Sync>,
    pub build_messages: Arc<dyn Fn(&ApiQueryHookContext) -> Vec<Message> + Send + Sync>,
    pub system_prompt: Option<String>,
    pub use_tools: Option<bool>,
    pub parse_response:
        Arc<dyn Fn(&str, &ApiQueryHookContext) -> Result<TResult, String> + Send + Sync>,
    pub log_result: Arc<dyn Fn(ApiQueryResult<TResult>, &ApiQueryHookContext) + Send + Sync>,
    pub get_model: Arc<dyn Fn(&ApiQueryHookContext) -> String + Send + Sync>,
}

pub type ApiQueryExecutor = Arc<
    dyn Fn(ApiQueryRequest) -> BoxFuture<'static, anyhow::Result<ApiQueryAssistantResponse>>
        + Send
        + Sync,
>;

fn assistant_text_content(message: &AssistantMessage) -> String {
    message
        .content
        .iter()
        .filter_map(|content| match content {
            AssistantContent::Text(text) => Some(text.as_str()),
            AssistantContent::Advisor { content, .. } => content.text(),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Maps to: CC `createApiQueryHook(config)` with query executor injected.
pub fn create_api_query_hook_with_executor<TResult>(
    config: ApiQueryHookConfig<TResult>,
    executor: ApiQueryExecutor,
) -> PostSamplingHook
where
    TResult: Send + 'static,
{
    let config = Arc::new(config);
    Arc::new(move |context: REPLHookContext| {
        let config = Arc::clone(&config);
        let executor = Arc::clone(&executor);
        Box::pin(async move {
            let mut hook_context = ApiQueryHookContext {
                repl: context,
                query_message_count: None,
            };

            if !(config.should_run)(&hook_context).await {
                return;
            }

            let uuid = uuid::Uuid::new_v4().to_string();
            let messages = (config.build_messages)(&hook_context);
            hook_context.query_message_count = Some(messages.len());

            let system_prompt = config
                .system_prompt
                .as_ref()
                .map(|prompt| vec![prompt.clone()])
                .unwrap_or_else(|| hook_context.repl.system_prompt.clone());

            let tools = if config.use_tools.unwrap_or(true) {
                hook_context.repl.tool_use_context.tools.clone()
            } else {
                Vec::new()
            };

            let model = (config.get_model)(&hook_context);
            let request = ApiQueryRequest {
                query_name: config.name.clone(),
                messages,
                system_prompt,
                tools,
                model: model.clone(),
                is_non_interactive_session: hook_context
                    .repl
                    .tool_use_context
                    .is_non_interactive_session,
                has_append_system_prompt: false,
                agent_id: hook_context.repl.tool_use_context.agent_id.clone(),
            };

            let response = match executor(request).await {
                Ok(response) => response,
                Err(error) => {
                    (config.log_result)(
                        ApiQueryResult::Error {
                            query_name: config.name.clone(),
                            error: error.to_string(),
                            uuid,
                        },
                        &hook_context,
                    );
                    return;
                }
            };

            let content = assistant_text_content(&response.message).trim().to_string();
            match (config.parse_response)(&content, &hook_context) {
                Ok(result) => (config.log_result)(
                    ApiQueryResult::Success {
                        query_name: config.name.clone(),
                        result,
                        message_id: response.message_id.unwrap_or_else(|| uuid.clone()),
                        model,
                        uuid,
                    },
                    &hook_context,
                ),
                Err(error) => (config.log_result)(
                    ApiQueryResult::Error {
                        query_name: config.name.clone(),
                        error,
                        uuid,
                    },
                    &hook_context,
                ),
            }
        })
    })
}

/// Maps to: CC `createApiQueryHook(config)` using the production Claude API
/// executor. Calling this registers no hook by itself and performs no network
/// I/O until the returned post-sampling hook runs.
pub fn create_api_query_hook<TResult>(config: ApiQueryHookConfig<TResult>) -> PostSamplingHook
where
    TResult: Send + 'static,
{
    create_api_query_hook_with_executor(config, Arc::new(default_api_query_executor))
}

fn default_api_query_executor(
    request: ApiQueryRequest,
) -> BoxFuture<'static, anyhow::Result<ApiQueryAssistantResponse>> {
    Box::pin(async move {
        let mut options = Options::new(request.model.clone(), request.query_name.clone());
        options.is_non_interactive_session = request.is_non_interactive_session;
        options.has_append_system_prompt = request.has_append_system_prompt;
        options.temperature_override = Some(0.0);
        options.agent_id = request.agent_id.clone().map(crate::types::ids::AgentId);
        let message = query_model_without_streaming(
            &request.messages,
            &request.system_prompt,
            &ThinkingConfig::Disabled,
            &request.tools,
            &options,
        )
        .await?;
        Ok(ApiQueryAssistantResponse {
            message,
            message_id: None,
        })
    })
}
